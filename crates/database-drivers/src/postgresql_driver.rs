use anyhow::{Context, Result};
use async_trait::async_trait;
use compact_str::ToCompactString;
use futures::StreamExt as _;
use parking_lot::RwLock;
use rustls::ClientConfig;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio_postgres::{Client, NoTls, Row, types::Type};
use tokio_postgres_rustls::MakeRustlsConnect;
use database_domain::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DataTypeInfo, DatabaseInfo,
    EngineKind, EventTriggerInfo, ExtensionInfo, ForeignKeyInfo, GridData, IndexInfo, QueryResult,
    RoleInfo, RoutineInfo, RoutineKind, RoutineParam, SchemaInfo, SequenceInfo, TableInfo,
    TableKind, TableRef, TlsMode, TriggerInfo, Value,
};

use crate::session_manager::{
    DatabaseSession, ObjectKind, connect_timeout_for, ensure_tls_crypto_provider,
    split_sql_statements,
};

pub struct PostgresSession {
    profile: ConnectionProfile,
    client_slot: Mutex<Option<Arc<Client>>>,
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

impl PostgresSession {
    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        ensure_tls_crypto_provider();
        let query_timeout = Duration::from_secs(profile.query_timeout_secs.clamp(5, 600));
        let (client, db_name) = Self::open_raw_client(profile, query_timeout, None).await?;
        Ok(Self {
            profile: profile.clone(),
            client_slot: Mutex::new(Some(Arc::new(client))),
            engine: EngineKind::PostgreSql,
            database: db_name,
            active_schema: RwLock::new(None),
            read_only: profile.read_only,
            query_timeout,
        })
    }

    async fn open_raw_client(
        profile: &ConnectionProfile,
        query_timeout: Duration,
        active_schema: Option<&str>,
    ) -> Result<(Client, String)> {
        let conn_timeout = connect_timeout_for(profile);
        let mut cfg = tokio_postgres::Config::new();
        let mut force_plaintext = matches!(profile.tls_mode, TlsMode::Disable);

        if let Some(uri) = &profile.uri
            && !uri.is_empty()
        {
            if uri.to_ascii_lowercase().contains("sslmode=disable") {
                force_plaintext = true;
            }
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
        cfg.application_name("Kosh");
        cfg.connect_timeout(conn_timeout);
        cfg.keepalives(true);
        cfg.keepalives_idle(Duration::from_secs(30));

        let client = if force_plaintext {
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
                Ok(Err(err)) if matches!(profile.tls_mode, TlsMode::Prefer) => {
                    tracing::debug!(
                        "PostgreSQL TLS preferred failed ({err}), falling back to plaintext"
                    );
                    let (client, connection) =
                        tokio::time::timeout(conn_timeout, cfg.connect(NoTls))
                            .await
                            .context("PostgreSQL plaintext fallback timed out")??;
                    tokio::spawn(async move {
                        if let Err(err) = connection.await {
                            tracing::warn!("PostgreSQL connection error: {err}");
                        }
                    });
                    client
                }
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
            .map(|s| format!(" SET search_path TO \"{}\", public;", s.replace('"', "\"\"")))
            .unwrap_or_default();
        let _ = tokio::time::timeout(
            Duration::from_secs(3),
            client.batch_execute(&format!(
                "SET statement_timeout = {stmt_ms}; SET lock_timeout = 5000;{search_stmt}"
            )),
        )
        .await;

        let db_name = if !profile.database.is_empty() {
            profile.database.clone()
        } else {
            cfg.get_dbname().unwrap_or("postgres").to_string()
        };
        Ok((client, db_name))
    }

    async fn ensure_client(&self) -> Result<Arc<Client>> {
        let mut guard = self.client_slot.lock().await;
        if let Some(existing) = guard.as_ref()
            && !existing.is_closed()
        {
            return Ok(existing.clone());
        }
        let schema = self.active_schema.read().clone();
        let (client, _) =
            Self::open_raw_client(&self.profile, self.query_timeout, schema.as_deref()).await?;
        let arc = Arc::new(client);
        *guard = Some(arc.clone());
        Ok(arc)
    }

    async fn reconnect_client(&self) -> Result<Arc<Client>> {
        let mut guard = self.client_slot.lock().await;
        guard.take();
        let schema = self.active_schema.read().clone();
        let (client, _) =
            Self::open_raw_client(&self.profile, self.query_timeout, schema.as_deref()).await?;
        let arc = Arc::new(client);
        *guard = Some(arc.clone());
        Ok(arc)
    }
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
        *self.active_schema.write() = Some(trimmed.to_string());
        let client = self.ensure_client().await?;
        let quoted = self.engine.quote_identifier(trimmed);
        let _ = tokio::time::timeout(
            Duration::from_secs(3),
            client.batch_execute(&format!("SET search_path TO {quoted}, public;")),
        )
        .await;
        Ok(())
    }

    async fn ping(&self) -> Result<()> {
        let client = self.ensure_client().await?;
        if let Err(err) = client.simple_query("SELECT 1").await {
            if err.is_closed() {
                let fresh = self.reconnect_client().await?;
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
        let (version_res, table_rows_res) = tokio::time::timeout(
            meta_timeout,
            async {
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
            },
        )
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
            let identity_kind: String = r.try_get::<_, Option<String>>(6).ok().flatten().unwrap_or_default();
            let is_pk = pk_set.contains(&(sname.clone(), tname.clone(), cname.clone()));
            let is_unique = is_pk || uniq_set.contains(&(sname.clone(), tname.clone(), cname.clone()));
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

            let schema_entry = schemas
                .entry(sname.clone())
                .or_insert_with(|| SchemaInfo {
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
                let idef: String = r.try_get::<_, Option<String>>(3).ok().flatten().unwrap_or_default();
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
                let on_upd = r.try_get::<_, Option<String>>(7).ok().flatten().and_then(|c| pg_fk_action_label(&c));
                let on_del = r.try_get::<_, Option<String>>(8).ok().flatten().and_then(|c| pg_fk_action_label(&c));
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
                let args: String = r.try_get::<_, Option<String>>(5).ok().flatten().unwrap_or_default();
                let params = args
                    .split(',')
                    .filter(|s| !s.trim().is_empty())
                    .map(|arg| RoutineParam {
                        name: arg.trim().to_string(),
                        mode: "IN".to_string(),
                        data_type: String::new(),
                    })
                    .collect();

                let schema_entry = schemas
                    .entry(sname.clone())
                    .or_insert_with(|| SchemaInfo {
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

        let (ext_res, evtrg_res, roles_res) = tokio::time::timeout(
            Duration::from_secs(5),
            async {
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
            },
        )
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
                let enabled_flag: String = r.try_get::<_, Option<String>>(2).ok().flatten().unwrap_or_default();
                Some(EventTriggerInfo {
                    name,
                    event: r.try_get::<_, Option<String>>(1).ok().flatten().unwrap_or_default(),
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
                    can_login: r.try_get::<_, Option<bool>>(1).ok().flatten().unwrap_or(false),
                    is_superuser: r.try_get::<_, Option<bool>>(2).ok().flatten().unwrap_or(false),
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
                if !matches!(head.as_str(), "SELECT" | "WITH" | "EXPLAIN" | "SHOW" | "SET") {
                    anyhow::bail!("Connection is in Read-Only mode.");
                }
            }
        }

        let mut last_result: Option<QueryResult> = None;
        for stmt_sql in &statements {
            let lower = stmt_sql.to_ascii_lowercase();
            if lower.starts_with("set search_path")
                && let Some((_, rhs)) = stmt_sql.split_once(['=', ' '].as_ref())
            {
                let first_schema = rhs
                    .trim_start_matches(|c: char| c.is_whitespace() || c == '=' || c == 't' || c == 'o')
                    .split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches('"')
                    .to_string();
                if !first_schema.is_empty() {
                    *self.active_schema.write() = Some(first_schema);
                }
            }
            let res = self.execute_single_with_retry(stmt_sql, max_rows).await?;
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
        let target = self.engine.quote_table_ref(schema, table);
        let sql = format!("SELECT * FROM {target} LIMIT {limit} OFFSET {offset}");
        let mut res = self.execute(&sql, limit).await?;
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
                let def: String = row.try_get::<_, Option<String>>(0).ok().flatten().unwrap_or_default();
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
            _ => Ok(format!("-- Use Table Inspector DDL synthesis for {s}.{name}")),
        }
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        if self.read_only {
            anyhow::bail!("Connection is in Read-Only mode.");
        }
        let client = self.ensure_client().await?;
        let batch = format!("BEGIN;\n{}\nCOMMIT;", statements.join("\n"));
        if let Err(err) = client.batch_execute(&batch).await {
            if err.is_closed() {
                let fresh = self.reconnect_client().await?;
                fresh.batch_execute(&batch).await?;
            } else {
                return Err(err.into());
            }
        }
        Ok(statements.len() as u64)
    }

    async fn close(&self) -> Result<()> {
        let mut guard = self.client_slot.lock().await;
        guard.take();
        Ok(())
    }
}

impl PostgresSession {
    async fn execute_single_with_retry(&self, sql: &str, max_rows: usize) -> Result<QueryResult> {
        for attempt in 0..2 {
            let started = Instant::now();
            let client = if attempt == 0 {
                self.ensure_client().await?
            } else {
                self.reconnect_client().await?
            };

            let stmt = match tokio::time::timeout(self.query_timeout, client.prepare(sql)).await {
                Ok(Ok(s)) => s,
                Ok(Err(err)) if attempt == 0 && err.is_closed() => continue,
                Ok(Err(err)) => return Err(err.into()),
                Err(_) => {
                    self.client_slot.lock().await.take();
                    if attempt == 0 {
                        continue;
                    }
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
                    Ok(Err(err)) if attempt == 0 && err.is_closed() => continue,
                    Ok(Err(err)) => return Err(err.into()),
                    Err(_) => {
                        self.client_slot.lock().await.take();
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
                .map(|c| ColumnMeta::simple(c.name(), c.type_().name().to_ascii_uppercase()))
                .collect();

            let empty_params = std::iter::empty::<&(dyn tokio_postgres::types::ToSql + Sync)>();
            let stream = match tokio::time::timeout(
                self.query_timeout,
                client.query_raw(&stmt, empty_params),
            )
            .await
            {
                Ok(Ok(s)) => s,
                Ok(Err(err)) if attempt == 0 && err.is_closed() => continue,
                Ok(Err(err)) => return Err(err.into()),
                Err(_) => {
                    self.client_slot.lock().await.take();
                    anyhow::bail!("PostgreSQL query execution timed out");
                }
            };
            futures::pin_mut!(stream);

            let mut grid = GridData::with_capacity(columns.len(), max_rows.min(1024));
            let mut has_more = false;
            loop {
                let next_res = match tokio::time::timeout(self.query_timeout, stream.next()).await {
                    Ok(item) => item,
                    Err(_) => {
                        self.client_slot.lock().await.take();
                        anyhow::bail!("PostgreSQL result stream timed out");
                    }
                };
                let Some(item) = next_res else {
                    break;
                };
                let row = item?;
                if grid.row_count >= max_rows {
                    has_more = true;
                    break;
                }
                let mut vals = Vec::with_capacity(columns.len());
                for i in 0..columns.len() {
                    vals.push(decode_pg_value(&row, i));
                }
                grid.push_row(vals);
            }

            return Ok(QueryResult {
                columns,
                grid,
                affected_rows: None,
                execution_time_ms: started.elapsed().as_secs_f64() * 1000.0,
                total_estimated_rows: None,
                page_offset: 0,
                has_more,
                source_table: None,
                warnings: Vec::new(),
                messages: Vec::new(),
                explain_plan: None,
            });
        }
        anyhow::bail!("PostgreSQL query failed after reconnect retry")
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
            .map(|dt| Value::DateTime(dt.to_compact_string()))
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
        _ => row
            .try_get::<_, Option<String>>(idx)
            .ok()
            .flatten()
            .map(|s| Value::Text(s.to_compact_string()))
            .unwrap_or(Value::Null),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postgres_tls_config_never_panics_with_multiple_providers() {
        ensure_tls_crypto_provider();
        let cfg = build_postgres_tls_config().expect("explicit ring rustls ClientConfig");
        assert!(cfg.alpn_protocols.is_empty());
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
