use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use futures::FutureExt;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Once, Weak};
use std::time::Duration;
use tokio::sync::OnceCell;
use tokio::runtime::Runtime;
use uuid::Uuid;
use database_domain::{CatalogSnapshot, ConnectionProfile, EngineKind, QueryResult};
use driver_plugin_sdk::DriverManifest;
pub use driver_plugin_sdk::LoginLimit;
use tokio_util::sync::CancellationToken;

mod idle;
pub use idle::open_with_idle;
mod managed;
use managed::ManagedSession;
mod server_limits;
pub use server_limits::{endpoint, server_connection_limit};
pub(crate) use server_limits::LoginTracker;
use server_limits::{Permit, ServerLimits};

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

/// Time an unused catalog or table preview may keep its server socket.
pub fn browser_idle_timeout_for(profile: &ConnectionProfile) -> Duration {
    browser_idle_timeout(&profile.options)
}

pub fn browser_idle_timeout(options: &std::collections::BTreeMap<String, String>) -> Duration {
    let seconds = options.get("browser_idle_secs")
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(120);
    Duration::from_secs(seconds.min(86_400))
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

#[derive(Debug)]
pub struct AppliedChanges {
    pub statements: u64,
    /// An explicit transaction was opened through this session. False is
    /// not a guarantee of durability for arbitrary third-party drivers.
    pub in_user_transaction: bool,
}

#[async_trait]
pub trait DatabaseSession: Send + Sync {
    fn engine(&self) -> &EngineKind;

    /// Stop a discarded session's outstanding operation without taking its query lock.
    fn interrupt(&self) {}

    /// Inspect the driver without a server ping or an implicit reconnect.
    async fn activity(&self) -> database_domain::SessionActivity {
        database_domain::SessionActivity::Ready
    }


    /// A permanent local transport failure. Never ping the server here.
    fn terminated(&self) -> bool {
        false
    }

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
    /// Desktop calls need to compare the tab with the live SQL Server context
    /// under the same lock as dispatch, including after a worker replacement.
    async fn execute_in_database(
        &self, _expected: Option<&str>, _query: &str, _max_rows: usize,
    ) -> Result<(QueryResult, Option<String>)> {
        bail!("Database-bound execution requires a managed session")
    }
    async fn apply_grid_changes(
        &self, _expected: Option<&str>, _statements: &[String],
    ) -> Result<AppliedChanges> {
        bail!("Grid changes require a managed session")
    }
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
        EngineKind::S3 => cfg!(feature = "driver-s3"),
        EngineKind::RabbitMq => cfg!(feature = "driver-rabbitmq"),
        EngineKind::Jenkins => cfg!(feature = "driver-jenkins"),
        EngineKind::Kubernetes => cfg!(feature = "driver-kubernetes"),
        EngineKind::External(_) => false,
    }
}

pub async fn open_native_session(profile: &ConnectionProfile) -> Result<Arc<dyn DatabaseSession>> {
    ensure_tls_crypto_provider();
    open_with_idle(profile, |p| Box::pin(connect_native(p))).await
}

async fn connect_native(profile: &ConnectionProfile) -> Result<Arc<dyn DatabaseSession>> {
    match &profile.engine {
        #[cfg(feature = "driver-sqlite")]
        EngineKind::Sqlite => Ok(Arc::new(crate::sqlite_driver::SqliteSession::connect(profile).await?)),
        #[cfg(feature = "driver-libsql")]
        EngineKind::LibSql => {
            if crate::libsql_driver::LibSqlSession::remote_target(profile).is_some() {
                Ok(Arc::new(crate::libsql_driver::LibSqlSession::connect(profile).await?))
            } else {
                #[cfg(feature = "driver-sqlite")]
                {
                    Ok(Arc::new(
                        crate::sqlite_driver::SqliteSession::connect_with_engine(
                            profile,
                            EngineKind::LibSql,
                        )
                        .await?,
                    ))
                }
                #[cfg(not(feature = "driver-sqlite"))]
                {
                    Ok(Arc::new(crate::libsql_driver::LibSqlSession::connect(profile).await?))
                }
            }
        }
        #[cfg(feature = "driver-duckdb")]
        EngineKind::DuckDb => {
            Ok(Arc::new(crate::duckdb_driver::DuckDbSession::connect(profile).await?))
        }
        #[cfg(feature = "driver-postgres")]
        EngineKind::PostgreSql => {
            Ok(Arc::new(crate::postgresql_driver::PostgresSession::connect(profile).await?))
        }
        #[cfg(feature = "driver-mysql")]
        EngineKind::MySql | EngineKind::MariaDb => {
            Ok(Arc::new(crate::mysql_mariadb_driver::MysqlSession::connect(profile).await?))
        }
        #[cfg(feature = "driver-mongodb")]
        EngineKind::MongoDb => {
            Ok(Arc::new(crate::mongodb_driver::MongoSession::connect(profile).await?))
        }
        #[cfg(feature = "driver-redis")]
        EngineKind::Redis | EngineKind::Valkey => {
            Ok(Arc::new(crate::redis_valkey_driver::RedisValkeySession::connect(profile).await?))
        }
        #[cfg(feature = "driver-clickhouse")]
        EngineKind::ClickHouse => {
            Ok(Arc::new(crate::clickhouse_driver::ClickHouseSession::connect(profile).await?))
        }
        #[cfg(feature = "driver-mssql")]
        EngineKind::SqlServer => {
            Ok(Arc::new(crate::sql_server_driver::MssqlSession::connect(profile).await?))
        }
        #[cfg(feature = "driver-s3")]
        EngineKind::S3 => Ok(Arc::new(crate::s3_driver::S3Session::connect(profile).await?)),
        #[cfg(any(feature = "driver-rabbitmq", feature = "driver-jenkins", feature = "driver-kubernetes"))]
        engine if engine.is_service() && is_builtin(engine) =>
            Ok(Arc::new(crate::service_driver::ServiceSession::connect(profile).await?)),
        other => bail!("{} is not included in this driver", other.display_name()),
    }
}

type CatalogRequest = OnceCell<Result<Arc<CatalogSnapshot>, String>>;
type SessionSlot = Arc<SessionEntry>;

#[derive(Default)]
struct SessionEntry {
    session: OnceCell<ManagedSession>,
    cancelled: CancellationToken,
    pending_catalog: parking_lot::Mutex<Weak<CatalogRequest>>,
}

impl SessionEntry {
    async fn close(&self) -> Result<()> {
        // Wait for a racing initializer to publish or unwind. Never open a
        // session here, even when a queued catalog task still owns this slot.
        if let Ok(session) = self.session.get_or_try_init(|| async { Err(()) }).await {
            session.handle.close().await?;
        }
        Ok(())
    }

    // Only callers hold strong references. Once they finish, the next
    // explicit refresh must reach the server and see any schema changes.
    fn catalog_request(&self) -> Arc<CatalogRequest> {
        let mut pending = self.pending_catalog.lock();
        if let Some(request) = pending.upgrade() {
            return request;
        }
        let request = Arc::new(OnceCell::new());
        *pending = Arc::downgrade(&request);
        request
    }
}

/// Manages active database sessions, external driver manifests, and the shared Tokio runtime.
pub struct ConnectionManager {
    runtime: Option<Runtime>,
    #[cfg(feature = "driver-sqlite")]
    desktop_sqlite: bool,
    sessions: RwLock<HashMap<Uuid, SessionSlot>>,
    server_limits: ServerLimits,
    packaged_pool: crate::external_driver_process::PackagedDriverPool,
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
            #[cfg(feature = "driver-sqlite")]
            desktop_sqlite: false,
            sessions: RwLock::new(HashMap::new()),
            server_limits: ServerLimits::default(),
            packaged_pool: Default::default(),
            packaged_drivers: RwLock::new(HashMap::new()),
            external_drivers: RwLock::new(HashMap::new()),
        })
    }

    /// Enable only in a binary that dispatches SQLITE_WORKER_ARG before starting the UI.
    #[cfg(feature = "driver-sqlite")]
    pub fn with_desktop_sqlite(mut self) -> Self {
        self.desktop_sqlite = true;
        self
    }

    pub fn runtime(&self) -> &Runtime {
        self.runtime.as_ref().expect("runtime active until Drop")
    }

    /// Kept separate so community manifest IDs cannot override a native engine.
    pub fn register_packaged_driver(&self, engine: EngineKind, manifest: DriverManifest) {
        let family = crate::external_driver_process::package_family(&engine);
        self.packaged_drivers.write().insert(family.clone(), manifest);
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
        let entry = self.sessions.read().get(&id)?.clone();
        if entry.cancelled.is_cancelled() {
            return None;
        }
        let handle = &entry.session.get()?.handle;
        if handle.terminated() {
            entry.cancelled.cancel();
            self.discard_reservation(id, &entry);
            return None;
        }
        Some(handle.clone())
    }

    /// Reserved profiles and effective cap at the most constrained configured
    /// endpoint. No network probes. An idle profile can reopen its socket.
    pub fn server_usage(&self, profile: &ConnectionProfile) -> Option<(usize, usize)> {
        self.server_limits.usage(profile)
    }

    pub fn is_connected(&self, id: Uuid) -> bool {
        self.get_session(id).is_some()
    }

    fn reserve(&self, id: Uuid) -> SessionSlot {
        let mut sessions = self.sessions.write();
        let entry = sessions.entry(id).or_default();
        if entry.cancelled.is_cancelled() || entry.session.get().is_some_and(|s| s.handle.terminated()) {
            entry.cancelled.cancel();
            *entry = SessionSlot::default();
        }
        entry.clone()
    }

    /// Reuse a profile until explicit disconnect. Profile edits must disconnect first.
    pub async fn connect(&self, profile: &ConnectionProfile) -> Result<Arc<dyn DatabaseSession>> {
        let slot = self.reserve(profile.id);
        let session = slot.session.get_or_try_init(|| self.open_reserved(profile, &slot, Vec::new())).await?;
        self.check_current(profile.id, &slot)?;
        Ok(session.handle.clone())
    }

    // Invalidate the reservation before releasing waiters on a failed login.
    // A burst of queued tab opens must not keep retrying the same credentials.
    async fn open_reserved(
        &self,
        profile: &ConnectionProfile,
        slot: &SessionSlot,
        locks: Vec<std::fs::File>,
    ) -> Result<ManagedSession> {
        self.check_current(profile.id, slot)?;
        let result = tokio::select! {
            biased;
            _ = slot.cancelled.cancelled() => bail!("Connection cancelled"),
            result = async {
                let permit = self.server_limits.reserve(profile).await?;
                self.check_current(profile.id, slot)?;
                let inner = self.open_session(profile).await?;
                Ok(ManagedSession::new(inner, permit, slot.cancelled.clone(), locks))
            } => result,
        };
        if result.is_err() {
            self.discard_reservation(profile.id, slot);
        }
        result
    }

    fn discard_reservation(&self, id: Uuid, slot: &SessionSlot) {
        let mut sessions = self.sessions.write();
        if sessions.get(&id).is_some_and(|current| Arc::ptr_eq(current, slot)) {
            sessions.remove(&id);
        }
    }

    fn check_current(&self, id: Uuid, slot: &SessionSlot) -> Result<()> {
        if slot.cancelled.is_cancelled() || !self.sessions.read().get(&id).is_some_and(|s| Arc::ptr_eq(s, slot)) {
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
        self.load_catalog_with_locks(profile, cached, Vec::new())
    }

    /// Attach the package locks to a newly opened session before publishing it.
    /// Reused sessions retain their own locks. Dropping a queued request or
    /// failing driver installation releases the temporary handles.
    pub fn load_catalog_with_locks(
        self: &Arc<Self>,
        profile: ConnectionProfile,
        cached: Option<Arc<CatalogSnapshot>>,
        locks: Vec<std::fs::File>,
    ) -> impl std::future::Future<Output = Result<Arc<CatalogSnapshot>>> + Send + 'static {
        let slot = self.reserve(profile.id);
        let manager = self.clone();
        let request = cached.is_none().then(|| slot.catalog_request());
        async move {
            let catalog = if let Some(request) = request {
                let result = request.get_or_init(|| async {
                    manager.refresh_catalog(&profile, &slot, locks).await.map_err(|err| format!("{err:#}"))
                }).await;
                let catalog = result.as_ref().map_err(|message| anyhow::anyhow!("{message}"))?;
                catalog.clone()
            } else {
                slot.session.get_or_try_init(|| manager.open_reserved(&profile, &slot, locks)).await?;
                cached.expect("a cached catalog skips refresh")
            };
            manager.check_current(profile.id, &slot)?;
            Ok(catalog)
        }
    }

    async fn refresh_catalog(
        &self,
        profile: &ConnectionProfile,
        slot: &SessionSlot,
        locks: Vec<std::fs::File>,
    ) -> Result<Arc<CatalogSnapshot>> {
        self.check_current(profile.id, slot)?;
        let mut initial = None;
        let session = slot.session.get_or_try_init(|| async {
            let session = self.open_reserved(profile, slot, locks).await?;
            self.check_current(profile.id, slot)?;
            let catalog = tokio::select! {
                biased;
                _ = slot.cancelled.cancelled() => bail!("Connection cancelled"),
                result = session.handle.introspect_catalog() => result,
            };
            match catalog {
                Ok(cat) => initial = Some(Arc::new(cat)),
                Err(err) => {
                    let _ = tokio::time::timeout(Duration::from_secs(2), session.handle.close()).await;
                    self.discard_reservation(profile.id, slot);
                    return Err(err);
                }
            }
            Ok(session)
        }).await?;
        self.check_current(profile.id, slot)?;
        match initial {
            Some(cat) => Ok(cat),
            None => session.handle.introspect_catalog().await.map(Arc::new),
        }
    }

    async fn open_session(&self, profile: &ConnectionProfile) -> Result<Arc<dyn DatabaseSession>> {
        ensure_tls_crypto_provider();
        let fut = async {
            let session: Arc<dyn DatabaseSession> = match &profile.engine {
                #[cfg(feature = "driver-sqlite")]
                EngineKind::Sqlite if self.desktop_sqlite => {
                    if crate::external_driver_process::shared_local_file(profile) {
                        // Apply per-handle cache and authorizer protections inside the app.
                        Arc::new(crate::sqlite_driver::SqliteSession::connect_local(profile).await?)
                    } else {
                        Arc::new(crate::external_driver_process::ExternalProcessSession::isolated_sqlite(profile).await?)
                    }
                }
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
                _ => {
                    let engine = crate::external_driver_process::package_engine(profile);
                    let manifest = self.packaged_drivers.read().get(engine).cloned()
                        .with_context(|| format!("Install the {} driver to connect", engine.display_name()))?;
                    // Only a packaged worker can exit and lose its login gate.
                    // Native drivers retain the original expiry in this process.
                    let mut session = self.packaged_pool.connect(profile, &manifest).await.inspect_err(|err| {
                        if let Some(limit) = err.downcast_ref::<LoginLimit>() {
                            self.server_limits.refused(profile, *limit);
                        }
                    })?;
                    session.login_tracker = self.server_limits.tracker(profile);
                    Arc::new(session)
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
        if let Some(slot) = &removed {
            slot.cancelled.cancel();
        }
        async move {
            if let Some(slot) = removed {
                slot.close().await?;
            }
            Ok(())
        }
    }

    /// Snapshot process IDs without pinging the database or waiting for a query.
    pub fn driver_pids(&self) -> Vec<u32> {
        let mut pids: Vec<_> = self.sessions.read().values()
            .filter_map(|slot| slot.session.get()?.handle.driver_pid())
            .collect();
        pids.sort_unstable();
        pids.dedup();
        pids
    }

    pub fn active_connection_count(&self) -> usize {
        self.sessions.read().values().filter(|s| s.session.initialized() && !s.cancelled.is_cancelled()).count()
    }

    pub async fn close_all(&self) {
        let slots: Vec<_> = self.sessions.write().drain().map(|(_, s)| s).collect();
        for slot in &slots {
            slot.cancelled.cancel();
        }
        let closes = slots.iter().map(|s| s.close());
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
    let mut escape_literal = false;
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
            if escape_literal && b == b'\\' && i + 1 < len {
                i += 2;
                last_non_ws_end = i;
                continue;
            }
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
            b'\'' => {
                // DuckDB and PostgreSQL escape strings allow backslash-quoted
                // delimiters. A trailing e in an identifier is not a prefix.
                escape_literal = i > 0
                    && matches!(bytes[i - 1], b'e' | b'E')
                    && (i == 1 || (bytes[i - 2].is_ascii_punctuation()
                        && !matches!(bytes[i - 2], b'_' | b'$') || bytes[i - 2].is_ascii_whitespace()));
                in_single = true;
            }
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

    #[cfg(feature = "driver-sqlite")]
    #[tokio::test]
    async fn overlapping_refreshes_share_only_the_pending_catalog() -> Result<()> {
        let manager = Arc::new(ConnectionManager::new()?);
        let p = ConnectionProfile::new("shared refresh", EngineKind::Sqlite);
        for _ in 0..2 {
            let requests = (0..32).map(|_| manager.load_catalog(p.clone(), None)).collect::<Vec<_>>();
            let catalogs = futures::future::try_join_all(requests).await?;
            assert!(catalogs.iter().all(|c| Arc::ptr_eq(c, &catalogs[0])));
            let cached = manager.load_catalog(p.clone(), Some(catalogs[0].clone())).await?;
            assert!(Arc::ptr_eq(&catalogs[0], &cached));
            let fresh = manager.load_catalog(p.clone(), None).await?;
            assert!(!Arc::ptr_eq(&catalogs[0], &fresh));
        }
        manager.disconnect(p.id).await
    }

    #[tokio::test]
    async fn failed_login_invalidates_waiters_but_allows_a_new_request() -> Result<()> {
        let manager = Arc::new(ConnectionManager::new()?);
        let p = ConnectionProfile::new("missing", EngineKind::External("unregistered".into()));
        let pending = manager.load_catalog(p.clone(), None);
        let previous = manager.reserve(p.id);
        assert!(manager.connect(&p).await.is_err());
        assert!(!manager.sessions.read().contains_key(&p.id));
        let next = manager.reserve(p.id);
        assert!(pending.await.is_err());
        assert!(manager.open_reserved(&p, &previous, Vec::new()).await.is_err());
        assert!(manager.check_current(p.id, &next).is_ok());
        manager.disconnect(p.id).await
    }

    #[test]
    fn idle_timeout_defaults_disables_and_bounds() {
        let mut p = ConnectionProfile::new("test", EngineKind::PostgreSql);
        assert_eq!(browser_idle_timeout_for(&p).as_secs(), 120);
        for (value, expected) in [("0", 0), (" 30 ", 30), ("-1", 120), ("invalid", 120), ("90000", 86_400)] {
            p.options.insert("browser_idle_secs".into(), value.into());
            assert_eq!(browser_idle_timeout_for(&p).as_secs(), expected);
        }
    }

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
