use anyhow::{Context, Result};
use async_trait::async_trait;
use compact_str::ToCompactString;
use database_domain::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DataTypeInfo, DatabaseInfo,
    EngineKind, EventTriggerInfo, ExtensionInfo, ForeignKeyInfo, GridData, IndexInfo, QueryResult,
    RoleInfo, RoutineInfo, RoutineKind, RoutineParam, SchemaInfo, SequenceInfo, TableInfo,
    TableKind, TableRef, TlsMode, TriggerInfo, Value,
};
use futures::StreamExt as _;
use parking_lot::RwLock;
use rustls::ClientConfig;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio_postgres::{
    Client, NoTls, Row,
    config::SslMode,
    types::{FromSql, Kind, Type},
};
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::session_manager::{
    DatabaseSession, ObjectKind, connect_timeout_for, ensure_tls_crypto_provider,
    split_sql_statements,
};

enum PgState {
    Browsing {
        client: Arc<Client>,
        last_used: Instant,
    },
    Idle,
    Pinned(Arc<Client>),
    Closed,
}

#[derive(Clone, Copy)]
enum Usage {
    Browser,
    UserSql,
}

pub struct PostgresSession {
    profile: ConnectionProfile,
    client_slot: Arc<Mutex<PgState>>,
    engine: EngineKind,
    database: String,
    active_schema: RwLock<Option<String>>,
    read_only: bool,
    query_timeout: Duration,
}

#[allow(deprecated)]
fn build_postgres_tls_config() -> Result<ClientConfig> {
    ensure_tls_crypto_provider();
    let mut root_store = rustls::RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls_cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .context("Failed configuring safe TLS protocol versions")?
        .with_root_certificates(root_store)
        .with_no_client_auth();
    Ok(tls_cfg)
}

fn postgres_tls_mode(profile: TlsMode, uri: SslMode) -> Result<SslMode> {
    if profile.requires_tls() || uri == SslMode::Require {
        anyhow::ensure!(
            profile != TlsMode::Disable && uri != SslMode::Disable,
            "Conflicting PostgreSQL TLS settings. Check the connection URL and profile."
        );
        Ok(SslMode::Require)
    } else if profile == TlsMode::Disable || uri == SslMode::Disable {
        Ok(SslMode::Disable)
    } else {
        Ok(SslMode::Prefer)
    }
}

impl PostgresSession {
    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        ensure_tls_crypto_provider();
        let query_timeout = Duration::from_secs(profile.query_timeout_secs.clamp(5, 600));
        let (client, db_name) = Self::open_raw_client(profile, query_timeout, None).await?;
        let session = Self {
            profile: profile.clone(),
            client_slot: Arc::new(Mutex::new(PgState::Browsing {
                client: Arc::new(client),
                last_used: Instant::now(),
            })),
            engine: EngineKind::PostgreSql,
            database: db_name,
            active_schema: RwLock::new(None),
            read_only: profile.read_only,
            query_timeout,
        };
        session.release_idle_browser();
        Ok(session)
    }

    fn release_idle_browser(&self) {
        let idle = crate::session_manager::browser_idle_timeout_for(&self.profile);
        if idle.is_zero() {
            return;
        }
        let weak = Arc::downgrade(&self.client_slot);
        tokio::spawn(async move {
            let mut delay = idle;
            loop {
                tokio::time::sleep(delay).await;
                let Some(slot) = weak.upgrade() else { return };
                let mut state = slot.lock().await;
                let PgState::Browsing { client, last_used } = &*state else {
                    return;
                };
                // All borrowers take a strong reference under this lock.
                // Dropping the last handle ends the connection task.
                delay = idle.saturating_sub(last_used.elapsed());
                if delay.is_zero() {
                    if Arc::strong_count(client) == 1 {
                        *state = PgState::Idle;
                        return;
                    }
                    delay = idle;
                }
            }
        });
    }

    async fn open_raw_client(
        profile: &ConnectionProfile,
        query_timeout: Duration,
        active_schema: Option<&str>,
    ) -> Result<(Client, String)> {
        let conn_timeout = connect_timeout_for(profile);
        let mut cfg = tokio_postgres::Config::new();

        if let Some(uri) = &profile.uri
            && !uri.is_empty()
        {
            cfg = uri.parse().context("Invalid PostgreSQL URI")?;
        } else {
            cfg.host(&profile.host);
            cfg.port(profile.effective_port());
            if !profile.username.is_empty() {
                cfg.user(&profile.username);
            }
            if !profile.password.is_empty() {
                cfg.password(&profile.password);
            }
            if !profile.database.is_empty() {
                cfg.dbname(&profile.database);
            }
        }
        let mode = postgres_tls_mode(profile.tls_mode, cfg.get_ssl_mode())?;
        cfg.ssl_mode(mode);
        cfg.application_name("Kosh");
        cfg.connect_timeout(conn_timeout);
        cfg.keepalives(true);
        cfg.keepalives_idle(Duration::from_secs(30));

        let client = if mode == SslMode::Disable {
            let (client, connection) = tokio::time::timeout(conn_timeout, cfg.connect(NoTls))
                .await
                .context("PostgreSQL connection timed out")??;
            tokio::spawn(async move {
                if let Err(err) = connection.await {
                    tracing::warn!("PostgreSQL connection error: {err}");
                }
            });
            client
        } else {
            let tls_cfg = build_postgres_tls_config()?;
            let connector = MakeRustlsConnect::new(tls_cfg);
            match tokio::time::timeout(conn_timeout, cfg.connect(connector)).await {
                Ok(Ok((client, connection))) => {
                    tokio::spawn(async move {
                        if let Err(err) = connection.await {
                            tracing::warn!("PostgreSQL TLS connection error: {err}");
                        }
                    });
                    client
                }
                // The connector negotiates Prefer on this socket. A second
                // plaintext login would mask TLS and authentication failures.
                Ok(Err(err)) => return Err(err.into()),
                Err(_) => anyhow::bail!(
                    "PostgreSQL connection timed out after {}s",
                    conn_timeout.as_secs()
                ),
            }
        };

        let stmt_ms = (query_timeout.as_millis() as u64).min(600_000);
        let search_stmt = active_schema
            .filter(|s| !s.trim().is_empty())
            .map(|s| {
                format!(
                    " SET search_path TO \"{}\", public;",
                    s.replace('"', "\"\"")
                )
            })
            .unwrap_or_default();
        tokio::time::timeout(
            Duration::from_secs(3),
            client.batch_execute(&format!(
                "SET statement_timeout = {stmt_ms}; SET lock_timeout = 5000;{search_stmt}"
            )),
        )
        .await
        .context("PostgreSQL session setup timed out")??;

        let db_name = if !profile.database.is_empty() {
            profile.database.clone()
        } else {
            cfg.get_dbname().unwrap_or("postgres").to_string()
        };
        Ok((client, db_name))
    }

    async fn ensure_client(&self) -> Result<Arc<Client>> {
        self.client_for(Usage::Browser).await
    }

    async fn client_for(&self, usage: Usage) -> Result<Arc<Client>> {
        let mut state = self.client_slot.lock().await;
        let client = match &*state {
            PgState::Closed => anyhow::bail!("PostgreSQL session disconnected"),
            PgState::Pinned(client) => {
                // A reconnect here could run the next statement outside its transaction.
                anyhow::ensure!(
                    !client.is_closed(),
                    "PostgreSQL connection lost. Reconnect to start a new session."
                );
                return Ok(client.clone());
            }
            PgState::Browsing { client, .. } if !client.is_closed() => client.clone(),
            PgState::Idle | PgState::Browsing { .. } => {
                let schema = self.active_schema.read().clone();
                let (client, _) =
                    Self::open_raw_client(&self.profile, self.query_timeout, schema.as_deref())
                        .await?;
                if matches!(*state, PgState::Idle) && matches!(usage, Usage::Browser) {
                    self.release_idle_browser();
                }
                Arc::new(client)
            }
        };
        *state = match usage {
            Usage::Browser => PgState::Browsing {
                client: client.clone(),
                last_used: Instant::now(),
            },
            Usage::UserSql => PgState::Pinned(client.clone()),
        };
        Ok(client)
    }
}

// Track simple schema changes for the browser after PostgreSQL accepts them.
fn search_path_target(sql: &str) -> Option<String> {
    let (verb, rest) = sql.trim_start().split_once(char::is_whitespace)?;
    if !verb.eq_ignore_ascii_case("SET") {
        return None;
    }
    let rest = rest.trim_start();
    let (name, tail) = rest.split_at_checked("search_path".len())?;
    if !name.eq_ignore_ascii_case("search_path") {
        return None;
    }
    let tail = tail.trim_start();
    let value = tail
        .strip_prefix('=')
        .or_else(|| {
            let (to, rhs) = tail.split_once(char::is_whitespace)?;
            to.eq_ignore_ascii_case("TO").then_some(rhs)
        })?
        .trim_start();
    let first = value.split(',').next()?.trim().trim_end_matches(';').trim();
    if first.is_empty() || first.eq_ignore_ascii_case("DEFAULT") {
        return None;
    }
    if let Some(name) = first.strip_prefix('"') {
        return Some(name.strip_suffix('"')?.replace("\"\"", "\""));
    }
    Some(first.trim_matches(char::from(39)).to_ascii_lowercase())
}

fn pg_fk_action_label(code: &str) -> Option<String> {
    match code {
        "c" => Some("CASCADE".to_string()),
        "r" => Some("RESTRICT".to_string()),
        "n" => Some("SET NULL".to_string()),
        "d" => Some("SET DEFAULT".to_string()),
        _ => None,
    }
}

#[async_trait]
impl DatabaseSession for PostgresSession {
    async fn activity(&self) -> database_domain::SessionActivity {
        use database_domain::SessionActivity::*;
        let Ok(state) = self.client_slot.try_lock() else {
            return Busy;
        };
        match &*state {
            PgState::Idle => Released,
            PgState::Closed => Unavailable,
            PgState::Pinned(client) | PgState::Browsing { client, .. } if client.is_closed() => {
                Unavailable
            }
            PgState::Pinned(_) => Pinned,
            PgState::Browsing { .. }
                if crate::session_manager::browser_idle_timeout_for(&self.profile).is_zero() =>
            {
                Ready
            }
            PgState::Browsing { .. } => Browsing,
        }
    }

    fn engine(&self) -> &EngineKind {
        &self.engine
    }

    fn active_database(&self) -> Option<String> {
        Some(
            self.active_schema
                .read()
                .clone()
                .unwrap_or_else(|| self.database.clone()),
        )
    }

    async fn set_active_database(&self, schema_or_db: &str) -> Result<()> {
        let trimmed = schema_or_db.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let client = self.ensure_client().await?;
        let quoted = self.engine.quote_identifier(trimmed);
        tokio::time::timeout(
            Duration::from_secs(3),
            client.batch_execute(&format!("SET search_path TO {quoted}, public;")),
        )
        .await
        .context("PostgreSQL schema selection timed out")??;
        *self.active_schema.write() = Some(trimmed.to_string());
        Ok(())
    }

    async fn ping(&self) -> Result<()> {
        let client = self.ensure_client().await?;
        if let Err(err) = client.simple_query("SELECT 1").await {
            if err.is_closed() {
                let fresh = self.ensure_client().await?;
                fresh.simple_query("SELECT 1").await?;
                return Ok(());
            }
            return Err(err.into());
        }
        Ok(())
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        let client = self.ensure_client().await?;
        let meta_timeout = Duration::from_secs(12);
        // Step 1: Lightweight core tables/views + version (2 small indexed pg_catalog queries, never heavy information_schema views).
        let (version_res, table_rows_res) = tokio::time::timeout(meta_timeout, async {
            tokio::join!(
                client.query_one("SELECT version()", &[]),
                client.query(
                    "SELECT n.nspname::text, c.relname::text, c.relkind::text, c.reltuples::bigint
                         FROM pg_class c
                         JOIN pg_namespace n ON n.oid = c.relnamespace
                         WHERE n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
                           AND n.nspname NOT LIKE 'pg_temp_%'
                           AND n.nspname NOT LIKE 'pg_toast_temp_%'
                           AND c.relkind IN ('r', 'p', 'f', 'v', 'm')
                         ORDER BY n.nspname, c.relname
                         LIMIT 2500",
                    &[],
                ),
            )
        })
        .await
        .context("PostgreSQL table catalog introspection timed out")?;

        // Step 2: Columns directly from pg_attribute + pg_attrdef + PK/Unique constraints from pg_constraint.
        let (col_rows_res, pk_uniq_rows_res) = tokio::time::timeout(
            meta_timeout,
            async {
                tokio::join!(
                    client.query(
                        "SELECT n.nspname::text,
                                c.relname::text,
                                a.attname::text,
                                format_type(a.atttypid, a.atttypmod)::text,
                                NOT a.attnotnull,
                                CASE WHEN a.atthasdef THEN pg_get_expr(d.adbin, d.adrelid)::text ELSE NULL END,
                                a.attidentity::text
                         FROM pg_attribute a
                         JOIN pg_class c ON c.oid = a.attrelid
                         JOIN pg_namespace n ON n.oid = c.relnamespace
                         LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
                         WHERE a.attnum > 0
                           AND NOT a.attisdropped
                           AND n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
                           AND n.nspname NOT LIKE 'pg_temp_%'
                           AND n.nspname NOT LIKE 'pg_toast_temp_%'
                           AND c.relkind IN ('r', 'p', 'f', 'v', 'm')
                         ORDER BY n.nspname, c.relname, a.attnum
                         LIMIT 15000",
                        &[],
                    ),
                    client.query(
                        "SELECT n.nspname::text, c.relname::text, con.contype::text, a.attname::text
                         FROM pg_constraint con
                         JOIN pg_class c ON c.oid = con.conrelid
                         JOIN pg_namespace n ON n.oid = c.relnamespace
                         JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum = ANY(con.conkey)
                         WHERE con.contype IN ('p', 'u')
                           AND n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
                         LIMIT 6000",
                        &[],
                    ),
                )
            },
        )
        .await
        .context("PostgreSQL column catalog introspection timed out")?;

        let version: String = version_res
            .ok()
            .and_then(|r| r.try_get::<_, String>(0).ok())
            .unwrap_or_else(|| "PostgreSQL".to_string());

        let mut schemas: BTreeMap<String, SchemaInfo> = BTreeMap::new();
        let table_rows = table_rows_res?;
        let col_rows = col_rows_res.unwrap_or_default();
        let pk_uniq_rows = pk_uniq_rows_res.unwrap_or_default();

        let mut pk_set = std::collections::HashSet::new();
        let mut uniq_set = std::collections::HashSet::new();
        for r in pk_uniq_rows {
            let sname = r.try_get::<_, String>(0).unwrap_or_default();
            let tname = r.try_get::<_, String>(1).unwrap_or_default();
            let contype = r.try_get::<_, String>(2).unwrap_or_default();
            let cname = r.try_get::<_, String>(3).unwrap_or_default();
            if cname.is_empty() {
                continue;
            }
            if contype == "p" {
                pk_set.insert((sname, tname, cname));
            } else {
                uniq_set.insert((sname, tname, cname));
            }
        }

        let mut cols_by_table: BTreeMap<(String, String), Vec<ColumnInfo>> = BTreeMap::new();
        for r in col_rows {
            let sname: String = r.try_get(0).unwrap_or_else(|_| "public".to_string());
            let tname: String = r.try_get(1).unwrap_or_default();
            let cname: String = r.try_get(2).unwrap_or_default();
            if tname.is_empty() || cname.is_empty() {
                continue;
            }
            let dtype: String = r.try_get(3).unwrap_or_else(|_| "text".to_string());
            let nullable: bool = r.try_get::<_, bool>(4).unwrap_or(true);
            let default_value: Option<String> = r.try_get::<_, Option<String>>(5).ok().flatten();
            let identity_kind: String = r
                .try_get::<_, Option<String>>(6)
                .ok()
                .flatten()
                .unwrap_or_default();
            let is_pk = pk_set.contains(&(sname.clone(), tname.clone(), cname.clone()));
            let is_unique =
                is_pk || uniq_set.contains(&(sname.clone(), tname.clone(), cname.clone()));
            let auto_inc = matches!(identity_kind.as_str(), "a" | "d")
                || default_value
                    .as_deref()
                    .is_some_and(|d| d.contains("nextval("));
            cols_by_table
                .entry((sname, tname))
                .or_default()
                .push(ColumnInfo {
                    name: cname,
                    data_type: dtype,
                    nullable,
                    default_value,
                    is_primary_key: is_pk,
                    is_unique,
                    auto_increment: auto_inc,
                    comment: None,
                });
        }

        for r in table_rows {
            let sname: String = r.try_get(0).unwrap_or_else(|_| "public".to_string());
            let tname: String = r.try_get(1).unwrap_or_default();
            if tname.is_empty() {
                continue;
            }
            let relkind: String = r.try_get(2).unwrap_or_else(|_| "r".to_string());
            let reltuples: i64 = r.try_get::<_, Option<i64>>(3).ok().flatten().unwrap_or(0);
            let kind = match relkind.as_str() {
                "v" => TableKind::View,
                "m" => TableKind::MaterializedView,
                "f" => TableKind::ExternalTable,
                _ => TableKind::Table,
            };
            let columns = cols_by_table
                .remove(&(sname.clone(), tname.clone()))
                .unwrap_or_default();

            let schema_entry = schemas.entry(sname.clone()).or_insert_with(|| SchemaInfo {
                name: sname.clone(),
                ..Default::default()
            });
            let info = TableInfo {
                schema: Some(sname),
                name: tname,
                kind,
                row_count_estimate: if reltuples >= 0 {
                    Some(reltuples as u64)
                } else {
                    None
                },
                columns,
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
                triggers: Vec::new(),
                ddl: None,
            };
            if matches!(kind, TableKind::View | TableKind::MaterializedView) {
                schema_entry.views.push(info);
            } else {
                schema_entry.tables.push(info);
            }
        }

        // Step 3: Secondary object relations & indexes (max 2 queries at a time, bounded timeouts, safe skips).
        let (idx_rows_res, fk_rows_res) = tokio::time::timeout(
            Duration::from_secs(8),
            async {
                tokio::join!(
                    client.query(
                        "SELECT schemaname::text, tablename::text, indexname::text, indexdef::text
                         FROM pg_indexes
                         WHERE schemaname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
                         LIMIT 1200",
                        &[],
                    ),
                    client.query(
                        "SELECT ns.nspname::text,
                                cls.relname::text,
                                con.conname::text,
                                att.attname::text,
                                ref_ns.nspname::text,
                                ref_cls.relname::text,
                                ref_att.attname::text,
                                con.confupdtype::text,
                                con.confdeltype::text
                         FROM pg_constraint con
                         JOIN pg_class cls ON cls.oid = con.conrelid
                         JOIN pg_namespace ns ON ns.oid = cls.relnamespace
                         JOIN pg_attribute att ON att.attrelid = cls.oid AND att.attnum = con.conkey[1]
                         JOIN pg_class ref_cls ON ref_cls.oid = con.confrelid
                         JOIN pg_namespace ref_ns ON ref_ns.oid = ref_cls.relnamespace
                         JOIN pg_attribute ref_att ON ref_att.attrelid = ref_cls.oid AND ref_att.attnum = con.confkey[1]
                         WHERE con.contype = 'f'
                           AND ns.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
                         LIMIT 2000",
                        &[],
                    ),
                )
            },
        )
        .await
        .unwrap_or((Ok(Vec::new()), Ok(Vec::new())));

        if let Ok(idx_rows) = idx_rows_res {
            for r in idx_rows {
                let sname: String = r.try_get(0).unwrap_or_default();
                let tname: String = r.try_get(1).unwrap_or_default();
                let iname: String = r.try_get(2).unwrap_or_default();
                let idef: String = r
                    .try_get::<_, Option<String>>(3)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if sname.is_empty() || tname.is_empty() || iname.is_empty() {
                    continue;
                }
                if let Some(schema) = schemas.get_mut(&sname)
                    && let Some(tbl) = schema.tables.iter_mut().find(|t| t.name == tname)
                {
                    tbl.indexes.push(IndexInfo {
                        name: iname,
                        columns: Vec::new(),
                        unique: idef.to_ascii_uppercase().contains("UNIQUE INDEX"),
                        index_type: Some("BTREE".to_string()),
                    });
                }
            }
        }

        if let Ok(fk_rows) = fk_rows_res {
            for r in fk_rows {
                let sname: String = r.try_get(0).unwrap_or_default();
                let tname: String = r.try_get(1).unwrap_or_default();
                if sname.is_empty() || tname.is_empty() {
                    continue;
                }
                let on_upd = r
                    .try_get::<_, Option<String>>(7)
                    .ok()
                    .flatten()
                    .and_then(|c| pg_fk_action_label(&c));
                let on_del = r
                    .try_get::<_, Option<String>>(8)
                    .ok()
                    .flatten()
                    .and_then(|c| pg_fk_action_label(&c));
                if let Some(schema) = schemas.get_mut(&sname)
                    && let Some(tbl) = schema.tables.iter_mut().find(|t| t.name == tname)
                {
                    tbl.foreign_keys.push(ForeignKeyInfo {
                        name: r.try_get(2).unwrap_or_default(),
                        column: r.try_get(3).unwrap_or_default(),
                        ref_schema: r.try_get(4).ok(),
                        ref_table: r.try_get(5).unwrap_or_default(),
                        ref_column: r.try_get(6).unwrap_or_default(),
                        on_update: on_upd,
                        on_delete: on_del,
                    });
                }
            }
        }

        // Step 4: Routines & triggers (2 lightweight pg_catalog queries, capped and timeout-bounded).
        let (routine_rows_res, trg_rows_res) = tokio::time::timeout(
            Duration::from_secs(6),
            async {
                tokio::join!(
                    client.query(
                        "SELECT n.nspname::text, p.proname::text, p.prokind::text, l.lanname::text,
                                CASE WHEN p.prokind = 'a' THEN format_type(p.prorettype, NULL)::text ELSE pg_get_function_result(p.oid)::text END,
                                COALESCE(pg_get_function_arguments(p.oid), '')::text
                         FROM pg_proc p
                         JOIN pg_namespace n ON n.oid = p.pronamespace
                         JOIN pg_language l ON l.oid = p.prolang
                         WHERE n.nspname NOT IN ('pg_catalog', 'information_schema')
                         ORDER BY n.nspname, p.proname
                         LIMIT 500",
                        &[],
                    ),
                    client.query(
                        "SELECT n.nspname::text, c.relname::text, t.tgname::text, pg_get_triggerdef(t.oid)::text
                         FROM pg_trigger t
                         JOIN pg_class c ON c.oid = t.tgrelid
                         JOIN pg_namespace n ON n.oid = c.relnamespace
                         WHERE NOT t.tgisinternal
                           AND n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
                         LIMIT 800",
                        &[],
                    ),
                )
            },
        )
        .await
        .unwrap_or((Ok(Vec::new()), Ok(Vec::new())));

        if let Ok(routine_rows) = routine_rows_res {
            for r in routine_rows {
                let sname: String = r.try_get(0).unwrap_or_else(|_| "public".to_string());
                let pname: String = r.try_get(1).unwrap_or_default();
                if pname.is_empty() {
                    continue;
                }
                let prokind: String = r.try_get(2).unwrap_or_else(|_| "f".to_string());
                let lang: Option<String> = r.try_get::<_, Option<String>>(3).ok().flatten();
                let ret: Option<String> = r.try_get::<_, Option<String>>(4).ok().flatten();
                let args: String = r
                    .try_get::<_, Option<String>>(5)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let params = args
                    .split(',')
                    .filter(|s| !s.trim().is_empty())
                    .map(|arg| RoutineParam {
                        name: arg.trim().to_string(),
                        mode: "IN".to_string(),
                        data_type: String::new(),
                    })
                    .collect();

                let schema_entry = schemas.entry(sname.clone()).or_insert_with(|| SchemaInfo {
                    name: sname.clone(),
                    ..Default::default()
                });
                schema_entry.routines.push(RoutineInfo {
                    schema: Some(sname),
                    name: pname,
                    kind: match prokind.as_str() {
                        "p" => RoutineKind::Procedure,
                        "a" => RoutineKind::Aggregate,
                        _ => RoutineKind::Function,
                    },
                    language: lang,
                    return_type: ret,
                    params,
                    definition: None,
                });
            }
        }

        if let Ok(trg_rows) = trg_rows_res {
            for r in trg_rows {
                let sname: String = r.try_get(0).unwrap_or_default();
                let tname: String = r.try_get(1).unwrap_or_default();
                if sname.is_empty() || tname.is_empty() {
                    continue;
                }
                let tg_name: String = r.try_get(2).unwrap_or_default();
                let def: Option<String> = r.try_get::<_, Option<String>>(3).ok().flatten();
                let upper = def.as_deref().unwrap_or("").to_ascii_uppercase();
                let timing = if upper.contains(" BEFORE ") {
                    "BEFORE"
                } else if upper.contains(" INSTEAD OF ") {
                    "INSTEAD OF"
                } else {
                    "AFTER"
                }
                .to_string();
                let event = if upper.contains(" INSERT ") {
                    "INSERT"
                } else if upper.contains(" UPDATE ") {
                    "UPDATE"
                } else if upper.contains(" DELETE ") {
                    "DELETE"
                } else {
                    "TRIGGER"
                }
                .to_string();
                if let Some(schema) = schemas.get_mut(&sname)
                    && let Some(tbl) = schema.tables.iter_mut().find(|t| t.name == tname)
                {
                    tbl.triggers.push(TriggerInfo {
                        name: tg_name,
                        timing,
                        event,
                        definition: def,
                    });
                }
            }
        }

        // Step 5: Sequences & custom types (2 lightweight queries), then admin metadata safely.
        let (seq_res, type_res) = tokio::time::timeout(
            Duration::from_secs(6),
            async {
                tokio::join!(
                    client.query(
                        "SELECT n.nspname::text, c.relname::text, format_type(s.seqtypid, NULL)::text, s.seqstart, s.seqincrement
                         FROM pg_sequence s
                         JOIN pg_class c ON c.oid = s.seqrelid
                         JOIN pg_namespace n ON n.oid = c.relnamespace
                         WHERE n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
                         ORDER BY n.nspname, c.relname
                         LIMIT 500",
                        &[],
                    ),
                    client.query(
                        "SELECT n.nspname::text, t.typname::text, t.typtype::text
                         FROM pg_type t
                         JOIN pg_namespace n ON n.oid = t.typnamespace
                         WHERE n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
                           AND t.typtype IN ('c', 'd', 'e', 'r', 'm')
                           AND NOT EXISTS (
                               SELECT 1 FROM pg_class c
                               WHERE c.oid = t.typrelid AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
                           )
                         ORDER BY n.nspname, t.typname
                         LIMIT 300",
                        &[],
                    ),
                )
            },
        )
        .await
        .unwrap_or((Ok(Vec::new()), Ok(Vec::new())));

        let (ext_res, evtrg_res, roles_res) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                client.query(
                    "SELECT e.extname::text, e.extversion::text, n.nspname::text
                         FROM pg_extension e
                         LEFT JOIN pg_namespace n ON n.oid = e.extnamespace
                         ORDER BY e.extname
                         LIMIT 200",
                    &[],
                ),
                client.query(
                    "SELECT evtname::text, evtevent::text, evtenabled::text
                         FROM pg_event_trigger
                         ORDER BY evtname
                         LIMIT 100",
                    &[],
                ),
                client.query(
                    "SELECT rolname::text, rolcanlogin, rolsuper
                         FROM pg_roles
                         WHERE rolname NOT LIKE 'pg_%'
                         ORDER BY rolname
                         LIMIT 200",
                    &[],
                ),
            )
        })
        .await
        .unwrap_or((Ok(Vec::new()), Ok(Vec::new()), Ok(Vec::new())));

        if let Ok(rows) = seq_res {
            for r in rows {
                let sname: String = r.try_get(0).unwrap_or_else(|_| "public".to_string());
                let name: String = r.try_get(1).unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                let schema_entry = schemas.entry(sname.clone()).or_insert_with(|| SchemaInfo {
                    name: sname,
                    ..Default::default()
                });
                schema_entry.sequences.push(SequenceInfo {
                    name,
                    data_type: r.try_get::<_, Option<String>>(2).ok().flatten(),
                    start_value: r.try_get::<_, Option<i64>>(3).ok().flatten(),
                    increment: r.try_get::<_, Option<i64>>(4).ok().flatten(),
                });
            }
        }

        if let Ok(rows) = type_res {
            for r in rows {
                let sname: String = r.try_get(0).unwrap_or_else(|_| "public".to_string());
                let tname: String = r.try_get(1).unwrap_or_default();
                if tname.is_empty() {
                    continue;
                }
                let typtype: String = r.try_get(2).unwrap_or_default();
                let kind_label = match typtype.as_str() {
                    "e" => "enum",
                    "d" => "domain",
                    "c" => "composite",
                    "r" => "range",
                    "m" => "multirange",
                    _ => "type",
                }
                .to_string();
                let schema_entry = schemas.entry(sname.clone()).or_insert_with(|| SchemaInfo {
                    name: sname,
                    ..Default::default()
                });
                schema_entry.data_types.push(DataTypeInfo {
                    name: tname,
                    kind: kind_label,
                });
            }
        }

        let extensions = ext_res
            .unwrap_or_default()
            .into_iter()
            .filter_map(|r| {
                let name = r.try_get::<_, String>(0).ok()?;
                Some(ExtensionInfo {
                    name,
                    version: r.try_get::<_, Option<String>>(1).ok().flatten(),
                    schema: r.try_get::<_, Option<String>>(2).ok().flatten(),
                })
            })
            .collect();

        let event_triggers = evtrg_res
            .unwrap_or_default()
            .into_iter()
            .filter_map(|r| {
                let name = r.try_get::<_, String>(0).ok()?;
                let enabled_flag: String = r
                    .try_get::<_, Option<String>>(2)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                Some(EventTriggerInfo {
                    name,
                    event: r
                        .try_get::<_, Option<String>>(1)
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    enabled: enabled_flag != "D",
                })
            })
            .collect();

        let roles = roles_res
            .unwrap_or_default()
            .into_iter()
            .filter_map(|r| {
                let name = r.try_get::<_, String>(0).ok()?;
                Some(RoleInfo {
                    name,
                    can_login: r
                        .try_get::<_, Option<bool>>(1)
                        .ok()
                        .flatten()
                        .unwrap_or(false),
                    is_superuser: r
                        .try_get::<_, Option<bool>>(2)
                        .ok()
                        .flatten()
                        .unwrap_or(false),
                })
            })
            .collect();

        Ok(CatalogSnapshot {
            server_version: version,
            server_product: "PostgreSQL".to_string(),
            databases: vec![DatabaseInfo {
                name: if self.database.is_empty() {
                    "postgres".to_string()
                } else {
                    self.database.clone()
                },
                schemas: schemas.into_values().collect(),
                extensions,
                event_triggers,
                ..Default::default()
            }],
            roles,
        })
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        let statements = split_sql_statements(query);
        if statements.is_empty() {
            return Ok(QueryResult::empty());
        }

        if self.read_only {
            for stmt_sql in &statements {
                let head = stmt_sql
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_uppercase();
                if !matches!(
                    head.as_str(),
                    "SELECT" | "WITH" | "EXPLAIN" | "SHOW" | "SET"
                ) {
                    anyhow::bail!("Connection is in Read-Only mode.");
                }
            }
        }

        let mut last_result: Option<QueryResult> = None;
        for stmt_sql in &statements {
            let sql =
                database_domain::table_preview_sql(&EngineKind::PostgreSql, stmt_sql, max_rows);
            let res = self
                .execute_single_with_retry(&sql, max_rows, Usage::UserSql)
                .await?;
            if let Some(schema) = search_path_target(stmt_sql) {
                *self.active_schema.write() = Some(schema);
            }
            last_result = Some(res);
        }

        Ok(last_result.unwrap_or_else(QueryResult::empty))
    }

    async fn fetch_table_page(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        self.fetch_table_page_where(schema, table, None, offset, limit)
            .await
    }

    async fn fetch_table_page_where(
        &self,
        schema: Option<&str>,
        table: &str,
        where_clause: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        let sql = crate::session_manager::format_sql_table_page_query(
            &self.engine,
            schema,
            table,
            where_clause,
            offset,
            limit,
        );
        let mut res = if where_clause.is_some() {
            self.execute(&sql, limit.max(1)).await?
        } else {
            self.execute_single_with_retry(&sql, limit.max(1), Usage::Browser)
                .await?
        };
        res.page_offset = offset;
        res.source_table = Some(TableRef::new(schema.map(ToString::to_string), table));
        Ok(res)
    }

    async fn explain(&self, query: &str) -> Result<String> {
        let clean = crate::session_manager::extract_first_statement(query);
        if clean.is_empty() {
            anyhow::bail!("Enter a SQL statement before running Explain.");
        }
        let already_explain = clean
            .split_whitespace()
            .next()
            .is_some_and(|w| w.eq_ignore_ascii_case("explain"));
        let sql = if already_explain {
            clean
        } else {
            format!("EXPLAIN (FORMAT TEXT) {clean}")
        };
        let res = self.execute(&sql, 500).await?;
        if res.grid.col_count > 1 {
            return Ok(res.to_markdown());
        }
        let mut lines = Vec::new();
        for r in 0..res.grid.row_count {
            if let Some(v) = res.grid.get(r, 0) {
                lines.push(v.display_full());
            }
        }
        Ok(if lines.is_empty() {
            "-- Empty execution plan.".to_string()
        } else {
            lines.join("\n")
        })
    }

    async fn get_object_ddl(
        &self,
        kind: ObjectKind,
        schema: Option<&str>,
        name: &str,
    ) -> Result<String> {
        let client = self.ensure_client().await?;
        let s = schema.unwrap_or("public");
        match kind {
            ObjectKind::View => {
                let row = client
                    .query_one(
                        "SELECT pg_get_viewdef(format('%I.%I', $1::text, $2::text)::regclass, true)::text",
                        &[&s, &name],
                    )
                    .await?;
                let def: String = row
                    .try_get::<_, Option<String>>(0)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                Ok(format!(
                    "CREATE OR REPLACE VIEW {}.{}\nAS\n{def}",
                    self.engine.quote_identifier(s),
                    self.engine.quote_identifier(name)
                ))
            }
            ObjectKind::Routine => {
                let row = client
                    .query_one(
                        "SELECT pg_get_functiondef(p.oid)::text
                         FROM pg_proc p
                         JOIN pg_namespace n ON n.oid = p.pronamespace
                         WHERE n.nspname = $1 AND p.proname = $2
                         LIMIT 1",
                        &[&s, &name],
                    )
                    .await?;
                Ok(row
                    .try_get::<_, Option<String>>(0)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| format!("-- Routine definition unavailable for {s}.{name}")))
            }
            _ => Ok(format!(
                "-- Use Table Inspector DDL synthesis for {s}.{name}"
            )),
        }
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        if self.read_only {
            anyhow::bail!("Connection is in Read-Only mode.");
        }
        if statements.is_empty() {
            return Ok(0);
        }
        let client = self.client_for(Usage::UserSql).await?;
        // PostgreSQL executes one simple-query message as a unit. An explicit
        // BEGIN here strands the session on error and COMMIT would also commit
        // any pre-existing user transaction. Never retry a failed write.
        let batch = statements.join("\n;\n");
        client.batch_execute(&batch).await?;
        Ok(statements.len() as u64)
    }

    async fn close(&self) -> Result<()> {
        *self.client_slot.lock().await = PgState::Closed;
        Ok(())
    }
}

impl PostgresSession {
    async fn execute_single_with_retry(
        &self,
        sql: &str,
        max_rows: usize,
        usage: Usage,
    ) -> Result<QueryResult> {
        for attempt in 0..2 {
            let started = Instant::now();
            let client = self.client_for(usage).await?;

            let stmt = match tokio::time::timeout(self.query_timeout, client.prepare(sql)).await {
                Ok(Ok(s)) => s,
                Ok(Err(err)) if attempt == 0 && err.is_closed() => continue,
                Ok(Err(err)) => return Err(err.into()),
                Err(_) => {
                    anyhow::bail!("PostgreSQL query prepare timed out");
                }
            };

            if stmt.columns().is_empty() {
                let affected = match tokio::time::timeout(
                    self.query_timeout,
                    client.execute(&stmt, &[]),
                )
                .await
                {
                    Ok(Ok(a)) => a,
                    Ok(Err(err)) => return Err(err.into()),
                    Err(_) => {
                        anyhow::bail!("PostgreSQL statement timed out");
                    }
                };
                return Ok(QueryResult::command_ok(
                    affected,
                    started.elapsed().as_secs_f64() * 1000.0,
                    "PostgreSQL command executed",
                ));
            }

            let columns: Vec<ColumnMeta> = stmt
                .columns()
                .iter()
                .map(|c| ColumnMeta::simple(c.name(), format_pg_column_type(c.type_())))
                .collect();

            let empty_params = std::iter::empty::<&(dyn tokio_postgres::types::ToSql + Sync)>();
            let stream = match tokio::time::timeout(
                self.query_timeout,
                client.query_raw(&stmt, empty_params),
            )
            .await
            {
                Ok(Ok(s)) => s,
                Ok(Err(err)) => return Err(err.into()),
                Err(_) => {
                    anyhow::bail!("PostgreSQL query execution timed out");
                }
            };
            futures::pin_mut!(stream);

            let mut budget = database_domain::PreviewBudget::default();
            let mut grid = GridData::with_capacity(columns.len(), max_rows.min(1024));
            let mut has_more = false;
            loop {
                let next_res = match tokio::time::timeout(self.query_timeout, stream.next()).await {
                    Ok(item) => item,
                    Err(_) => {
                        anyhow::bail!("PostgreSQL result stream timed out");
                    }
                };
                let Some(item) = next_res else {
                    break;
                };
                // A late server error must reach the caller even when the
                // preview is full. Drain remaining rows without decoding them.
                let row = item?;
                if budget.full() || grid.row_count >= max_rows {
                    has_more = true;
                    continue;
                }
                let mut vals = Vec::with_capacity(columns.len());
                for i in 0..columns.len() {
                    vals.push(decode_pg_value(&row, i));
                }
                budget.push(&mut grid, vals);
            }

            return Ok(QueryResult {
                columns,
                grid,
                affected_rows: None,
                execution_time_ms: started.elapsed().as_secs_f64() * 1000.0,
                total_estimated_rows: None,
                page_offset: 0,
                has_more: has_more && !budget.full(),
                source_table: None,
                warnings: budget.warnings(),
                messages: Vec::new(),
                explain_plan: None,
            });
        }
        anyhow::bail!("PostgreSQL query failed after reconnect retry")
    }
}

fn format_pg_column_type(ty: &Type) -> String {
    match *ty.kind() {
        Kind::Array(ref elem) => format!("{}[]", format_pg_column_type(elem)),
        Kind::Domain(ref inner) => format!(
            "{} ({})",
            ty.name().to_ascii_uppercase(),
            format_pg_column_type(inner)
        ),
        _ => ty.name().to_ascii_uppercase(),
    }
}

struct DecodedPgValue(Value);

impl<'a> FromSql<'a> for DecodedPgValue {
    fn from_sql(
        ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(decode_pg_binary_by_type(ty, raw)))
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }
}

fn decode_pg_value(row: &Row, idx: usize) -> Value {
    let ty = row.columns()[idx].type_();
    match *ty {
        Type::BOOL => row
            .try_get::<_, Option<bool>>(idx)
            .ok()
            .flatten()
            .map(Value::Bool)
            .unwrap_or(Value::Null),
        Type::INT2 => row
            .try_get::<_, Option<i16>>(idx)
            .ok()
            .flatten()
            .map(|v| Value::I64(v as i64))
            .unwrap_or(Value::Null),
        Type::INT4 => row
            .try_get::<_, Option<i32>>(idx)
            .ok()
            .flatten()
            .map(|v| Value::I64(v as i64))
            .unwrap_or(Value::Null),
        Type::INT8 => row
            .try_get::<_, Option<i64>>(idx)
            .ok()
            .flatten()
            .map(Value::I64)
            .unwrap_or(Value::Null),
        Type::FLOAT4 => row
            .try_get::<_, Option<f32>>(idx)
            .ok()
            .flatten()
            .map(|v| Value::F64(v as f64))
            .unwrap_or(Value::Null),
        Type::FLOAT8 => row
            .try_get::<_, Option<f64>>(idx)
            .ok()
            .flatten()
            .map(Value::F64)
            .unwrap_or(Value::Null),
        Type::JSON | Type::JSONB => row
            .try_get::<_, Option<serde_json::Value>>(idx)
            .ok()
            .flatten()
            .map(|v| Value::Json(Arc::from(v.to_string())))
            .unwrap_or(Value::Null),
        Type::UUID => row
            .try_get::<_, Option<uuid::Uuid>>(idx)
            .ok()
            .flatten()
            .map(|u| Value::Uuid(*u.as_bytes()))
            .unwrap_or(Value::Null),
        Type::BYTEA => row
            .try_get::<_, Option<Vec<u8>>>(idx)
            .ok()
            .flatten()
            .map(|b| Value::Bytes(Arc::from(b.as_slice())))
            .unwrap_or(Value::Null),
        Type::TIMESTAMP => row
            .try_get::<_, Option<chrono::NaiveDateTime>>(idx)
            .ok()
            .flatten()
            .map(|dt| {
                Value::DateTime(
                    dt.format("%Y-%m-%d %H:%M:%S%.f")
                        .to_string()
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_compact_string(),
                )
            })
            .unwrap_or(Value::Null),
        Type::TIMESTAMPTZ => row
            .try_get::<_, Option<chrono::DateTime<chrono::Utc>>>(idx)
            .ok()
            .flatten()
            .map(|dt| Value::DateTime(dt.to_rfc3339().to_compact_string()))
            .unwrap_or(Value::Null),
        Type::DATE => row
            .try_get::<_, Option<chrono::NaiveDate>>(idx)
            .ok()
            .flatten()
            .map(|d| Value::DateTime(d.to_compact_string()))
            .unwrap_or(Value::Null),
        _ => match row.try_get::<_, Option<DecodedPgValue>>(idx) {
            Ok(Some(DecodedPgValue(v))) => v,
            Ok(None) => Value::Null,
            Err(_) => row
                .try_get::<_, Option<String>>(idx)
                .ok()
                .flatten()
                .map(|s| Value::Text(s.to_compact_string()))
                .unwrap_or(Value::Null),
        },
    }
}

fn decode_pg_binary_by_type(ty: &Type, raw: &[u8]) -> Value {
    use crate::spatial_and_type_codecs::{
        decode_hex_wkb_to_wkt, decode_pg_bit_varbit, decode_pg_date, decode_pg_inet,
        decode_pg_interval, decode_pg_macaddr, decode_pg_money, decode_pg_native_geom,
        decode_pg_numeric, decode_pg_pgvector, decode_pg_time, decode_pg_timestamp,
        decode_pg_timetz, decode_wkb_to_wkt,
    };

    match *ty.kind() {
        Kind::Domain(ref inner) => return decode_pg_binary_by_type(inner, raw),
        Kind::Enum(_) => {
            return Value::Text(String::from_utf8_lossy(raw).to_compact_string());
        }
        Kind::Array(ref elem) => {
            if let Some(json) = decode_pg_binary_array(elem, raw) {
                return Value::Json(Arc::from(json.to_string()));
            }
        }
        Kind::Range(ref elem) => {
            if let Some(text) = decode_pg_binary_range(elem, raw) {
                return Value::Text(text.to_compact_string());
            }
        }
        Kind::Multirange(ref range_ty) => {
            if let Some(text) = decode_pg_binary_multirange(range_ty, raw) {
                return Value::Text(text.to_compact_string());
            }
        }
        Kind::Composite(ref fields) => {
            if let Some(json) = decode_pg_binary_composite(fields, raw) {
                return Value::Json(Arc::from(json.to_string()));
            }
        }
        Kind::Simple | Kind::Pseudo => {}
        _ => {}
    }

    let name = ty.name();
    match name {
        "bool" if raw.len() == 1 => Value::Bool(raw[0] != 0),
        "char" if raw.len() == 1 => Value::I64((raw[0] as i8) as i64),
        "int2" if raw.len() == 2 => Value::I64(i16::from_be_bytes([raw[0], raw[1]]) as i64),
        "int4" if raw.len() == 4 => {
            Value::I64(i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as i64)
        }
        "int8" if raw.len() == 8 => {
            Value::I64(i64::from_be_bytes(raw.try_into().unwrap_or_default()))
        }
        "float4" if raw.len() == 4 => {
            Value::F64(f32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as f64)
        }
        "float8" if raw.len() == 8 => {
            Value::F64(f64::from_be_bytes(raw.try_into().unwrap_or_default()))
        }
        "oid" | "xid" | "cid" | "regclass" | "regtype" | "regproc" | "regprocedure"
        | "regnamespace" | "regoper" | "regoperator" | "regconfig" | "regdictionary"
            if raw.len() == 4 =>
        {
            Value::I64(u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as i64)
        }
        "xid8" if raw.len() == 8 => {
            let v = u64::from_be_bytes(raw.try_into().unwrap_or_default());
            i64::try_from(v)
                .map(Value::I64)
                .unwrap_or_else(|_| Value::Decimal(v.to_compact_string()))
        }
        "tid" if raw.len() == 6 => {
            let block = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
            let off = u16::from_be_bytes([raw[4], raw[5]]);
            Value::Text(format!("({block},{off})").to_compact_string())
        }
        "uuid" if raw.len() == 16 => Value::Uuid(raw.try_into().unwrap_or_default()),
        "bytea" => Value::Bytes(Arc::from(raw)),
        "numeric" => decode_pg_numeric(raw)
            .map(|s| Value::Decimal(s.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        "money" => decode_pg_money(raw)
            .map(|s| Value::Decimal(s.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        "date" => decode_pg_date(raw)
            .map(|s| Value::DateTime(s.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        "timestamp" => decode_pg_timestamp(raw, false)
            .map(|s| Value::DateTime(s.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        "timestamptz" => decode_pg_timestamp(raw, true)
            .map(|s| Value::DateTime(s.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        "time" => decode_pg_time(raw)
            .map(|s| Value::DateTime(s.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        "timetz" => decode_pg_timetz(raw)
            .map(|s| Value::DateTime(s.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        "interval" => decode_pg_interval(raw)
            .map(|s| Value::DateTime(s.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        "inet" | "cidr" => decode_pg_inet(raw)
            .map(|s| Value::Text(s.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        "macaddr" | "macaddr8" => decode_pg_macaddr(raw)
            .map(|s| Value::Text(s.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        "bit" | "varbit" => decode_pg_bit_varbit(raw)
            .map(|s| Value::Text(s.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        "geometry" | "geography" => decode_wkb_to_wkt(raw)
            .or_else(|| {
                std::str::from_utf8(raw)
                    .ok()
                    .and_then(|s| decode_hex_wkb_to_wkt(s).or_else(|| Some(s.to_string())))
            })
            .map(|s| Value::Text(s.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        "point" | "lseg" | "box" | "line" | "circle" | "path" | "polygon" => {
            decode_pg_native_geom(name, raw)
                .map(|s| Value::Text(s.to_compact_string()))
                .unwrap_or_else(|| Value::Bytes(Arc::from(raw)))
        }
        "vector" => decode_pg_pgvector(raw)
            .map(|s| Value::Json(Arc::from(s)))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        "json" => Value::Json(Arc::from(String::from_utf8_lossy(raw).as_ref())),
        "jsonb" => {
            let slice = if raw.first() == Some(&1) {
                &raw[1..]
            } else {
                raw
            };
            Value::Json(Arc::from(String::from_utf8_lossy(slice).as_ref()))
        }
        "ltree" | "lquery" | "ltxtquery" => {
            let slice = if raw.first() == Some(&1) {
                &raw[1..]
            } else {
                raw
            };
            Value::Text(String::from_utf8_lossy(slice).to_compact_string())
        }
        "hstore" => decode_pg_binary_hstore(raw)
            .map(|json| Value::Json(Arc::from(json.to_string())))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        "tsvector" => decode_pg_binary_tsvector(raw)
            .map(|s| Value::Text(s.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(raw))),
        _ => {
            let lower = name.to_ascii_lowercase();
            if (lower.contains("geom") || lower.contains("geog"))
                && let Some(wkt) = decode_wkb_to_wkt(raw)
            {
                return Value::Text(wkt.to_compact_string());
            }
            if let Ok(text) = std::str::from_utf8(raw) {
                if (lower.contains("geom") || lower.contains("geog"))
                    && let Some(wkt) = decode_hex_wkb_to_wkt(text)
                {
                    return Value::Text(wkt.to_compact_string());
                }
                if !text.bytes().any(|b| b == 0) {
                    return Value::Text(text.to_compact_string());
                }
            }
            Value::Bytes(Arc::from(raw))
        }
    }
}

fn value_to_json(val: Value) -> serde_json::Value {
    match val {
        Value::Null => serde_json::Value::Null,
        Value::Bool(b) => serde_json::Value::Bool(b),
        Value::I64(i) => serde_json::Value::from(i),
        Value::F64(f) => serde_json::Number::from_f64(f)
            .map(serde_json::Value::Number)
            .unwrap_or_else(|| serde_json::Value::String(f.to_string())),
        Value::Decimal(s) | Value::Text(s) | Value::DateTime(s) => {
            serde_json::Value::String(s.to_string())
        }
        Value::Json(j) => {
            serde_json::from_str(&j).unwrap_or_else(|_| serde_json::Value::String(j.to_string()))
        }
        Value::Uuid(u) => serde_json::Value::String(uuid::Uuid::from_bytes(u).to_string()),
        Value::Bytes(b) => serde_json::Value::String(format!("0x{}", hex::encode(b))),
    }
}

fn decode_pg_binary_array(elem_ty: &Type, raw: &[u8]) -> Option<serde_json::Value> {
    if raw.len() < 12 {
        return None;
    }
    let ndim = i32::from_be_bytes(raw[0..4].try_into().ok()?);
    if !(0..=8).contains(&ndim) {
        return None;
    }
    if ndim == 0 {
        return Some(serde_json::Value::Array(Vec::new()));
    }
    let ndim = ndim as usize;
    let mut offset = 12usize;
    let mut dims = Vec::with_capacity(ndim);
    let mut total = 1usize;
    for _ in 0..ndim {
        let len_slice = raw.get(offset..offset + 4)?;
        let dim_len = i32::from_be_bytes(len_slice.try_into().ok()?);
        if dim_len < 0 {
            return None;
        }
        let dim_usize = dim_len as usize;
        dims.push(dim_usize);
        total = total.checked_mul(dim_usize)?;
        offset += 8; // dim_len (4) + lbound (4)
    }
    if total > 100_000 {
        return None;
    }
    let mut flat = Vec::with_capacity(total);
    for _ in 0..total {
        let elem_len = i32::from_be_bytes(raw.get(offset..offset + 4)?.try_into().ok()?);
        offset += 4;
        if elem_len < 0 {
            flat.push(serde_json::Value::Null);
        } else {
            let elem_len = elem_len as usize;
            let bytes = raw.get(offset..offset + elem_len)?;
            offset += elem_len;
            flat.push(value_to_json(decode_pg_binary_by_type(elem_ty, bytes)));
        }
    }
    fn reshape(
        dims: &[usize],
        items: &mut std::vec::IntoIter<serde_json::Value>,
    ) -> serde_json::Value {
        if dims.len() <= 1 {
            let count = dims.first().copied().unwrap_or(0);
            return serde_json::Value::Array(items.take(count).collect());
        }
        let mut out = Vec::with_capacity(dims[0]);
        for _ in 0..dims[0] {
            out.push(reshape(&dims[1..], items));
        }
        serde_json::Value::Array(out)
    }
    let mut iter = flat.into_iter();
    Some(reshape(&dims, &mut iter))
}

fn decode_pg_binary_range(elem_ty: &Type, raw: &[u8]) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    const RANGE_EMPTY: u8 = 0x01;
    const RANGE_LB_INC: u8 = 0x02;
    const RANGE_UB_INC: u8 = 0x04;
    const RANGE_LB_INF: u8 = 0x08;
    const RANGE_UB_INF: u8 = 0x10;
    const RANGE_LB_NULL: u8 = 0x20;
    const RANGE_UB_NULL: u8 = 0x40;

    let flags = raw[0];
    if (flags & RANGE_EMPTY) != 0 {
        return Some("empty".to_string());
    }
    let mut offset = 1usize;
    let lower = if (flags & (RANGE_LB_INF | RANGE_LB_NULL)) != 0 {
        String::new()
    } else {
        let len = i32::from_be_bytes(raw.get(offset..offset + 4)?.try_into().ok()?);
        offset += 4;
        if len < 0 {
            String::new()
        } else {
            let bytes = raw.get(offset..offset + len as usize)?;
            offset += len as usize;
            decode_pg_binary_by_type(elem_ty, bytes).display_full()
        }
    };
    let upper = if (flags & (RANGE_UB_INF | RANGE_UB_NULL)) != 0 {
        String::new()
    } else {
        let len = i32::from_be_bytes(raw.get(offset..offset + 4)?.try_into().ok()?);
        offset += 4;
        if len < 0 {
            String::new()
        } else {
            let bytes = raw.get(offset..offset + len as usize)?;
            decode_pg_binary_by_type(elem_ty, bytes).display_full()
        }
    };
    let lb_ch = if (flags & RANGE_LB_INC) != 0 {
        '['
    } else {
        '('
    };
    let ub_ch = if (flags & RANGE_UB_INC) != 0 {
        ']'
    } else {
        ')'
    };
    Some(format!("{lb_ch}{lower},{upper}{ub_ch}"))
}

fn decode_pg_binary_multirange(range_ty: &Type, raw: &[u8]) -> Option<String> {
    let elem_ty = match *range_ty.kind() {
        Kind::Range(ref elem) => elem,
        _ => range_ty,
    };
    if raw.len() < 4 {
        return None;
    }
    let count = u32::from_be_bytes(raw[0..4].try_into().ok()?) as usize;
    if count > 50_000 {
        return None;
    }
    let mut offset = 4usize;
    let mut parts = Vec::with_capacity(count);
    for _ in 0..count {
        let len = i32::from_be_bytes(raw.get(offset..offset + 4)?.try_into().ok()?);
        offset += 4;
        if len < 0 {
            continue;
        }
        let slice = raw.get(offset..offset + len as usize)?;
        offset += len as usize;
        parts.push(decode_pg_binary_range(elem_ty, slice)?);
    }
    Some(format!("{{{}}}", parts.join(", ")))
}

fn decode_pg_binary_composite(
    fields: &[tokio_postgres::types::Field],
    raw: &[u8],
) -> Option<serde_json::Value> {
    if raw.len() < 4 {
        return None;
    }
    let ncols = i32::from_be_bytes(raw[0..4].try_into().ok()?);
    if ncols < 0 || (ncols as usize) > fields.len() {
        return None;
    }
    let mut offset = 4usize;
    let mut map = serde_json::Map::new();
    for field in fields.iter().take(ncols as usize) {
        let _oid = u32::from_be_bytes(raw.get(offset..offset + 4)?.try_into().ok()?);
        let len = i32::from_be_bytes(raw.get(offset + 4..offset + 8)?.try_into().ok()?);
        offset += 8;
        let jval = if len < 0 {
            serde_json::Value::Null
        } else {
            let bytes = raw.get(offset..offset + len as usize)?;
            offset += len as usize;
            value_to_json(decode_pg_binary_by_type(field.type_(), bytes))
        };
        map.insert(field.name().to_string(), jval);
    }
    Some(serde_json::Value::Object(map))
}

fn decode_pg_binary_hstore(raw: &[u8]) -> Option<serde_json::Value> {
    if raw.len() < 4 {
        return None;
    }
    let count = i32::from_be_bytes(raw[0..4].try_into().ok()?);
    if !(0..=100_000).contains(&count) {
        return None;
    }
    let mut offset = 4usize;
    let mut map = serde_json::Map::new();
    for _ in 0..count {
        let klen = i32::from_be_bytes(raw.get(offset..offset + 4)?.try_into().ok()?);
        offset += 4;
        if klen < 0 {
            return None;
        }
        let key = String::from_utf8_lossy(raw.get(offset..offset + klen as usize)?).to_string();
        offset += klen as usize;
        let vlen = i32::from_be_bytes(raw.get(offset..offset + 4)?.try_into().ok()?);
        offset += 4;
        let val = if vlen < 0 {
            serde_json::Value::Null
        } else {
            let s = String::from_utf8_lossy(raw.get(offset..offset + vlen as usize)?).to_string();
            offset += vlen as usize;
            serde_json::Value::String(s)
        };
        map.insert(key, val);
    }
    Some(serde_json::Value::Object(map))
}

fn decode_pg_binary_tsvector(raw: &[u8]) -> Option<String> {
    if raw.len() < 4 {
        return None;
    }
    let nwords = i32::from_be_bytes(raw[0..4].try_into().ok()?);
    if !(0..=100_000).contains(&nwords) {
        return None;
    }
    let mut offset = 4usize;
    let mut entries = Vec::with_capacity(nwords as usize);
    for _ in 0..nwords {
        let nul_rel = raw.get(offset..)?.iter().position(|&b| b == 0)?;
        let word = String::from_utf8_lossy(raw.get(offset..offset + nul_rel)?).to_string();
        offset += nul_rel + 1;
        let npos = u16::from_be_bytes(raw.get(offset..offset + 2)?.try_into().ok()?) as usize;
        offset += 2;
        let mut pos_list = Vec::with_capacity(npos);
        for _ in 0..npos {
            let pos = u16::from_be_bytes(raw.get(offset..offset + 2)?.try_into().ok()?);
            offset += 2;
            let weight = match (pos >> 14) & 0x3 {
                3 => "A",
                2 => "B",
                1 => "C",
                _ => "",
            };
            let idx = pos & 0x3FFF;
            pos_list.push(format!("{idx}{weight}"));
        }
        if pos_list.is_empty() {
            entries.push(format!("'{word}'"));
        } else {
            entries.push(format!("'{word}':{}", pos_list.join(",")));
        }
    }
    Some(entries.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires disposable loopback PostgreSQL"]
    async fn postgres_grid_batch_recovers_on_failure_and_respects_user_transactions() -> Result<()>
    {
        let mut profile = ConnectionProfile::new("local", EngineKind::PostgreSql);
        profile.host = "127.0.0.1".into();
        profile.port = Some(54789);
        profile.username = "kosh".into();
        profile.database = "postgres".into();
        profile.tls_mode = TlsMode::Disable;
        let session = PostgresSession::connect(&profile).await?;
        session
            .execute("CREATE TEMP TABLE edits (id int PRIMARY KEY)", 1)
            .await?;
        let count = session
            .execute_batch_statements(&[
                "INSERT INTO edits VALUES (1)".into(),
                "INSERT INTO edits VALUES (2)".into(),
            ])
            .await?;
        assert_eq!(count, 2);

        // Both statements must parse. The second fails during execution.
        let err = session
            .execute_batch_statements(&[
                "UPDATE edits SET id = 3 WHERE id = 2;".into(),
                "INSERT INTO edits VALUES (3);".into(),
            ])
            .await
            .unwrap_err();
        let db_err = err.downcast_ref::<tokio_postgres::Error>().unwrap();
        assert_eq!(
            db_err.code(),
            Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION)
        );
        let ids = "SELECT id FROM edits ORDER BY id";
        let result = session.execute(ids, 2).await?;
        assert_eq!(result.grid.row_count, 2);
        assert_eq!(result.grid.get(1, 0).unwrap().display_full(), "2");

        session.execute("BEGIN", 1).await?;
        session
            .execute_batch_statements(&["DELETE FROM edits WHERE id = 2;".into()])
            .await?;
        assert_eq!(session.execute(ids, 2).await?.grid.row_count, 1);
        session.execute("ROLLBACK", 1).await?;
        assert_eq!(session.execute(ids, 2).await?.grid.row_count, 2);
        session.close().await
    }

    #[tokio::test]
    #[ignore = "requires disposable loopback PostgreSQL with public.sample"]
    async fn postgres_idle_release_and_concurrent_resume_preserve_sessions() -> Result<()> {
        let mut profile = ConnectionProfile::new("local", EngineKind::PostgreSql);
        profile.host = "127.0.0.1".into();
        profile.port = Some(54789);
        profile.username = "kosh".into();
        profile.database = "postgres".into();
        profile.tls_mode = TlsMode::Disable;
        profile
            .options
            .insert("browser_idle_secs".into(), "1".into());

        let (observer, _) =
            PostgresSession::open_raw_client(&profile, Duration::from_secs(5), None).await?;
        let session = PostgresSession::connect(&profile).await?;
        session.set_active_database("public").await?;
        session.introspect_catalog().await?;
        session.fetch_table_page(None, "sample", 0, 1).await?;
        assert_eq!(
            session.activity().await,
            database_domain::SessionActivity::Browsing
        );
        let active = session.ensure_client().await?;
        let old_pid: i32 = active
            .query_one("SELECT pg_backend_pid()", &[])
            .await?
            .get(0);
        active.simple_query("SELECT pg_sleep(1.2)").await?;
        assert!(matches!(
            *session.client_slot.lock().await,
            PgState::Browsing { .. }
        ));
        drop(active);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(matches!(*session.client_slot.lock().await, PgState::Idle));
        assert_eq!(
            session.activity().await,
            database_domain::SessionActivity::Released
        );
        let gone = observer
            .query_opt("SELECT 1 FROM pg_stat_activity WHERE pid = $1", &[&old_pid])
            .await?;
        assert!(gone.is_none());

        let clients =
            futures::future::try_join_all((0..24).map(|_| session.ensure_client())).await?;
        assert!(
            clients
                .iter()
                .all(|client| Arc::ptr_eq(&clients[0], client))
        );
        let row = clients[0]
            .query_one(
                "SELECT pg_backend_pid(), current_setting('search_path')",
                &[],
            )
            .await?;
        assert_ne!(row.get::<_, i32>(0), old_pid);
        assert_eq!(row.get::<_, String>(1), "public, public");
        drop(clients);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(matches!(*session.client_slot.lock().await, PgState::Idle));

        session
            .execute("SET search_path TO pg_catalog, public", 1)
            .await?;
        assert_eq!(session.active_database().as_deref(), Some("pg_catalog"));
        assert!(session.execute("SET search_path TO", 1).await.is_err());
        assert_eq!(session.active_database().as_deref(), Some("pg_catalog"));
        session
            .execute("BEGIN; CREATE TEMP TABLE held AS SELECT 42 AS n", 1)
            .await?;
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(
            session.activity().await,
            database_domain::SessionActivity::Pinned
        );
        let result = session.execute("SELECT n FROM held", 1).await?;
        assert_eq!(result.grid.get(0, 0).unwrap().display_full(), "42");
        session.execute("ROLLBACK", 1).await?;
        session.close().await?;
        assert!(session.ping().await.is_err());

        let filtered = PostgresSession::connect(&profile).await?;
        filtered
            .fetch_table_page_where(None, "sample", Some("id = 1"), 0, 1)
            .await?;
        assert!(matches!(
            *filtered.client_slot.lock().await,
            PgState::Pinned(_)
        ));
        filtered.close().await?;
        let batch = PostgresSession::connect(&profile).await?;
        batch
            .execute_batch_statements(&["SELECT 1;".to_string()])
            .await?;
        assert!(matches!(
            *batch.client_slot.lock().await,
            PgState::Pinned(_)
        ));
        batch.close().await
    }

    #[test]
    fn postgres_tls_config_never_panics_with_multiple_providers() {
        ensure_tls_crypto_provider();
        let cfg = build_postgres_tls_config().expect("explicit ring rustls ClientConfig");
        assert!(cfg.alpn_protocols.is_empty());
    }

    #[test]
    fn decode_pg_binary_by_type_handles_postgis_arrays_ranges_and_custom_types() {
        use tokio_postgres::types::Kind;

        let postgis_geom = Type::new(
            "geometry".to_string(),
            16385,
            Kind::Simple,
            "public".to_string(),
        );
        let mut ewkb = vec![0x01];
        ewkb.extend_from_slice(&0x2000_0001u32.to_le_bytes());
        ewkb.extend_from_slice(&4326i32.to_le_bytes());
        ewkb.extend_from_slice(&77.5946f64.to_le_bytes());
        ewkb.extend_from_slice(&12.9716f64.to_le_bytes());
        assert_eq!(
            decode_pg_binary_by_type(&postgis_geom, &ewkb),
            Value::Text("SRID=4326;POINT(77.5946 12.9716)".into())
        );

        let pt_ty = Type::POINT;
        let mut pt = Vec::new();
        pt.extend_from_slice(&10.0f64.to_be_bytes());
        pt.extend_from_slice(&20.5f64.to_be_bytes());
        assert_eq!(
            decode_pg_binary_by_type(&pt_ty, &pt),
            Value::Text("(10,20.5)".into())
        );

        let enum_ty = Type::new(
            "order_status".to_string(),
            16400,
            Kind::Enum(vec!["pending".into(), "paid".into()]),
            "public".to_string(),
        );
        assert_eq!(
            decode_pg_binary_by_type(&enum_ty, b"paid"),
            Value::Text("paid".into())
        );

        // PG INT4 array [10, NULL, 30]
        let mut arr = Vec::new();
        arr.extend_from_slice(&1i32.to_be_bytes()); // ndim
        arr.extend_from_slice(&1i32.to_be_bytes()); // has_null
        arr.extend_from_slice(&23u32.to_be_bytes()); // int4 oid
        arr.extend_from_slice(&3i32.to_be_bytes()); // len = 3
        arr.extend_from_slice(&1i32.to_be_bytes()); // lbound = 1
        arr.extend_from_slice(&4i32.to_be_bytes());
        arr.extend_from_slice(&10i32.to_be_bytes());
        arr.extend_from_slice(&(-1i32).to_be_bytes());
        arr.extend_from_slice(&4i32.to_be_bytes());
        arr.extend_from_slice(&30i32.to_be_bytes());
        assert_eq!(
            decode_pg_binary_by_type(&Type::INT4_ARRAY, &arr),
            Value::Json(Arc::from("[10,null,30]"))
        );
    }

    #[test]
    fn postgres_tls_respects_the_stronger_requirement() {
        for mode in [TlsMode::Require, TlsMode::VerifyFull] {
            assert!(postgres_tls_mode(mode, SslMode::Disable).is_err());
            assert_eq!(
                postgres_tls_mode(mode, SslMode::Prefer).unwrap(),
                SslMode::Require
            );
        }
        assert!(postgres_tls_mode(TlsMode::Disable, SslMode::Require).is_err());
        assert_eq!(
            postgres_tls_mode(TlsMode::Prefer, SslMode::Require).unwrap(),
            SslMode::Require
        );
        assert_eq!(
            postgres_tls_mode(TlsMode::Prefer, SslMode::Disable).unwrap(),
            SslMode::Disable
        );
    }

    #[tokio::test]
    async fn postgres_declined_tls_and_bad_handshakes_do_not_retry_plaintext() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        for (mode, response) in [
            (TlsMode::Require, b'N'),
            (TlsMode::VerifyFull, b'N'),
            (TlsMode::Prefer, b'S'),
        ] {
            let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut p = ConnectionProfile::new("TLS fixture", EngineKind::PostgreSql);
            p.host = "127.0.0.1".into();
            p.port = Some(server.local_addr().unwrap().port());
            p.username = "fixture".into();
            p.tls_mode = mode;
            let check = async {
                let (mut socket, _) = server.accept().await.unwrap();
                let mut ssl_request = [0; 8];
                socket.read_exact(&mut ssl_request).await.unwrap();
                assert_eq!(ssl_request, [0, 0, 0, 8, 4, 210, 22, 47]);
                socket.write_all(&[response]).await.unwrap();
                if response == b'N' {
                    let mut buf = [0; 1];
                    assert_eq!(socket.read(&mut buf).await.unwrap(), 0);
                }
                drop(socket);
                assert!(
                    tokio::time::timeout(Duration::from_millis(150), server.accept())
                        .await
                        .is_err()
                );
            };
            let run = async {
                let (result, ()) = tokio::join!(PostgresSession::connect(&p), check);
                assert!(result.is_err());
            };
            tokio::time::timeout(Duration::from_secs(5), run)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn postgres_unreachable_host_returns_err_cleanly_without_panic() {
        let mut prof = ConnectionProfile::new("Unreachable PG", EngineKind::PostgreSql);
        prof.host = "127.0.0.1".to_string();
        prof.port = Some(59999);
        prof.tls_mode = TlsMode::Prefer;
        prof.query_timeout_secs = 5;
        let res = PostgresSession::connect(&prof).await;
        assert!(res.is_err());
    }
}
