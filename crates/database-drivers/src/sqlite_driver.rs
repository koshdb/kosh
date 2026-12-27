use anyhow::{Context, Result};
use async_trait::async_trait;
use database_domain::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DatabaseInfo, EngineKind,
    ForeignKeyInfo, IndexInfo, QueryResult, SchemaInfo, SequenceInfo, TableInfo, TableKind,
    TableRef, TriggerInfo,
};
use parking_lot::Mutex;
use rusqlite::{
    Connection, OptionalExtension,
    fallible_iterator::FallibleIterator,
    hooks::{AuthAction, AuthContext, Authorization},
};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::sample_playground_datasets::SAMPLE_SQLITE_SEED_SQL;
use crate::session_manager::{DatabaseSession, ObjectKind};

mod preview;

pub struct SqliteSession {
    conn: Arc<Mutex<Connection>>,
    timeout: std::time::Duration,
    interrupt: rusqlite::InterruptHandle,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    engine: EngineKind,
    read_only: bool,
}

impl SqliteSession {
    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        Self::connect_with_engine(profile, EngineKind::Sqlite).await
    }

    pub async fn connect_with_engine(
        profile: &ConnectionProfile,
        engine: EngineKind,
    ) -> Result<Self> {
        Self::open(profile, engine, false).await
    }

    /// The verified local worker must protect process-wide settings across sessions.
    pub async fn connect_local(profile: &ConnectionProfile) -> Result<Self> {
        Self::open(profile, profile.engine.clone(), true).await
    }

    async fn open(profile: &ConnectionProfile, engine: EngineKind, shared: bool) -> Result<Self> {
        let path = profile
            .file_path
            .clone()
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| profile.database.clone());
        let seed_demo = profile
            .options
            .get("seed_sample")
            .is_some_and(|v| v == "true");
        let read_only = profile.read_only;

        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let timeout = crate::session_manager::query_timeout_for(profile);
        let conn = tokio::task::spawn_blocking(move || -> Result<Connection> {
            let mut conn = if path.is_empty() || path == ":memory:" {
                Connection::open_in_memory()?
            } else if read_only {
                Connection::open_with_flags(
                    &path,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?
            } else {
                Connection::open(&path)?
            };
            conn.busy_timeout(std::time::Duration::from_secs(5))?;
            if shared {
                // Per-handle, in KiB. Never change the database's persistent defaults.
                conn.pragma_update(None, "cache_size", -512)?;
            }
            if seed_demo && !read_only {
                conn.execute_batch(SAMPLE_SQLITE_SEED_SQL)
                    .context("Failed seeding SQLite sample playground")?;
            }
            if read_only {
                conn.pragma_update(None, "query_only", true)?;
            }
            conn.authorizer(Some(move |ctx: AuthContext<'_>| {
                authorize(ctx.action, read_only, shared)
            }))?;
            Ok(conn)
        })
        .await??;

        Ok(Self {
            timeout,
            interrupt: conn.get_interrupt_handle(),
            cancelled,
            conn: Arc::new(Mutex::new(conn)),
            engine,
            read_only,
        })
    }
}

#[async_trait]
impl DatabaseSession for SqliteSession {
    fn engine(&self) -> &EngineKind {
        &self.engine
    }

    async fn activity(&self) -> database_domain::SessionActivity {
        use database_domain::SessionActivity;
        if self.cancelled.load(std::sync::atomic::Ordering::Acquire) {
            SessionActivity::Unavailable
        } else if self.conn.try_lock().is_some() {
            SessionActivity::Ready
        } else {
            SessionActivity::Busy
        }
    }

    fn interrupt(&self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
        self.interrupt.interrupt();
    }

    async fn ping(&self) -> Result<()> {
        let deadline = Instant::now() + self.timeout;
        let conn = self.conn.clone();
        let cancelled = self.cancelled.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let guard = lock_for_query(&conn, &cancelled, deadline)?;
            guard.query_row("SELECT 1", [], |_| Ok(()))?;
            check_request(&cancelled, deadline)
        })
        .await?
        .map_err(|err| query_error(err, deadline))
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        let deadline = Instant::now() + self.timeout;
        let conn = self.conn.clone();
        let cancelled = self.cancelled.clone();
        tokio::task::spawn_blocking(move || -> Result<CatalogSnapshot> {
            let guard = lock_for_query(&conn, &cancelled, deadline)?;
            let version: String = guard.query_row("SELECT sqlite_version()", [], |r| r.get(0))?;

            let mut tables = Vec::new();
            let mut views = Vec::new();

            let mut obj_stmt = guard.prepare(
                "SELECT name, type, sql FROM sqlite_master
                 WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%'
                 ORDER BY name",
            )?;
            let objects: Vec<(String, String, Option<String>)> = obj_stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;

            // Reuse existing planner statistics if available. Never scan a table
            // or run ANALYZE just to populate the explorer.
            let mut estimates = std::collections::HashMap::new();
            if let Ok(mut stats) = guard.prepare(
                "SELECT tbl, MAX(CAST(stat AS INTEGER)) FROM main.sqlite_stat1 GROUP BY tbl",
            ) && let Ok(entries) = stats.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as u64))
            }) {
                estimates.extend(entries.flatten());
            }
            for (name, kind_str, ddl) in objects {
                check_request(&cancelled, deadline)?;
                let mut columns = Vec::new();
                let pragma_cols = format!("PRAGMA table_info(\"{}\")", name.replace('"', "\"\""));
                if let Ok(mut stmt) = guard.prepare(&pragma_cols) {
                    let rows = stmt.query_map([], |r| {
                        let col_name: String = r.get(1)?;
                        let data_type: String = r.get(2)?;
                        let notnull: i64 = r.get(3)?;
                        let dflt: Option<String> = r.get(4)?;
                        let pk: i64 = r.get(5)?;
                        Ok(ColumnInfo {
                            name: col_name,
                            data_type: if data_type.is_empty() {
                                "ANY".to_string()
                            } else {
                                data_type
                            },
                            nullable: notnull == 0 && pk == 0,
                            default_value: dflt,
                            is_primary_key: pk > 0,
                            is_unique: pk > 0,
                            auto_increment: pk > 0
                                && ddl.as_deref().is_some_and(|s| {
                                    s.to_ascii_uppercase().contains("AUTOINCREMENT")
                                }),
                            comment: None,
                        })
                    });
                    if let Ok(iter) = rows {
                        columns.extend(iter.filter_map(|r| r.ok()));
                    }
                }

                let mut indexes = Vec::new();
                let pragma_idx = format!("PRAGMA index_list(\"{}\")", name.replace('"', "\"\""));
                if let Ok(mut stmt) = guard.prepare(&pragma_idx) {
                    let idx_names: Vec<(String, i64)> = stmt
                        .query_map([], |r| Ok((r.get(1)?, r.get(2)?)))
                        .into_iter()
                        .flatten()
                        .filter_map(|r| r.ok())
                        .collect();
                    for (idx_name, unique_flag) in idx_names {
                        check_request(&cancelled, deadline)?;
                        let info_q =
                            format!("PRAGMA index_info(\"{}\")", idx_name.replace('"', "\"\""));
                        let idx_cols: Vec<String> = guard
                            .prepare(&info_q)
                            .ok()
                            .and_then(|mut s| {
                                s.query_map([], |r| r.get::<_, String>(2))
                                    .ok()
                                    .map(|it| it.filter_map(|r| r.ok()).collect())
                            })
                            .unwrap_or_default();
                        indexes.push(IndexInfo {
                            name: idx_name,
                            columns: idx_cols,
                            unique: unique_flag != 0,
                            index_type: Some("BTREE".to_string()),
                        });
                    }
                }

                let mut foreign_keys = Vec::new();
                let pragma_fk =
                    format!("PRAGMA foreign_key_list(\"{}\")", name.replace('"', "\"\""));
                if let Ok(mut stmt) = guard.prepare(&pragma_fk)
                    && let Ok(iter) = stmt.query_map([], |r| {
                        let id: i64 = r.get(0)?;
                        let ref_table: String = r.get(2)?;
                        let from_col: String = r.get(3)?;
                        let to_col: String = r.get(4)?;
                        let on_update: Option<String> = r.get(5).ok();
                        let on_delete: Option<String> = r.get(6).ok();
                        Ok(ForeignKeyInfo {
                            name: format!("fk_{name}_{id}"),
                            column: from_col,
                            ref_schema: Some("main".to_string()),
                            ref_table,
                            ref_column: to_col,
                            on_update,
                            on_delete,
                        })
                    })
                {
                    foreign_keys.extend(iter.filter_map(|r| r.ok()));
                }

                let mut triggers = Vec::new();
                if let Ok(mut trg_stmt) = guard.prepare(
                    "SELECT name, sql FROM sqlite_master WHERE type = 'trigger' AND tbl_name = ?1",
                ) && let Ok(iter) = trg_stmt.query_map([&name], |r| {
                    let tname: String = r.get(0)?;
                    let tsql: Option<String> = r.get(1)?;
                    Ok(TriggerInfo {
                        name: tname,
                        timing: "TRIGGER".to_string(),
                        event: "DML".to_string(),
                        definition: tsql,
                    })
                }) {
                    triggers.extend(iter.filter_map(|r| r.ok()));
                }

                let row_count_estimate = estimates.get(&name).copied();

                let info = TableInfo {
                    schema: Some("main".to_string()),
                    name,
                    kind: if kind_str == "view" {
                        TableKind::View
                    } else {
                        TableKind::Table
                    },
                    row_count_estimate,
                    columns,
                    indexes,
                    foreign_keys,
                    triggers,
                    ddl,
                };
                if kind_str == "view" {
                    views.push(info);
                } else {
                    tables.push(info);
                }
            }

            // SQLite resolves table identifiers case-insensitively (ASCII),
            // but foreign_key_list returns the spelling used by REFERENCES.
            let names: std::collections::HashMap<_, _> = tables
                .iter()
                .map(|table| (table.name.to_ascii_lowercase(), table.name.clone()))
                .collect();
            for table in tables.iter_mut().chain(&mut views) {
                for fk in &mut table.foreign_keys {
                    if let Some(name) = names.get(&fk.ref_table.to_ascii_lowercase()) {
                        fk.ref_table.clone_from(name);
                    }
                }
            }

            let mut sequences = Vec::new();
            if let Ok(mut seq_stmt) =
                guard.prepare("SELECT name, seq FROM sqlite_sequence ORDER BY name")
                && let Ok(seq_iter) = seq_stmt.query_map([], |r| {
                    Ok(SequenceInfo {
                        name: r.get::<_, String>(0)?,
                        data_type: Some("INTEGER".to_string()),
                        start_value: r.get::<_, i64>(1).ok(),
                        increment: Some(1),
                    })
                })
            {
                sequences.extend(seq_iter.filter_map(|r| r.ok()));
            }

            // Missing optional statistics and PRAGMAs are harmless. Never
            // publish a partial catalog after an interrupted metadata read.
            check_request(&cancelled, deadline)?;
            Ok(CatalogSnapshot {
                server_version: version,
                server_product: "SQLite".to_string(),
                databases: vec![DatabaseInfo {
                    name: "main".to_string(),
                    schemas: vec![SchemaInfo {
                        name: "main".to_string(),
                        tables,
                        views,
                        sequences,
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            })
        })
        .await?
        .map_err(|err| query_error(err, deadline))
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        let deadline = Instant::now() + self.timeout;
        let conn = self.conn.clone();
        let cancelled = self.cancelled.clone();
        let sql = query.to_string();

        tokio::task::spawn_blocking(move || -> Result<QueryResult> {
            let started = Instant::now();
            let guard = lock_for_query(&conn, &cancelled, deadline)?;
            let trimmed = sql.trim();

            let mut stmt = single_statement(&guard, trimmed)?;
            check_request(&cancelled, deadline)?;
            let col_count = stmt.column_count();
            if col_count == 0 {
                stmt.raw_query().next()?;
                check_request(&cancelled, deadline)?;
                let changes = guard.changes();
                return Ok(QueryResult::command_ok(
                    changes,
                    started.elapsed().as_secs_f64() * 1000.0,
                    "Statement executed",
                ));
            }

            let columns: Vec<ColumnMeta> = stmt
                .columns()
                .map(|c| ColumnMeta::simple(c.name(), c.decl_type().unwrap_or("TEXT")))
                .collect();

            let (grid, budget, has_more) = preview::read(stmt, max_rows)?;
            check_request(&cancelled, deadline)?;
            Ok(QueryResult {
                columns,
                grid,
                affected_rows: None,
                execution_time_ms: started.elapsed().as_secs_f64() * 1000.0,
                total_estimated_rows: None,
                page_offset: 0,
                has_more,
                source_table: None,
                warnings: budget.warnings(),
                messages: Vec::new(),
                explain_plan: None,
            })
        })
        .await?
        .map_err(|err| query_error(err, deadline))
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
        let deadline = Instant::now() + self.timeout;
        let conn = self.conn.clone();
        let cancelled = self.cancelled.clone();
        let schema_owned = schema.map(ToString::to_string);
        let table_owned = table.to_string();
        let where_owned = where_clause.map(ToString::to_string);
        let eff_limit = limit.max(1);

        tokio::task::spawn_blocking(move || -> Result<QueryResult> {
            let started = Instant::now();
            let guard = lock_for_query(&conn, &cancelled, deadline)?;
            let quoted = table_owned.replace('"', "\"\"");

            let pragma_sql = format!("PRAGMA table_info(\"{quoted}\")");
            let mut pk_cols = std::collections::HashSet::new();
            let mut col_types = std::collections::HashMap::new();
            if let Ok(mut ps) = guard.prepare(&pragma_sql)
                && let Ok(iter) = ps.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(5)?,
                    ))
                })
            {
                for (cname, ctype, pk) in iter.filter_map(|r| r.ok()) {
                    col_types.insert(cname.clone(), ctype);
                    if pk > 0 {
                        pk_cols.insert(cname);
                    }
                }
            }

            let mut fk_cols = std::collections::HashSet::new();
            let fk_sql = format!("PRAGMA foreign_key_list(\"{quoted}\")");
            if let Ok(mut fks) = guard.prepare(&fk_sql)
                && let Ok(iter) = fks.query_map([], |r| r.get::<_, String>(3))
            {
                fk_cols.extend(iter.filter_map(|r| r.ok()));
            }

            check_request(&cancelled, deadline)?;
            let query_sql = crate::session_manager::format_sql_table_page_query(
                &EngineKind::Sqlite,
                schema_owned.as_deref(),
                &table_owned,
                where_owned.as_deref(),
                offset,
                eff_limit,
            );
            let stmt = single_statement(&guard, &query_sql)?;
            let columns: Vec<ColumnMeta> = stmt
                .columns()
                .map(|c| {
                    let name = c.name().to_string();
                    let dtype = col_types
                        .get(&name)
                        .cloned()
                        .or_else(|| c.decl_type().map(ToString::to_string))
                        .unwrap_or_else(|| "ANY".to_string());
                    let is_pk = pk_cols.contains(&name);
                    let is_fk = fk_cols.contains(&name);
                    ColumnMeta {
                        name,
                        data_type: dtype,
                        nullable: !is_pk,
                        is_primary_key: is_pk,
                        is_foreign_key: is_fk,
                        auto_increment: false,
                        default_expr: None,
                    }
                })
                .collect();

            let (grid, budget, has_more) = preview::read(stmt, eff_limit)?;
            check_request(&cancelled, deadline)?;
            let total = (!has_more && !budget.full() && (offset == 0 || grid.row_count > 0))
                .then_some(offset.saturating_add(grid.row_count) as u64);

            Ok(QueryResult {
                columns,
                grid,
                affected_rows: None,
                execution_time_ms: started.elapsed().as_secs_f64() * 1000.0,
                total_estimated_rows: total,
                page_offset: offset,
                has_more,
                source_table: Some(TableRef::new(schema_owned, table_owned)),
                warnings: budget.warnings(),
                messages: Vec::new(),
                explain_plan: None,
            })
        })
        .await?
        .map_err(|err| query_error(err, deadline))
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
            format!("EXPLAIN QUERY PLAN {clean}")
        };
        let deadline = Instant::now() + self.timeout;
        let conn = self.conn.clone();
        let cancelled = self.cancelled.clone();
        tokio::task::spawn_blocking(move || -> Result<String> {
            let guard = lock_for_query(&conn, &cancelled, deadline)?;
            let mut stmt = single_statement(&guard, &sql)?;
            let mut lines = Vec::new();
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0).unwrap_or(0);
                let parent: i64 = row.get(1).unwrap_or(0);
                let detail: String = row.get(3).unwrap_or_default();
                lines.push(format!("[{id} <- {parent}] {detail}"));
            }
            check_request(&cancelled, deadline)?;
            Ok(if lines.is_empty() {
                "-- Empty execution plan.".to_string()
            } else {
                lines.join("\n")
            })
        })
        .await?
        .map_err(|err| query_error(err, deadline))
    }

    async fn get_object_ddl(
        &self,
        _kind: ObjectKind,
        _schema: Option<&str>,
        name: &str,
    ) -> Result<String> {
        let deadline = Instant::now() + self.timeout;
        let conn = self.conn.clone();
        let cancelled = self.cancelled.clone();
        let name = name.to_string();
        tokio::task::spawn_blocking(move || -> Result<String> {
            let guard = lock_for_query(&conn, &cancelled, deadline)?;
            let sql: Option<String> = guard
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE name = ?1 LIMIT 1",
                    [&name],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten();
            check_request(&cancelled, deadline)?;
            Ok(sql.unwrap_or_else(|| format!("-- No DDL stored for {name}")))
        })
        .await?
        .map_err(|err| query_error(err, deadline))
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        if self.read_only {
            anyhow::bail!("Connection is in Read-Only mode.");
        }
        let deadline = Instant::now() + self.timeout;
        let conn = self.conn.clone();
        let cancelled = self.cancelled.clone();
        let batch = statements.join("\n");
        tokio::task::spawn_blocking(move || -> Result<u64> {
            let mut guard = lock_for_query(&conn, &cancelled, deadline)?;
            let tx = guard.transaction()?;
            let count = execute_script(&tx, &batch, &cancelled, deadline)?;
            check_request(&cancelled, deadline)?;
            tx.commit()?;
            Ok(count)
        })
        .await?
        .map_err(|err| query_error(err, deadline))
    }

    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

// The deadline includes waiting behind other tabs and time in the blocking
// pool. Install the handler only after acquiring this connection so a later
// query never inherits the deadline of an earlier one.
fn lock_for_query<'a>(
    conn: &'a Mutex<Connection>,
    cancelled: &Arc<std::sync::atomic::AtomicBool>,
    deadline: Instant,
) -> Result<parking_lot::MutexGuard<'a, Connection>> {
    let mut guard = conn
        .try_lock_until(deadline)
        .context("SQLite query timed out while queued")?;
    check_request(cancelled, deadline)?;
    // SQLite's progress hook is idle during lock waits. Use the same absolute
    // deadline even if a lock is first needed late in the script or at COMMIT.
    let stop_wait = cancelled.clone();
    let mut wait_until = deadline;
    guard.busy_handler(Some(move |attempt: i32| {
        let now = Instant::now();
        if attempt == 0 {
            wait_until = deadline.min(now + Duration::from_secs(5));
        }
        if stop_wait.load(std::sync::atomic::Ordering::Relaxed) || now >= wait_until {
            return false;
        }
        let delay = Duration::from_millis(1 << attempt.clamp(0, 5));
        std::thread::sleep(delay.min(wait_until - now));
        Instant::now() < wait_until && !stop_wait.load(std::sync::atomic::Ordering::Relaxed)
    }))?;
    let stopped = cancelled.clone();
    guard.progress_handler(
        4096,
        Some(move || {
            stopped.load(std::sync::atomic::Ordering::Relaxed) || Instant::now() >= deadline
        }),
    )?;
    Ok(guard)
}

fn query_error(err: anyhow::Error, deadline: Instant) -> anyhow::Error {
    if Instant::now() >= deadline {
        err.context("SQLite query timed out. Verify any pending writes before retrying.")
    } else {
        err
    }
}

fn check_open(cancelled: &std::sync::atomic::AtomicBool) -> Result<()> {
    anyhow::ensure!(
        !cancelled.load(std::sync::atomic::Ordering::Acquire),
        "SQLite session disconnected"
    );
    Ok(())
}

// SQLite checks the compiled operation even for CTEs, triggers and later
// statements in a batch. Some pragmas take effect during preparation.
fn authorize(action: AuthAction<'_>, read_only: bool, shared: bool) -> Authorization {
    use Authorization::{Allow, Deny};
    match action {
        AuthAction::Pragma {
            pragma_name,
            pragma_value,
        } => {
            let name = pragma_name.to_ascii_lowercase();
            // This pragma replaces the connection's deadline-aware lock handler.
            if name == "busy_timeout" && pragma_value.is_some() {
                return Deny;
            }
            if shared
                && pragma_value.is_some()
                && matches!(
                    name.as_str(),
                    "hard_heap_limit"
                        | "soft_heap_limit"
                        | "temp_store_directory"
                        | "data_store_directory"
                )
            {
                return Deny;
            }
            if !read_only
                || matches!(
                    name.as_str(),
                    "table_info"
                        | "table_xinfo"
                        | "index_list"
                        | "index_info"
                        | "index_xinfo"
                        | "foreign_key_list"
                        | "foreign_key_check"
                        | "table_list"
                        | "integrity_check"
                        | "quick_check"
                )
                || (pragma_value.is_none()
                    && matches!(
                        name.as_str(),
                        "database_list"
                            | "user_version"
                            | "schema_version"
                            | "journal_mode"
                            | "query_only"
                            | "foreign_keys"
                            | "encoding"
                            | "compile_options"
                            | "page_count"
                            | "page_size"
                            | "collation_list"
                            | "function_list"
                            | "module_list"
                            | "pragma_list"
                    ))
            {
                Allow
            } else {
                Deny
            }
        }
        // URI attachments can opt in to a named cross-connection page cache.
        AuthAction::Attach { .. } if shared => Deny,
        AuthAction::Read { .. }
        | AuthAction::Select
        | AuthAction::Function { .. }
        | AuthAction::Recursive => Allow,
        _ if read_only => Deny,
        _ => Allow,
    }
}

fn check_request(cancelled: &std::sync::atomic::AtomicBool, deadline: Instant) -> Result<()> {
    check_open(cancelled)?;
    anyhow::ensure!(Instant::now() < deadline, "SQLite query timed out");
    Ok(())
}

// Connection::prepare recursively prepares the whole tail to check for
// multiple statements. Only two are needed to reject a script here.
fn single_statement<'conn>(
    conn: &'conn Connection,
    sql: &str,
) -> rusqlite::Result<rusqlite::Statement<'conn>> {
    let mut batch = rusqlite::Batch::new(conn, sql);
    let stmt = batch.next()?.ok_or(rusqlite::Error::Empty)?;
    if batch.next()?.is_some() {
        return Err(rusqlite::Error::MultipleStatement);
    }
    Ok(stmt)
}

fn execute_script(
    conn: &Connection,
    sql: &str,
    cancelled: &std::sync::atomic::AtomicBool,
    deadline: Instant,
) -> Result<u64> {
    // Let SQLite find statement boundaries, including trigger bodies and
    // quoted semicolons. Short statements may never run the progress hook.
    let mut batch = rusqlite::Batch::new(conn, sql);
    let mut count = 0;
    loop {
        check_request(cancelled, deadline)?;
        let Some(mut stmt) = batch.next()? else {
            return Ok(count);
        };
        check_request(cancelled, deadline)?;
        // Match execute_batch's single step even for a row-returning PRAGMA.
        stmt.raw_query().next()?;
        count += 1;
    }
}

#[cfg(test)]
mod activity_tests {
    use super::*;
    use database_domain::SessionActivity;

    #[tokio::test]
    async fn short_statements_stop_and_grid_batch_rolls_back() -> Result<()> {
        let mut profile = ConnectionProfile::new("batch", EngineKind::Sqlite);
        profile.database = ":memory:".into();
        let mut session = SqliteSession::connect_local(&profile).await?;
        session.execute("CREATE TABLE edits (v TEXT)", 1).await?;
        let script = "INSERT INTO edits VALUES ('x;y');".repeat(100_000);
        session.timeout = Duration::from_millis(15);
        let err = session
            .execute_batch_statements(std::slice::from_ref(&script))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("timed out"));
        let count = || {
            session
                .conn
                .lock()
                .query_row("SELECT COUNT(*) FROM edits", [], |r| r.get::<_, i64>(0))
        };
        session.timeout = Duration::from_secs(5);
        session.ping().await?;
        assert_eq!(count()?, 0);
        let err = session.execute(&script, 1).await.unwrap_err();
        assert!(matches!(
            err.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::MultipleStatement)
        ));
        assert_eq!(count()?, 0);
        assert_eq!(
            session
                .execute_batch_statements(&["INSERT INTO edits VALUES ('a;b'); -- ;".into()])
                .await?,
            1
        );
        Ok(())
    }

    #[tokio::test]
    async fn locked_metadata_times_out_instead_of_reporting_absent_ddl() -> Result<()> {
        let mut profile = ConnectionProfile::new("locked", EngineKind::Sqlite);
        let file = std::env::temp_dir().join(format!("kosh-lock-{}.sqlite", profile.id));
        profile.database = file.to_string_lossy().into_owned();
        let mut session = SqliteSession::connect_local(&profile).await?;
        let blocker = Connection::open(&file)?;
        blocker.execute_batch("CREATE TABLE edits (v TEXT); BEGIN EXCLUSIVE")?;
        session.timeout = Duration::from_millis(30);
        let err = session
            .get_object_ddl(ObjectKind::Table, None, "edits")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err}");
        assert!(session.introspect_catalog().await.is_err());
        blocker.execute_batch("ROLLBACK")?;
        session.timeout = Duration::from_secs(5);
        assert!(
            session
                .get_object_ddl(ObjectKind::Table, None, "edits")
                .await?
                .contains("CREATE TABLE")
        );
        assert!(
            session
                .get_object_ddl(ObjectKind::Table, None, "missing")
                .await?
                .contains("No DDL")
        );
        assert!(
            session
                .execute("PRAGMA busy_timeout = 10000", 1)
                .await
                .is_err()
        );
        drop(blocker);
        drop(session);
        std::fs::remove_file(file)?;
        Ok(())
    }

    #[tokio::test]
    async fn deadline_interrupts_a_recursive_query_and_rearms_for_the_next_request() -> Result<()> {
        let mut profile = ConnectionProfile::new("deadline", EngineKind::Sqlite);
        profile.database = ":memory:".into();
        let mut session = SqliteSession::connect_local(&profile).await?;
        session.timeout = std::time::Duration::from_millis(25);
        let sql = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x<100000000) SELECT sum(x) FROM c";
        let error = session.execute(sql, 1).await.unwrap_err().to_string();
        assert!(error.contains("timed out"), "{error}");
        session.timeout = std::time::Duration::from_secs(5);
        let query = session.execute("SELECT 1", 1).await?;
        assert_eq!(query.grid.row_count, 1);
        Ok(())
    }

    #[tokio::test]
    async fn local_activity_never_waits_for_the_sqlite_lock() -> Result<()> {
        let mut profile = ConnectionProfile::new("local", EngineKind::Sqlite);
        profile.database = ":memory:".into();
        let session = SqliteSession::connect_local(&profile).await?;
        assert_eq!(session.activity().await, SessionActivity::Ready);
        let (locked, ready) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let conn = session.conn.clone();
        let task = tokio::task::spawn_blocking(move || {
            let _guard = conn.lock();
            locked.send(()).unwrap();
            let _ = wait.recv_timeout(std::time::Duration::from_secs(4));
        });
        ready.await?;
        let activity =
            tokio::time::timeout(std::time::Duration::from_secs(2), session.activity()).await;
        release.send(()).unwrap();
        task.await?;
        assert_eq!(activity?, SessionActivity::Busy);
        assert_eq!(session.activity().await, SessionActivity::Ready);
        session.interrupt();
        assert_eq!(session.activity().await, SessionActivity::Unavailable);
        Ok(())
    }
}
