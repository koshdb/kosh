use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use futures::FutureExt;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Once};
use std::time::Duration;
use tokio::runtime::Runtime;
use uuid::Uuid;
use database_domain::{CatalogSnapshot, ConnectionProfile, EngineKind, QueryResult};
use driver_plugin_sdk::DriverManifest;

static INIT_RUSTLS_PROVIDER: Once = Once::new();

/// Ensures a process-wide `rustls` crypto provider (`ring`) is installed before any
/// driver or HTTP client constructs a `ClientConfig`, avoiding runtime panics when
/// multiple crypto backends (`ring` + `aws-lc-rs`) appear in the workspace dependency tree.
#[allow(deprecated)]
pub fn ensure_tls_crypto_provider() {
    INIT_RUSTLS_PROVIDER.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

pub fn connect_timeout_for(profile: &ConnectionProfile) -> Duration {
    Duration::from_secs(profile.query_timeout_secs.clamp(5, 30))
}

pub fn query_timeout_for(profile: &ConnectionProfile) -> Duration {
    Duration::from_secs(profile.query_timeout_secs.clamp(5, 600))
}

pub fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "Unknown internal driver panic".to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectKind {
    Table,
    View,
    Routine,
    Trigger,
    Index,
}

impl ObjectKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ObjectKind::Table => "table",
            ObjectKind::View => "view",
            ObjectKind::Routine => "routine",
            ObjectKind::Trigger => "trigger",
            ObjectKind::Index => "index",
        }
    }
}

#[async_trait]
pub trait DatabaseSession: Send + Sync {
    fn engine(&self) -> &EngineKind;

    /// Only out-of-process sessions add a separate working set to the desktop.
    fn driver_pid(&self) -> Option<u32> {
        None
    }

    fn active_database(&self) -> Option<String> {
        None
    }
    async fn set_active_database(&self, _database: &str) -> Result<()> {
        Ok(())
    }
    async fn ping(&self) -> Result<()>;
    async fn introspect_catalog(&self) -> Result<CatalogSnapshot>;
    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult>;
    async fn fetch_table_page(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult>;
    async fn fetch_table_page_where(
        &self,
        schema: Option<&str>,
        table: &str,
        where_clause: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        let _ = where_clause;
        self.fetch_table_page(schema, table, offset, limit).await
    }
    async fn explain(&self, query: &str) -> Result<String>;
    async fn get_object_ddl(
        &self,
        kind: ObjectKind,
        schema: Option<&str>,
        name: &str,
    ) -> Result<String>;
    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64>;
    async fn close(&self) -> Result<()>;
}

pub fn is_builtin(engine: &EngineKind) -> bool {
    match engine {
        EngineKind::MySql | EngineKind::MariaDb => cfg!(feature = "driver-mysql"),
        EngineKind::Sqlite => cfg!(feature = "driver-sqlite"),
        EngineKind::LibSql => cfg!(feature = "driver-libsql"),
        EngineKind::DuckDb => cfg!(feature = "driver-duckdb"),
        EngineKind::PostgreSql => cfg!(feature = "driver-postgres"),
        EngineKind::MongoDb => cfg!(feature = "driver-mongodb"),
        EngineKind::Redis | EngineKind::Valkey => cfg!(feature = "driver-redis"),
        EngineKind::ClickHouse => cfg!(feature = "driver-clickhouse"),
        EngineKind::SqlServer => cfg!(feature = "driver-mssql"),
        EngineKind::External(_) => false,
    }
}

pub async fn open_native_session(profile: &ConnectionProfile) -> Result<Arc<dyn DatabaseSession>> {
    ensure_tls_crypto_provider();
    let session: Arc<dyn DatabaseSession> = match &profile.engine {
        #[cfg(feature = "driver-sqlite")]
        EngineKind::Sqlite => Arc::new(crate::sqlite_driver::SqliteSession::connect(profile).await?),
        #[cfg(feature = "driver-libsql")]
        EngineKind::LibSql => {
            if crate::libsql_driver::LibSqlSession::remote_target(profile).is_some() {
                Arc::new(crate::libsql_driver::LibSqlSession::connect(profile).await?)
            } else {
                #[cfg(feature = "driver-sqlite")]
                {
                    Arc::new(
                        crate::sqlite_driver::SqliteSession::connect_with_engine(
                            profile,
                            EngineKind::LibSql,
                        )
                        .await?,
                    )
                }
                #[cfg(not(feature = "driver-sqlite"))]
                {
                    Arc::new(crate::libsql_driver::LibSqlSession::connect(profile).await?)
                }
            }
        }
        #[cfg(feature = "driver-duckdb")]
        EngineKind::DuckDb => {
            Arc::new(crate::duckdb_driver::DuckDbSession::connect(profile).await?)
        }
        #[cfg(feature = "driver-postgres")]
        EngineKind::PostgreSql => {
            Arc::new(crate::postgresql_driver::PostgresSession::connect(profile).await?)
        }
        #[cfg(feature = "driver-mysql")]
        EngineKind::MySql | EngineKind::MariaDb => {
            Arc::new(crate::mysql_mariadb_driver::MysqlSession::connect(profile).await?)
        }
        #[cfg(feature = "driver-mongodb")]
        EngineKind::MongoDb => {
            Arc::new(crate::mongodb_driver::MongoSession::connect(profile).await?)
        }
        #[cfg(feature = "driver-redis")]
        EngineKind::Redis | EngineKind::Valkey => {
            Arc::new(crate::redis_valkey_driver::RedisValkeySession::connect(profile).await?)
        }
        #[cfg(feature = "driver-clickhouse")]
        EngineKind::ClickHouse => {
            Arc::new(crate::clickhouse_driver::ClickHouseSession::connect(profile).await?)
        }
        #[cfg(feature = "driver-mssql")]
        EngineKind::SqlServer => {
            Arc::new(crate::sql_server_driver::MssqlSession::connect(profile).await?)
        }
        other => bail!("{} is not included in this driver", other.display_name()),
    };
    Ok(session)
}

type SessionSlot = Arc<tokio::sync::OnceCell<Arc<dyn DatabaseSession>>>;

/// Manages active database sessions, external driver manifests, and the shared Tokio runtime.
pub struct ConnectionManager {
    runtime: Option<Runtime>,
    sessions: RwLock<HashMap<Uuid, SessionSlot>>,
    packaged_drivers: RwLock<HashMap<EngineKind, DriverManifest>>,
    external_drivers: RwLock<HashMap<String, DriverManifest>>,
}

impl Drop for ConnectionManager {
    fn drop(&mut self) {
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
    }
}

impl ConnectionManager {
    pub fn new() -> Result<Self> {
        ensure_tls_crypto_provider();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(6)
            .thread_name("db-async-io")
            .enable_all()
            .build()
            .context("Failed to initialize database async I/O runtime")?;

        Ok(Self {
            runtime: Some(runtime),
            sessions: RwLock::new(HashMap::new()),
            packaged_drivers: RwLock::new(HashMap::new()),
            external_drivers: RwLock::new(HashMap::new()),
        })
    }

    pub fn runtime(&self) -> &Runtime {
        self.runtime.as_ref().expect("runtime active until Drop")
    }

    /// Kept separate so community manifest IDs cannot override a native engine.
    pub fn register_packaged_driver(&self, engine: EngineKind, manifest: DriverManifest) {
        self.packaged_drivers.write().insert(engine, manifest);
    }

    pub fn replace_external_drivers(&self, drivers: Vec<DriverManifest>) {
        *self.external_drivers.write() = drivers.into_iter().map(|d| (d.id.clone(),d)).collect();
    }

    pub fn register_external_driver(&self, manifest: DriverManifest) {
        self.external_drivers
            .write()
            .insert(manifest.id.clone(), manifest);
    }

    pub fn list_external_drivers(&self) -> Vec<DriverManifest> {
        self.external_drivers.read().values().cloned().collect()
    }

    pub fn get_session(&self, id: Uuid) -> Option<Arc<dyn DatabaseSession>> {
        self.sessions.read().get(&id)?.get().cloned()
    }

    pub fn is_connected(&self, id: Uuid) -> bool {
        self.sessions.read().get(&id).is_some_and(|s| s.initialized())
    }

    fn reserve(&self, id: Uuid) -> SessionSlot {
        self.sessions.write().entry(id).or_default().clone()
    }

    /// Reuse a profile until explicit disconnect. Profile edits must disconnect first.
    pub async fn connect(&self, profile: &ConnectionProfile) -> Result<Arc<dyn DatabaseSession>> {
        let slot = self.reserve(profile.id);
        let session = slot.get_or_try_init(|| self.open_session(profile)).await?;
        self.check_current(profile.id, &slot)?;
        Ok(session.clone())
    }

    fn check_current(&self, id: Uuid, slot: &SessionSlot) -> Result<()> {
        if !self.sessions.read().get(&id).is_some_and(|s| Arc::ptr_eq(s, slot)) {
            bail!("Connection cancelled");
        }
        Ok(())
    }

    /// Reserve synchronously so a disconnect can invalidate even a queued UI task.
    /// Publish new sessions only after successful introspection.
    pub fn load_catalog(
        self: &Arc<Self>,
        profile: ConnectionProfile,
        cached: Option<Arc<CatalogSnapshot>>,
    ) -> impl std::future::Future<Output = Result<Arc<CatalogSnapshot>>> + Send + 'static {
        let slot = self.reserve(profile.id);
        let manager = self.clone();
        async move {
            let mut initial = cached;
            let session = slot.get_or_try_init(|| async {
                manager.check_current(profile.id, &slot)?;
                let session = manager.open_session(&profile).await?;
                manager.check_current(profile.id, &slot)?;
                if initial.is_some() {
                    return Ok(session);
                }
                match session.introspect_catalog().await {
                    Ok(cat) => initial = Some(Arc::new(cat)),
                    Err(err) => {
                        let _ = tokio::time::timeout(Duration::from_secs(2), session.close()).await;
                        return Err(err);
                    }
                }
                Ok(session)
            }).await?;
            manager.check_current(profile.id, &slot)?;
            match initial {
                Some(cat) => Ok(cat),
                None => session.introspect_catalog().await.map(Arc::new),
            }
        }
    }

    async fn open_session(&self, profile: &ConnectionProfile) -> Result<Arc<dyn DatabaseSession>> {
        ensure_tls_crypto_provider();
        let fut = async {
            let session: Arc<dyn DatabaseSession> = match &profile.engine {
                engine if is_builtin(engine) => open_native_session(profile).await?,
                EngineKind::External(driver_id) => {
                    let manifest = self
                        .external_drivers
                        .read()
                        .get(driver_id)
                        .cloned()
                        .ok_or_else(|| {
                            anyhow::anyhow!("External driver '{driver_id}' not registered")
                        })?;
                    Arc::new(crate::external_driver_process::ExternalProcessSession::connect(profile, &manifest).await?)
                }
                #[allow(unreachable_patterns)]
                other => {
                    let manifest = self.packaged_drivers.read().get(other).cloned()
                        .with_context(|| format!("Install the {} driver to connect", other.display_name()))?;
                    Arc::new(crate::external_driver_process::ExternalProcessSession::connect(profile, &manifest).await?)
                }
            };
            Ok::<_, anyhow::Error>(session)
        };

        let session = match AssertUnwindSafe(fut).catch_unwind().await {
            Ok(Ok(s)) => s,
            Ok(Err(err)) => return Err(err),
            Err(panic) => {
                let msg = panic_payload_message(&*panic);
                tracing::error!(engine = %profile.engine.display_name(), "Recovered driver panic on connect: {msg}");
                bail!("{} driver encountered an internal error during connect: {msg}", profile.engine.display_name());
            }
        };

        Ok(session)
    }

    pub fn disconnect(&self, id: Uuid) -> impl std::future::Future<Output = Result<()>> + Send + 'static {
        let removed = self.sessions.write().remove(&id);
        async move {
            if let Some(slot) = removed
                && let Some(session) = slot.get()
            {
                session.close().await?;
            }
            Ok(())
        }
    }

    /// Snapshot process IDs without pinging the database or waiting for a query.
    pub fn driver_pids(&self) -> Vec<u32> {
        let mut pids: Vec<_> = self.sessions.read().values()
            .filter_map(|slot| slot.get()?.driver_pid())
            .collect();
        pids.sort_unstable();
        pids.dedup();
        pids
    }

    pub fn active_connection_count(&self) -> usize {
        self.sessions.read().values().filter(|s| s.initialized()).count()
    }

    pub async fn close_all(&self) {
        let slots: Vec<_> = self.sessions.write().drain().map(|(_, s)| s).collect();
        let closes = slots.iter().filter_map(|s| s.get()).map(|s| s.close());
        let _ = tokio::time::timeout(Duration::from_secs(2), futures::future::join_all(closes)).await;
    }

    pub fn block_on<F: std::future::Future>(&self, fut: F) -> F::Output {
        self.runtime().block_on(fut)
    }
}

/// Splits SQL text into top-level executable statements with byte spans `(start, end, sql)`.
pub fn split_sql_statement_spans(sql: &str) -> Vec<(usize, usize, String)> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut stmt_start: Option<usize> = None;
    let mut last_non_ws_end = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let mut dollar_tag: Option<Vec<u8>> = None;

    while i < len {
        let b = bytes[i];
        if let Some(ref tag) = dollar_tag {
            if bytes[i..].starts_with(tag.as_slice()) {
                i += tag.len();
                last_non_ws_end = i;
                dollar_tag = None;
                continue;
            }
            i += 1;
            last_non_ws_end = i;
            continue;
        }
        if in_single {
            if b == b'\'' {
                if i + 1 < len && bytes[i + 1] == b'\'' {
                    i += 2;
                    last_non_ws_end = i;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            last_non_ws_end = i;
            continue;
        }
        if in_double {
            if b == b'"' {
                if i + 1 < len && bytes[i + 1] == b'"' {
                    i += 2;
                    last_non_ws_end = i;
                    continue;
                }
                in_double = false;
            }
            i += 1;
            last_non_ws_end = i;
            continue;
        }
        if in_backtick {
            if b == b'`' {
                in_backtick = false;
            }
            i += 1;
            last_non_ws_end = i;
            continue;
        }

        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }

        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        if b == b';' {
            if let Some(start) = stmt_start.take() {
                let end = last_non_ws_end.max(start).min(len);
                let text = sql[start..end].trim().to_string();
                if !text.is_empty() {
                    out.push((start, i + 1, text));
                }
            }
            i += 1;
            continue;
        }

        if stmt_start.is_none() {
            stmt_start = Some(i);
        }
        if b == b'$' {
            // Detect PostgreSQL dollar-quoted strings like `$$` or `$body$`
            let mut j = i + 1;
            while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            if j < len && bytes[j] == b'$' && (j == i + 1 || !bytes[i + 1].is_ascii_digit()) {
                dollar_tag = Some(bytes[i..=j].to_vec());
                i = j + 1;
                last_non_ws_end = i;
                continue;
            }
        }
        match b {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'`' => in_backtick = true,
            _ => {}
        }
        i += 1;
        last_non_ws_end = i;
    }

    if let Some(start) = stmt_start {
        let end = last_non_ws_end.max(start).min(len);
        let text = sql[start..end].trim().to_string();
        if !text.is_empty() {
            out.push((start, len, text));
        }
    }
    out
}

pub fn split_sql_statements(sql: &str) -> Vec<String> {
    split_sql_statement_spans(sql)
        .into_iter()
        .map(|(_, _, stmt)| stmt)
        .collect()
}

pub fn extract_statement_at_cursor(sql: &str, cursor_offset: usize) -> Option<String> {
    let spans = split_sql_statement_spans(sql);
    if spans.is_empty() {
        return None;
    }
    let pos = cursor_offset.min(sql.len());
    if let Some((_, _, stmt)) = spans.iter().find(|(start, end, _)| pos >= *start && pos <= *end) {
        return Some(stmt.clone());
    }
    spans
        .iter()
        .rev()
        .find(|(start, _, _)| *start <= pos)
        .or_else(|| spans.first())
        .map(|(_, _, s)| s.clone())
}

pub fn format_sql_table_page_query(
    engine: &EngineKind,
    schema: Option<&str>,
    table: &str,
    where_clause: Option<&str>,
    offset: usize,
    limit: usize,
) -> String {
    let target = engine.quote_table_ref(schema, table);
    let fetch_limit = limit.max(1).saturating_add(1);
    let raw_clause = where_clause
        .map(|s| s.trim().trim_end_matches(';').trim())
        .filter(|s| !s.is_empty());

    let (filter_suffix, has_order_by) = if let Some(clause) = raw_clause {
        let upper = clause.to_ascii_uppercase();
        if upper.starts_with("ORDER BY ") || upper.starts_with("ORDER\tBY ") {
            (format!(" {clause}"), true)
        } else {
            let body = if upper.starts_with("WHERE ") {
                clause[6..].trim()
            } else {
                clause
            };
            if body.is_empty() {
                (String::new(), false)
            } else {
                let has_ob = upper.contains(" ORDER BY ");
                (format!(" WHERE {body}"), has_ob)
            }
        }
    } else {
        (String::new(), false)
    };

    if matches!(engine, EngineKind::SqlServer) {
        if has_order_by {
            format!(
                "SELECT * FROM {target}{filter_suffix} OFFSET {offset} ROWS FETCH NEXT {fetch_limit} ROWS ONLY"
            )
        } else {
            format!(
                "SELECT * FROM {target}{filter_suffix} ORDER BY (SELECT NULL) OFFSET {offset} ROWS FETCH NEXT {fetch_limit} ROWS ONLY"
            )
        }
    } else {
        format!("SELECT * FROM {target}{filter_suffix} LIMIT {fetch_limit} OFFSET {offset}")
    }
}

/// Strips leading/trailing comments and extracts the first runnable SQL statement
/// without a trailing semicolon so drivers can safely wrap it with `EXPLAIN`.
pub fn extract_first_statement(sql: &str) -> String {
    split_sql_statement_spans(sql)
        .into_iter()
        .next()
        .map(|(_, _, s)| s)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_sql_table_page_query_handles_where_and_order_clauses() {
        let q1 = format_sql_table_page_query(
            &EngineKind::PostgreSql,
            Some("public"),
            "orders",
            Some("status = 'paid'"),
            20,
            200,
        );
        assert_eq!(
            q1,
            "SELECT * FROM \"public\".\"orders\" WHERE status = 'paid' LIMIT 201 OFFSET 20"
        );
        let q_ob = format_sql_table_page_query(
            &EngineKind::MySql,
            Some("galaxy"),
            "order",
            Some("ORDER BY id DESC"),
            0,
            500,
        );
        assert_eq!(
            q_ob,
            "SELECT * FROM `galaxy`.`order` ORDER BY id DESC LIMIT 501 OFFSET 0"
        );

        let q2 = format_sql_table_page_query(
            &EngineKind::PostgreSql,
            Some("public"),
            "orders",
            Some("WHERE id > 10;"),
            0,
            100,
        );
        assert_eq!(
            q2,
            "SELECT * FROM \"public\".\"orders\" WHERE id > 10 LIMIT 101 OFFSET 0"
        );

        let q3 = format_sql_table_page_query(
            &EngineKind::SqlServer,
            Some("dbo"),
            "orders",
            Some("total > 50 ORDER BY id DESC"),
            0,
            50,
        );
        assert_eq!(
            q3,
            "SELECT * FROM [dbo].[orders] WHERE total > 50 ORDER BY id DESC OFFSET 0 ROWS FETCH NEXT 51 ROWS ONLY"
        );
    }
}
