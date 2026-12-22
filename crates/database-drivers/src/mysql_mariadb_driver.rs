mod login;

use anyhow::{Context, Result};
use async_trait::async_trait;
use compact_str::ToCompactString;
use database_domain::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DatabaseInfo, DbEventInfo,
    EngineKind, ForeignKeyInfo, GridData, IndexInfo, QueryResult, RoleInfo, RoutineInfo,
    RoutineKind, SchemaInfo, TableInfo, TableKind, TableRef, TriggerInfo, Value,
};
use mysql_async::{
    Conn, Opts, OptsBuilder, SslOpts, Value as MyValue, consts::ColumnType, prelude::Queryable,
};
use parking_lot::RwLock;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

use crate::session_manager::{
    DatabaseSession, ObjectKind, connect_timeout_for, ensure_tls_crypto_provider,
    query_timeout_for, split_sql_statements,
};

struct MysqlConnState {
    closed: bool,
    pinned: bool,
    last_used: Instant,
    idle_timer_running: bool,
    conn: Option<Conn>,
    applied_database: Option<String>,
}

/// Strictly bounded single-connection MySQL/MariaDB session.
///
/// Reuses one connection per saved profile so constrained servers (such as
/// Amazon RDS / shared MySQL instances) are never flooded with `max_connections`
/// bursts, automatically re-selects the active database after idle reconnects or
/// OS app switches, and keeps `USE <db>` synchronized across queries.
pub struct MysqlSession {
    opts: Opts,
    conn_state: Arc<Mutex<MysqlConnState>>,
    engine: EngineKind,
    active_db: RwLock<Option<String>>,
    read_only: bool,
    conn_timeout: Duration,
    browser_idle: Duration,
    query_timeout: Duration,
}

fn quote_mysql_ident(ident: &str) -> String {
    format!("`{}`", ident.replace('`', "``"))
}

fn extract_use_database_target(stmt: &str) -> Option<String> {
    let trimmed = stmt.trim().trim_end_matches(';').trim();
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let head = parts.next()?;
    if !head.eq_ignore_ascii_case("USE") {
        return None;
    }
    let rest = parts.next()?.trim();
    if rest.is_empty() {
        return None;
    }
    let unquoted = rest
        .strip_prefix('`')
        .and_then(|s| s.strip_suffix('`'))
        .or_else(|| rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
        .unwrap_or(rest)
        .trim();
    if unquoted.is_empty() {
        None
    } else {
        Some(unquoted.to_string())
    }
}

fn is_mysql_reconnectable_error(err: &mysql_async::Error) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("connection closed")
        || msg.contains("server is closed")
        || msg.contains("connection to the server is closed")
        || msg.contains("broken pipe")
        || msg.contains("unexpected eof")
        || msg.contains("connection reset")
        || msg.contains("server has gone away")
        || msg.contains("lost connection")
        || msg.contains("can't assign requested address")
        || msg.contains("os error 49")
        || msg.contains("os error 54")
        || msg.contains("os error 32")
        || msg.contains("error 2006")
        || msg.contains("error 2013")
        || msg.contains("error 4031")
}

impl MysqlSession {
    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        ensure_tls_crypto_provider();
        let conn_timeout = connect_timeout_for(profile);
        let query_timeout = query_timeout_for(profile);
        let explicit_db =
            (!profile.database.trim().is_empty()).then(|| profile.database.trim().to_string());

        let (mut opts_builder, uri_db) = if let Some(uri) = &profile.uri
            && !uri.is_empty()
        {
            let parsed = Opts::from_url(uri).context("Invalid MySQL/MariaDB URI")?;
            let db_from_uri = parsed
                .db_name()
                .map(ToString::to_string)
                .filter(|s| !s.is_empty());
            (OptsBuilder::from_opts(parsed), db_from_uri)
        } else {
            let mut b = OptsBuilder::default()
                .ip_or_hostname(&profile.host)
                .tcp_port(profile.effective_port());
            if !profile.username.is_empty() {
                b = b.user(Some(&profile.username));
            }
            if !profile.password.is_empty() {
                b = b.pass(Some(&profile.password));
            }
            (b, None)
        };

        let initial_db = explicit_db.or(uri_db);
        if let Some(db) = &initial_db {
            opts_builder = opts_builder.db_name(Some(db));
        }

        if profile.tls_mode.requires_tls() {
            opts_builder = opts_builder.ssl_opts(Some(SslOpts::default()));
        }

        // mysql_async otherwise opens TCP, reads @@socket, then attempts a
        // second login on the local machine. Keep the requested transport.
        // An explicit socket path still goes straight to that socket.
        let opts = Opts::from(opts_builder.prefer_socket(false));
        let session = Self {
            opts,
            conn_state: Arc::new(Mutex::new(MysqlConnState {
                closed: false,
                pinned: false,
                last_used: Instant::now(),
                idle_timer_running: false,
                conn: None,
                applied_database: None,
            })),
            engine: profile.engine.clone(),
            active_db: RwLock::new(initial_db),
            read_only: profile.read_only,
            conn_timeout,
            browser_idle: crate::session_manager::browser_idle_timeout_for(profile),
            query_timeout,
        };

        {
            let mut guard = session.conn_state.lock().await;
            session.open_fresh_conn(&mut guard).await?;
        }
        Ok(session)
    }

    // Only catalog and generated table reads are stateless. Once the user
    // runs SQL, preserve temporary tables, transactions and session variables.
    fn release_idle_browser(state: &Arc<Mutex<MysqlConnState>>, idle: Duration) {
        let weak = Arc::downgrade(state);
        tokio::spawn(async move {
            let mut delay = idle;
            loop {
                tokio::time::sleep(delay).await;
                let Some(state) = weak.upgrade() else { return };
                let mut guard = state.lock().await;
                if guard.closed || guard.pinned {
                    return;
                }
                delay = idle.saturating_sub(guard.last_used.elapsed());
                if delay.is_zero() {
                    if let Some(conn) = guard.conn.take() {
                        guard.applied_database = None;
                        let _ =
                            tokio::time::timeout(Duration::from_secs(2), conn.disconnect()).await;
                    }
                    guard.idle_timer_running = false;
                    return;
                }
            }
        });
    }

    async fn open_fresh_conn<'a>(&self, state: &'a mut MysqlConnState) -> Result<&'a mut Conn> {
        anyhow::ensure!(!state.closed, "MySQL session disconnected");
        anyhow::ensure!(
            !state.pinned,
            "MySQL connection lost. Reconnect to start a new session."
        );
        if let Some(old) = state.conn.take() {
            let _ = tokio::time::timeout(Duration::from_secs(1), old.disconnect()).await;
        }
        state.applied_database = None;

        let mut opts = self.opts.clone();
        let target_db = self.active_db.read().clone();
        if let Some(db) = &target_db {
            let mut b = OptsBuilder::from_opts(opts);
            b = b.db_name(Some(db));
            opts = Opts::from(b);
        }

        // Respect server capacity errors. Retrying 1040 adds load at saturation.
        let mut conn = login::connect(opts, self.conn_timeout).await?;

        let exec_ms = (self.query_timeout.as_millis() as u64).min(600_000);
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            conn.query_drop(format!("SET SESSION MAX_EXECUTION_TIME = {exec_ms}")),
        )
        .await;

        state.last_used = Instant::now();
        if !self.browser_idle.is_zero() && !state.idle_timer_running {
            Self::release_idle_browser(&self.conn_state, self.browser_idle);
            state.idle_timer_running = true;
        }
        // The handshake selected db_name already.
        state.applied_database = target_db;
        Ok(state.conn.insert(conn))
    }

    async fn ensure_ready_conn<'a>(&self, state: &'a mut MysqlConnState) -> Result<&'a mut Conn> {
        state.last_used = Instant::now();
        if state.conn.is_none() {
            return self.open_fresh_conn(state).await;
        }
        let desired_db = self.active_db.read().clone();
        if let Some(db) = desired_db
            && state.applied_database.as_deref() != Some(db.as_str())
            && let Some(conn) = state.conn.as_mut()
        {
            let use_sql = format!("USE {}", quote_mysql_ident(&db));
            match tokio::time::timeout(self.conn_timeout, conn.query_drop(&use_sql)).await {
                Ok(Ok(())) => {
                    state.applied_database = Some(db);
                }
                Ok(Err(err)) if is_mysql_reconnectable_error(&err) => {
                    return self.open_fresh_conn(state).await;
                }
                Ok(Err(err)) => return Err(err.into()),
                Err(_) => return self.open_fresh_conn(state).await,
            }
        }
        Ok(state.conn.as_mut().expect("connection checked above"))
    }
}

#[async_trait]
impl DatabaseSession for MysqlSession {
    async fn activity(&self) -> database_domain::SessionActivity {
        use database_domain::SessionActivity::*;
        let Ok(state) = self.conn_state.try_lock() else {
            return Busy;
        };
        if state.closed || (state.pinned && state.conn.is_none()) {
            Unavailable
        } else if state.conn.is_none() {
            Released
        } else if state.pinned {
            Pinned
        } else if self.browser_idle.is_zero() {
            Ready
        } else {
            Browsing
        }
    }

    fn engine(&self) -> &EngineKind {
        &self.engine
    }

    fn active_database(&self) -> Option<String> {
        self.active_db.read().clone()
    }

    async fn set_active_database(&self, database: &str) -> Result<()> {
        let trimmed = database.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        *self.active_db.write() = Some(trimmed.to_string());
        let mut guard = self.conn_state.lock().await;
        self.ensure_ready_conn(&mut guard).await?;
        Ok(())
    }

    async fn ping(&self) -> Result<()> {
        let mut guard = self.conn_state.lock().await;
        let res = {
            let conn = self.ensure_ready_conn(&mut guard).await?;
            tokio::time::timeout(self.conn_timeout, conn.query_drop("SELECT 1")).await
        };
        match res {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) if !is_mysql_reconnectable_error(&err) => Err(err.into()),
            _ => {
                let conn = self.open_fresh_conn(&mut guard).await?;
                tokio::time::timeout(self.conn_timeout, conn.query_drop("SELECT 1"))
                    .await
                    .context("MySQL ping timed out")??;
                Ok(())
            }
        }
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        let active_db = self.active_db.read().clone().unwrap_or_default();
        let db_filter = if active_db.is_empty() {
            "TABLE_SCHEMA NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys')"
                .to_string()
        } else {
            format!("TABLE_SCHEMA = '{}'", active_db.replace('\'', "''"))
        };

        // Reuse our ONE single persistent connection sequentially so constrained MySQL servers
        // (RDS / shared hosts with strict max_user_connections) are never overloaded.
        let mut guard = self.conn_state.lock().await;
        self.ensure_ready_conn(&mut guard).await?;
        let version_check = {
            let conn = guard.conn.as_mut().expect("connection open");
            tokio::time::timeout(
                Duration::from_secs(6),
                conn.query_first::<Option<String>, _>("SELECT VERSION()"),
            )
            .await
        };
        let version: String = match version_check {
            Ok(Ok(v)) => v.flatten().unwrap_or_else(|| "8.0".to_string()),
            Ok(Err(err)) if is_mysql_reconnectable_error(&err) => {
                let conn = self.open_fresh_conn(&mut guard).await?;
                conn.query_first::<Option<String>, _>("SELECT VERSION()")
                    .await
                    .ok()
                    .flatten()
                    .flatten()
                    .unwrap_or_else(|| "8.0".to_string())
            }
            _ => "8.0".to_string(),
        };
        let conn = guard.conn.as_mut().expect("connection open");

        let tables_sql = format!(
            "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE, TABLE_ROWS
             FROM information_schema.TABLES
             WHERE {db_filter}
             ORDER BY TABLE_SCHEMA, TABLE_NAME
             LIMIT 2500"
        );
        let cols_sql = format!(
            "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, COLUMN_DEFAULT, COLUMN_KEY
             FROM information_schema.COLUMNS
             WHERE {db_filter}
             ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION
             LIMIT 15000"
        );

        let table_rows: Vec<(String, String, String, Option<u64>)> =
            tokio::time::timeout(Duration::from_secs(12), conn.query(tables_sql))
                .await
                .context("MySQL table list query timed out")??;
        let col_rows: Vec<(
            String,
            String,
            String,
            String,
            String,
            Option<String>,
            String,
        )> = tokio::time::timeout(Duration::from_secs(12), conn.query(cols_sql))
            .await
            .context("MySQL column list query timed out")??;

        let mut cols_map: BTreeMap<(String, String), Vec<ColumnInfo>> = BTreeMap::new();
        for (db, tbl, cname, ctype, nullable, dflt, key) in col_rows {
            let is_pk = key == "PRI";
            cols_map.entry((db, tbl)).or_default().push(ColumnInfo {
                name: cname,
                data_type: ctype,
                nullable: nullable == "YES",
                default_value: dflt,
                is_primary_key: is_pk,
                is_unique: is_pk || key == "UNI",
                auto_increment: false,
                comment: None,
            });
        }

        let mut dbs: BTreeMap<String, SchemaInfo> = BTreeMap::new();
        for (db_name, tname, ttype, row_est) in table_rows {
            let cols = cols_map
                .remove(&(db_name.clone(), tname.clone()))
                .unwrap_or_default();
            let entry = dbs.entry(db_name.clone()).or_insert_with(|| SchemaInfo {
                name: db_name.clone(),
                ..Default::default()
            });
            let is_view = ttype.to_ascii_uppercase().contains("VIEW");
            let info = TableInfo {
                schema: Some(db_name),
                name: tname,
                kind: if is_view {
                    TableKind::View
                } else {
                    TableKind::Table
                },
                row_count_estimate: row_est,
                columns: cols,
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
                triggers: Vec::new(),
                ddl: None,
            };
            if is_view {
                entry.views.push(info);
            } else {
                entry.tables.push(info);
            }
        }

        let routine_scope = if active_db.is_empty() {
            "ROUTINE_SCHEMA NOT IN ('sys', 'mysql', 'information_schema', 'performance_schema')"
                .to_string()
        } else {
            format!("ROUTINE_SCHEMA = '{}'", active_db.replace('\'', "''"))
        };
        let trigger_scope = if active_db.is_empty() {
            "TRIGGER_SCHEMA NOT IN ('sys', 'mysql', 'information_schema', 'performance_schema')"
                .to_string()
        } else {
            format!("TRIGGER_SCHEMA = '{}'", active_db.replace('\'', "''"))
        };
        let event_scope = if active_db.is_empty() {
            "EVENT_SCHEMA NOT IN ('sys', 'mysql', 'information_schema', 'performance_schema')"
                .to_string()
        } else {
            format!("EVENT_SCHEMA = '{}'", active_db.replace('\'', "''"))
        };

        let idx_sql = format!(
            "SELECT TABLE_SCHEMA, TABLE_NAME, INDEX_NAME, NON_UNIQUE,
                    GROUP_CONCAT(COLUMN_NAME ORDER BY SEQ_IN_INDEX SEPARATOR ','),
                    INDEX_TYPE
             FROM information_schema.STATISTICS
             WHERE {db_filter}
             GROUP BY TABLE_SCHEMA, TABLE_NAME, INDEX_NAME, NON_UNIQUE, INDEX_TYPE
             LIMIT 500"
        );
        let fk_sql = format!(
            "SELECT TABLE_SCHEMA, TABLE_NAME, CONSTRAINT_NAME, COLUMN_NAME,
                    REFERENCED_TABLE_SCHEMA, REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME
             FROM information_schema.KEY_COLUMN_USAGE
             WHERE {db_filter} AND REFERENCED_TABLE_NAME IS NOT NULL
             LIMIT 400"
        );

        let idx_rows: Vec<(String, String, String, i64, Option<String>, Option<String>)> =
            tokio::time::timeout(Duration::from_secs(6), conn.query(idx_sql))
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default();
        let fk_rows: Vec<(
            String,
            String,
            String,
            String,
            Option<String>,
            String,
            String,
        )> = tokio::time::timeout(Duration::from_secs(6), conn.query(fk_sql))
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default();
        let routine_rows: Vec<(String, String, String, Option<String>)> = tokio::time::timeout(
            Duration::from_secs(5),
            conn.query(format!(
                "SELECT ROUTINE_SCHEMA, ROUTINE_NAME, ROUTINE_TYPE, ROUTINE_DEFINITION
                 FROM information_schema.ROUTINES
                 WHERE {routine_scope}
                 LIMIT 300"
            )),
        )
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_default();
        let trg_rows: Vec<(String, String, String, String, String, Option<String>)> =
            tokio::time::timeout(
                Duration::from_secs(5),
                conn.query(format!(
                    "SELECT TRIGGER_SCHEMA, EVENT_OBJECT_TABLE, TRIGGER_NAME, ACTION_TIMING, EVENT_MANIPULATION, ACTION_STATEMENT
                     FROM information_schema.TRIGGERS
                     WHERE {trigger_scope}
                     LIMIT 250"
                )),
            )
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default();
        let event_rows: Vec<(String, String, Option<String>, Option<String>)> =
            tokio::time::timeout(
                Duration::from_secs(4),
                conn.query(format!(
                    "SELECT EVENT_SCHEMA, EVENT_NAME, STATUS, CAST(INTERVAL_VALUE AS CHAR)
                     FROM information_schema.EVENTS
                     WHERE {event_scope}
                     LIMIT 100"
                )),
            )
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default();
        let user_rows: Vec<(String, String)> = tokio::time::timeout(
            Duration::from_secs(4),
            conn.query("SELECT DISTINCT User, Host FROM mysql.user ORDER BY User, Host LIMIT 150"),
        )
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_default();

        for (rschema, rname, rtype, rdef) in routine_rows {
            let entry = dbs.entry(rschema.clone()).or_insert_with(|| SchemaInfo {
                name: rschema.clone(),
                ..Default::default()
            });
            entry.routines.push(RoutineInfo {
                schema: Some(rschema),
                name: rname,
                kind: if rtype.eq_ignore_ascii_case("PROCEDURE") {
                    RoutineKind::Procedure
                } else {
                    RoutineKind::Function
                },
                language: Some("SQL".to_string()),
                return_type: None,
                params: Vec::new(),
                definition: rdef,
            });
        }

        for (s, t, iname, non_uniq, cols, itype) in idx_rows {
            if let Some(sc) = dbs.get_mut(&s)
                && let Some(tbl) = sc.tables.iter_mut().find(|tbl| tbl.name == t)
            {
                tbl.indexes.push(IndexInfo {
                    name: iname,
                    columns: cols
                        .unwrap_or_default()
                        .split(',')
                        .filter(|c| !c.is_empty())
                        .map(|c| c.to_string())
                        .collect(),
                    unique: non_uniq == 0,
                    index_type: itype,
                });
            }
        }

        for (s, t, trname, timing, event, def) in trg_rows {
            if let Some(sc) = dbs.get_mut(&s)
                && let Some(tbl) = sc.tables.iter_mut().find(|tbl| tbl.name == t)
            {
                tbl.triggers.push(TriggerInfo {
                    name: trname,
                    timing,
                    event,
                    definition: def,
                });
            }
        }

        for (s, t, cname, col, rs, rt, rc) in fk_rows {
            if let Some(sc) = dbs.get_mut(&s)
                && let Some(tbl) = sc.tables.iter_mut().find(|tbl| tbl.name == t)
            {
                tbl.foreign_keys.push(ForeignKeyInfo {
                    name: cname,
                    column: col,
                    ref_schema: rs,
                    ref_table: rt,
                    ref_column: rc,
                    on_update: None,
                    on_delete: None,
                });
            }
        }

        let mut events_by_db: BTreeMap<String, Vec<DbEventInfo>> = BTreeMap::new();
        for (eschema, ename, status, interval) in event_rows {
            dbs.entry(eschema.clone()).or_insert_with(|| SchemaInfo {
                name: eschema.clone(),
                ..Default::default()
            });
            events_by_db.entry(eschema).or_default().push(DbEventInfo {
                name: ename,
                status,
                interval,
            });
        }

        let roles = user_rows
            .into_iter()
            .filter(|(u, _)| !u.is_empty())
            .map(|(u, host)| RoleInfo {
                name: format!("'{u}'@'{host}'"),
                can_login: true,
                is_superuser: u == "root",
            })
            .collect();

        let is_maria = version.to_ascii_lowercase().contains("mariadb");
        Ok(CatalogSnapshot {
            server_version: version,
            server_product: if is_maria { "MariaDB" } else { "MySQL" }.to_string(),
            databases: dbs
                .into_iter()
                .map(|(name, schema)| {
                    let events = events_by_db.remove(&name).unwrap_or_default();
                    DatabaseInfo {
                        name,
                        schemas: vec![schema],
                        events,
                        ..Default::default()
                    }
                })
                .collect(),
            roles,
        })
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        let started = Instant::now();
        let statements = split_sql_statements(query);
        if statements.is_empty() {
            return Ok(QueryResult::empty());
        }

        if self.read_only {
            for stmt in &statements {
                let head = stmt
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_uppercase();
                if !matches!(
                    head.as_str(),
                    "SELECT" | "WITH" | "SHOW" | "EXPLAIN" | "DESCRIBE" | "DESC" | "USE"
                ) {
                    anyhow::bail!("Connection is in Read-Only mode.");
                }
            }
        }

        let mut guard = self.conn_state.lock().await;
        self.ensure_ready_conn(&mut guard).await?;
        guard.pinned = true;
        let mut last_result: Option<QueryResult> = None;

        for stmt in &statements {
            if let Some(target_db) = extract_use_database_target(stmt) {
                let conn = self.ensure_ready_conn(&mut guard).await?;
                let use_sql = format!("USE {}", quote_mysql_ident(&target_db));
                match tokio::time::timeout(self.query_timeout, conn.query_drop(&use_sql)).await {
                    Ok(Ok(())) => {
                        guard.applied_database = Some(target_db.clone());
                        *self.active_db.write() = Some(target_db.clone());
                    }
                    Ok(Err(err)) if is_mysql_reconnectable_error(&err) => {
                        let conn = self.open_fresh_conn(&mut guard).await?;
                        tokio::time::timeout(self.query_timeout, conn.query_drop(&use_sql))
                            .await
                            .context("MySQL USE database timed out")??;
                        guard.applied_database = Some(target_db.clone());
                        *self.active_db.write() = Some(target_db.clone());
                    }
                    Ok(Err(err)) => return Err(err.into()),
                    Err(_) => anyhow::bail!("MySQL USE database timed out"),
                }
                last_result = Some(QueryResult::command_ok(
                    0,
                    started.elapsed().as_secs_f64() * 1000.0,
                    format!("Switched active database to `{target_db}`"),
                ));
                continue;
            }

            let sql = database_domain::table_preview_sql(&self.engine, stmt, max_rows);
            let res = self
                .execute_single_with_retry(&mut guard, &sql, max_rows)
                .await?;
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
        if let Some(db) = schema
            && !db.trim().is_empty()
            && self.active_db.read().is_none()
        {
            *self.active_db.write() = Some(db.trim().to_string());
        }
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
            let mut guard = self.conn_state.lock().await;
            self.execute_single_with_retry(&mut guard, &sql, limit.max(1))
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
            format!("EXPLAIN {clean}")
        };
        let res = self.execute(&sql, 200).await?;
        Ok(res.to_markdown())
    }

    async fn get_object_ddl(
        &self,
        kind: ObjectKind,
        schema: Option<&str>,
        name: &str,
    ) -> Result<String> {
        let target = self.engine.quote_table_ref(schema, name);
        let q = match kind {
            ObjectKind::Routine => format!("SHOW CREATE PROCEDURE {target}"),
            _ => format!("SHOW CREATE TABLE {target}"),
        };
        // A generated SHOW CREATE needs no persistent session state.
        let mut guard = self.conn_state.lock().await;
        let res = self.execute_single_with_retry(&mut guard, &q, 1).await?;
        Ok(res
            .grid
            .get(0, 1)
            .or_else(|| res.grid.get(0, 2))
            .map(Value::display_full)
            .unwrap_or_else(|| format!("-- DDL unavailable for {name}")))
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        if self.read_only {
            anyhow::bail!("Connection is in Read-Only mode.");
        }
        let mut guard = self.conn_state.lock().await;
        self.ensure_ready_conn(&mut guard).await?;
        guard.pinned = true;
        let conn = guard.conn.as_mut().expect("connection ready");
        let mut tx = conn.start_transaction(Default::default()).await?;
        for stmt in statements {
            tx.query_drop(stmt).await?;
        }
        tx.commit().await?;
        Ok(statements.len() as u64)
    }

    async fn close(&self) -> Result<()> {
        let mut guard = self.conn_state.lock().await;
        guard.closed = true;
        guard.applied_database = None;
        if let Some(conn) = guard.conn.take() {
            conn.disconnect().await?;
        }
        Ok(())
    }
}

impl MysqlSession {
    async fn execute_single_with_retry(
        &self,
        guard: &mut MysqlConnState,
        stmt: &str,
        max_rows: usize,
    ) -> Result<QueryResult> {
        for attempt in 0..2 {
            let started = Instant::now();
            if attempt == 0 {
                self.ensure_ready_conn(guard).await?;
            } else {
                self.open_fresh_conn(guard).await?;
            }
            match self
                .run_single_stmt_on_state(guard, stmt, max_rows, started)
                .await
            {
                Ok(res) => return Ok(res),
                Err(err)
                    if attempt == 0
                        && !guard.pinned
                        && (is_anyhow_mysql_reconnectable(&err)
                            || (self.active_db.read().is_some()
                                && err.to_string().contains("1046"))) =>
                {
                    continue;
                }
                Err(err) if is_anyhow_mysql_reconnectable(&err) => {
                    // A write may have reached the server. Never replay arbitrary SQL.
                    guard.conn.take();
                    guard.applied_database = None;
                    return Err(err.context("MySQL connection lost. Check the result before retrying. Session state was lost."));
                }
                Err(err) => return Err(err),
            }
        }
        anyhow::bail!("MySQL query failed after reconnect retry")
    }

    async fn run_single_stmt_on_state(
        &self,
        guard: &mut MysqlConnState,
        stmt: &str,
        max_rows: usize,
        started: Instant,
    ) -> Result<QueryResult> {
        let conn = guard.conn.as_mut().expect("connection ready");
        let mut res = tokio::time::timeout(self.query_timeout, conn.query_iter(stmt))
            .await
            .context("MySQL query execution timed out")??;

        let cols_ref = res.columns_ref();
        if cols_ref.is_empty() {
            let affected = res.affected_rows();
            return Ok(QueryResult::command_ok(
                affected,
                started.elapsed().as_secs_f64() * 1000.0,
                "MySQL statement executed",
            ));
        }

        let col_types: Vec<ColumnType> = cols_ref.iter().map(|c| c.column_type()).collect();
        let columns: Vec<ColumnMeta> = cols_ref
            .iter()
            .map(|c| {
                ColumnMeta::simple(
                    c.name_str().to_string(),
                    format_mysql_column_type(c.column_type()),
                )
            })
            .collect();

        let mut budget = database_domain::PreviewBudget::default();
        let mut grid = GridData::with_capacity(columns.len(), max_rows.min(1024));
        let mut has_more = false;
        let col_len = columns.len();
        tokio::time::timeout(
            self.query_timeout,
            res.for_each(|row| {
                if budget.full() {
                    return;
                }
                if grid.row_count >= max_rows {
                    has_more = true;
                    return;
                }
                let mut vals = Vec::with_capacity(col_len);
                for (i, &col_ty) in col_types.iter().enumerate() {
                    vals.push(decode_mysql_value(row.as_ref(i), col_ty));
                }
                budget.push(&mut grid, vals);
            }),
        )
        .await
        .context("MySQL result stream timed out")??;

        Ok(QueryResult {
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
        })
    }
}

fn is_anyhow_mysql_reconnectable(err: &anyhow::Error) -> bool {
    if let Some(me) = err.downcast_ref::<mysql_async::Error>()
        && is_mysql_reconnectable_error(me)
    {
        return true;
    }
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("connection closed")
        || msg.contains("server is closed")
        || msg.contains("connection to the server is closed")
        || msg.contains("broken pipe")
        || msg.contains("unexpected eof")
        || msg.contains("connection reset")
        || msg.contains("server has gone away")
        || msg.contains("lost connection")
        || msg.contains("can't assign requested address")
        || msg.contains("os error 49")
        || msg.contains("os error 54")
        || msg.contains("os error 32")
        || msg.contains("error 2006")
        || msg.contains("error 2013")
}

fn format_mysql_column_type(col_ty: ColumnType) -> &'static str {
    match col_ty {
        ColumnType::MYSQL_TYPE_DECIMAL | ColumnType::MYSQL_TYPE_NEWDECIMAL => "DECIMAL",
        ColumnType::MYSQL_TYPE_TINY => "TINYINT",
        ColumnType::MYSQL_TYPE_SHORT | ColumnType::MYSQL_TYPE_YEAR => "SMALLINT",
        ColumnType::MYSQL_TYPE_LONG | ColumnType::MYSQL_TYPE_INT24 => "INT",
        ColumnType::MYSQL_TYPE_LONGLONG => "BIGINT",
        ColumnType::MYSQL_TYPE_FLOAT => "FLOAT",
        ColumnType::MYSQL_TYPE_DOUBLE => "DOUBLE",
        ColumnType::MYSQL_TYPE_TIMESTAMP | ColumnType::MYSQL_TYPE_TIMESTAMP2 => "TIMESTAMP",
        ColumnType::MYSQL_TYPE_DATE | ColumnType::MYSQL_TYPE_NEWDATE => "DATE",
        ColumnType::MYSQL_TYPE_TIME | ColumnType::MYSQL_TYPE_TIME2 => "TIME",
        ColumnType::MYSQL_TYPE_DATETIME | ColumnType::MYSQL_TYPE_DATETIME2 => "DATETIME",
        ColumnType::MYSQL_TYPE_VARCHAR | ColumnType::MYSQL_TYPE_VAR_STRING => "VARCHAR",
        ColumnType::MYSQL_TYPE_STRING => "CHAR",
        ColumnType::MYSQL_TYPE_BIT => "BIT",
        ColumnType::MYSQL_TYPE_JSON => "JSON",
        ColumnType::MYSQL_TYPE_ENUM => "ENUM",
        ColumnType::MYSQL_TYPE_SET => "SET",
        ColumnType::MYSQL_TYPE_TINY_BLOB
        | ColumnType::MYSQL_TYPE_MEDIUM_BLOB
        | ColumnType::MYSQL_TYPE_LONG_BLOB
        | ColumnType::MYSQL_TYPE_BLOB => "BLOB",
        ColumnType::MYSQL_TYPE_GEOMETRY => "GEOMETRY",
        ColumnType::MYSQL_TYPE_NULL => "NULL",
        _ => "TEXT",
    }
}

fn decode_mysql_value(val: Option<&MyValue>, col_ty: ColumnType) -> Value {
    match val {
        None | Some(MyValue::NULL) => Value::Null,
        Some(MyValue::Int(i)) => Value::I64(*i),
        Some(MyValue::UInt(u)) => i64::try_from(*u)
            .map(Value::I64)
            .unwrap_or_else(|_| Value::Decimal(u.to_compact_string())),
        Some(MyValue::Float(f)) => Value::F64(*f as f64),
        Some(MyValue::Double(d)) => Value::F64(*d),
        Some(MyValue::Bytes(b)) => {
            if matches!(col_ty, ColumnType::MYSQL_TYPE_GEOMETRY)
                && let Some(wkt) = crate::spatial_and_type_codecs::decode_mysql_geometry_to_wkt(b)
                    .or_else(|| crate::spatial_and_type_codecs::decode_wkb_to_wkt(b))
            {
                return Value::Text(wkt.to_compact_string());
            }
            if matches!(col_ty, ColumnType::MYSQL_TYPE_BIT) {
                let mut acc: u64 = 0;
                for &byte in b.iter().take(8) {
                    acc = (acc << 8) | (byte as u64);
                }
                if b.len() <= 8 {
                    return Value::Text(format!("b'{acc:b}'").to_compact_string());
                }
            }
            if let Ok(s) = std::str::from_utf8(b) {
                let trimmed = s.trim();
                if matches!(col_ty, ColumnType::MYSQL_TYPE_JSON)
                    || (((trimmed.starts_with('{') && trimmed.ends_with('}'))
                        || (trimmed.starts_with('[') && trimmed.ends_with(']')))
                        && serde_json::from_str::<serde_json::Value>(trimmed).is_ok())
                {
                    return Value::Json(Arc::from(s));
                }
                if matches!(
                    col_ty,
                    ColumnType::MYSQL_TYPE_DECIMAL | ColumnType::MYSQL_TYPE_NEWDECIMAL
                ) {
                    return Value::Decimal(s.to_compact_string());
                }
                Value::Text(s.to_compact_string())
            } else {
                Value::Bytes(Arc::from(b.as_slice()))
            }
        }
        Some(MyValue::Date(y, m, d, h, min, s, us)) => {
            if matches!(
                col_ty,
                ColumnType::MYSQL_TYPE_DATE | ColumnType::MYSQL_TYPE_NEWDATE
            ) && *h == 0
                && *min == 0
                && *s == 0
                && *us == 0
            {
                Value::DateTime(format!("{y:04}-{m:02}-{d:02}").to_compact_string())
            } else if *us == 0 {
                Value::DateTime(
                    format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02}").to_compact_string(),
                )
            } else {
                Value::DateTime(
                    format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02}.{us:06}")
                        .to_compact_string(),
                )
            }
        }
        Some(MyValue::Time(neg, d, h, m, s, us)) => {
            let sign = if *neg { "-" } else { "" };
            let total_h = *d * 24 + (*h as u32);
            if *us == 0 {
                Value::DateTime(format!("{sign}{total_h:02}:{m:02}:{s:02}").to_compact_string())
            } else {
                Value::DateTime(
                    format!("{sign}{total_h:02}:{m:02}:{s:02}.{us:06}").to_compact_string(),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires disposable loopback MySQL with kosh.sample"]
    async fn mysql_idle_browser_releases_socket_and_preserves_user_sql() -> Result<()> {
        let mut profile = ConnectionProfile::new("local", EngineKind::MySql);
        profile.host = "127.0.0.1".into();
        profile.port = Some(33789);
        profile.username = "root".into();
        profile.database = "kosh".into();
        profile
            .options
            .insert("browser_idle_secs".into(), "1".into());
        let session = MysqlSession::connect(&profile).await?;
        assert!(!session.opts.prefer_socket());
        session.fetch_table_page(None, "sample", 0, 1).await?;
        let idle = Duration::from_secs(1);
        tokio::time::sleep(idle * 2).await;
        assert!(session.conn_state.lock().await.conn.is_none());
        assert!(!session.conn_state.lock().await.idle_timer_running);
        session.fetch_table_page(None, "sample", 0, 1).await?;
        assert!(session.conn_state.lock().await.idle_timer_running);
        tokio::time::sleep(idle * 2).await;
        assert!(session.conn_state.lock().await.conn.is_none());
        session.execute("SET @kosh_test = 42", 1).await?;
        tokio::time::sleep(idle * 2).await;
        let result = session.execute("SELECT @kosh_test", 1).await?;
        assert_eq!(result.grid.get(0, 0).unwrap().display_full(), "42");
        let old = session.conn_state.lock().await.conn.take().unwrap();
        old.disconnect().await?;
        assert!(session.execute("SELECT @kosh_test", 1).await.is_err());
        assert!(session.ping().await.is_err());
        session.close().await
    }

    #[test]
    fn extracts_use_database_targets() {
        assert_eq!(
            extract_use_database_target("USE galaxy;"),
            Some("galaxy".to_string())
        );
        assert_eq!(
            extract_use_database_target("  use `assist_prod` "),
            Some("assist_prod".to_string())
        );
        assert_eq!(extract_use_database_target("SELECT * FROM users"), None);
    }
}
