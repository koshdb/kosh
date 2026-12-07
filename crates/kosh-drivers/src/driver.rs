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
use kosh_core::{CatalogSnapshot, ConnectionProfile, EngineKind, QueryResult};
use kosh_driver_sdk::DriverManifest;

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

/// Manages active database sessions, external driver manifests, and the shared Tokio runtime.
pub struct ConnectionManager {
    runtime: Option<Runtime>,
    sessions: RwLock<HashMap<Uuid, Arc<dyn DatabaseSession>>>,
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
            .worker_threads(4)
            .thread_name("kosh-db-io")
            .enable_all()
            .build()
            .context("Failed to initialize Kosh async I/O runtime")?;

        Ok(Self {
            runtime: Some(runtime),
            sessions: RwLock::new(HashMap::new()),
            external_drivers: RwLock::new(HashMap::new()),
        })
    }

    pub fn runtime(&self) -> &Runtime {
        self.runtime.as_ref().expect("runtime active until Drop")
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
        self.sessions.read().get(&id).cloned()
    }

    pub fn is_connected(&self, id: Uuid) -> bool {
        self.sessions.read().contains_key(&id)
    }

    pub async fn connect(&self, profile: &ConnectionProfile) -> Result<Arc<dyn DatabaseSession>> {
        ensure_tls_crypto_provider();
        // Close any existing session for this profile before opening a replacement so
        // remote servers never accumulate leaked idle sockets/pools on reconnect.
        let prev = self.sessions.write().remove(&profile.id);
        if let Some(old_session) = prev {
            let _ = tokio::time::timeout(Duration::from_secs(3), old_session.close()).await;
        }

        let fut = async {
            let session: Arc<dyn DatabaseSession> = match &profile.engine {
                #[cfg(feature = "driver-sqlite")]
                EngineKind::Sqlite => Arc::new(crate::sqlite::SqliteSession::connect(profile).await?),
                #[cfg(feature = "driver-libsql")]
                EngineKind::LibSql => {
                    if crate::libsql_driver::LibSqlSession::remote_target(profile).is_some() {
                        Arc::new(crate::libsql_driver::LibSqlSession::connect(profile).await?)
                    } else {
                        #[cfg(feature = "driver-sqlite")]
                        {
                            Arc::new(
                                crate::sqlite::SqliteSession::connect_with_engine(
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
                    Arc::new(crate::postgres::PostgresSession::connect(profile).await?)
                }
                #[cfg(feature = "driver-mysql")]
                EngineKind::MySql | EngineKind::MariaDb => {
                    Arc::new(crate::mysql::MysqlSession::connect(profile).await?)
                }
                #[cfg(feature = "driver-mongodb")]
                EngineKind::MongoDb => {
                    Arc::new(crate::mongodb_driver::MongoSession::connect(profile).await?)
                }
                #[cfg(feature = "driver-redis")]
                EngineKind::Redis | EngineKind::Valkey => {
                    Arc::new(crate::redis_valkey::RedisValkeySession::connect(profile).await?)
                }
                #[cfg(feature = "driver-clickhouse")]
                EngineKind::ClickHouse => {
                    Arc::new(crate::clickhouse_driver::ClickHouseSession::connect(profile).await?)
                }
                #[cfg(feature = "driver-mssql")]
                EngineKind::SqlServer => {
                    Arc::new(crate::mssql::MssqlSession::connect(profile).await?)
                }
                EngineKind::External(driver_id) => {
                    let manifest = self
                        .external_drivers
                        .read()
                        .get(driver_id)
                        .cloned()
                        .ok_or_else(|| {
                            anyhow::anyhow!("External driver '{driver_id}' not registered")
                        })?;
                    Arc::new(crate::external::ExternalProcessSession::connect(profile, &manifest).await?)
                }
                #[allow(unreachable_patterns)]
                other => {
                    bail!("Driver for {} was not enabled at compile time", other.display_name());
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

        self.sessions.write().insert(profile.id, session.clone());
        Ok(session)
    }

    pub async fn disconnect(&self, id: Uuid) -> Result<()> {
        let removed = self.sessions.write().remove(&id);
        if let Some(session) = removed {
            session.close().await?;
        }
        Ok(())
    }

    pub fn block_on<F: std::future::Future>(&self, fut: F) -> F::Output {
        self.runtime().block_on(fut)
    }
}

/// Strips leading/trailing comments and extracts the first runnable SQL statement
/// without a trailing semicolon so drivers can safely wrap it with `EXPLAIN`.
pub fn extract_first_statement(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut stmt_start: Option<usize> = None;
    let mut stmt_end = len;
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;

    while i < len {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                if i + 1 < len && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'"' {
                if i + 1 < len && bytes[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                in_double = false;
            }
            i += 1;
            continue;
        }
        if in_backtick {
            if b == b'`' {
                in_backtick = false;
            }
            i += 1;
            continue;
        }

        // Line comment `-- ...`
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment `/* ... */`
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
            if stmt_start.is_some() {
                stmt_end = i;
                break;
            }
            i += 1;
            continue;
        }

        if stmt_start.is_none() {
            stmt_start = Some(i);
        }
        match b {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'`' => in_backtick = true,
            _ => {}
        }
        i += 1;
    }

    let Some(start) = stmt_start else {
        return String::new();
    };
    let mut slice = sql[start..stmt_end].trim();
    while let Some(stripped) = slice.strip_suffix(';') {
        slice = stripped.trim();
    }
    slice.to_string()
}
