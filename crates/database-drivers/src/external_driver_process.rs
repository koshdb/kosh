use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use database_domain::{CatalogSnapshot, ConnectionProfile, EngineKind, QueryResult};
use driver_plugin_sdk::{
    DriverManifest, DriverRpcRequest, DriverRpcResult, RpcEnvelope, RpcResponse,
};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use crate::session_manager::{DatabaseSession, ObjectKind};

mod local;
pub use local::PackagedDriverPool;

/// Resolve aliases to their verified package while preserving the engine on the wire.
pub fn package_family(engine: &EngineKind) -> &EngineKind {
    match engine {
        EngineKind::MariaDb => &EngineKind::MySql,
        EngineKind::Valkey => &EngineKind::Redis,
        _ => engine,
    }
}

pub fn package_engine(profile: &ConnectionProfile) -> &EngineKind {
    package_family(&profile.engine)
}

pub(crate) use local::eligible as shared_local_file;

enum Transport {
    Dedicated(Box<RpcIo>),
    Local(Option<local::Lease>),
}

struct RpcIo {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    awaiting_reply: bool,
}

// Keep unrelated shell credentials and loader overrides out of the child process.
// Native packages still run with the current user's file and network access.
fn driver_command(executable: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(executable);
    cmd.env_clear();
    for name in [
        "PATH", "HOME", "USERPROFILE", "SystemRoot", "WINDIR", "LOCALAPPDATA", "APPDATA",
        "TEMP", "TMP", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE", "TZ", "SSL_CERT_FILE",
        "SSL_CERT_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME",
    ] {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    cmd
}

/// Hosts a native database driver via the SDK's framed stdio protocol.
pub struct ExternalProcessSession {
    pub(crate) login_tracker: Option<crate::session_manager::LoginTracker>,
    io: Mutex<Transport>,
    pid: u32,
    timeout: std::time::Duration,
    next_id: AtomicU64,
    engine: EngineKind,
    database: parking_lot::RwLock<Option<String>>,
    capabilities: std::sync::OnceLock<Vec<String>>,
}

impl RpcIo {
    fn spawn(manifest: &DriverManifest, shared: bool) -> Result<Self> {
        let mut cmd = driver_command(&manifest.executable);
        if shared {
            cmd.arg("--local-sqlite");
        }
        cmd.args(&manifest.args);
        Self::start(cmd, &manifest.name)
    }

    fn start(mut cmd: Command, name: &str) -> Result<Self> {
        cmd.kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x0800_0000);

        let mut child = cmd.spawn().with_context(|| format!("Failed to start {name} driver"))?;

        let stdin = child
            .stdin
            .take()
            .context("Missing external driver stdin")?;
        let stdout = BufReader::new(
            child
                .stdout
                .take()
                .context("Missing external driver stdout")?,
        );

        Ok(Self { child, stdin, stdout, awaiting_reply: false })
    }
}

impl PackagedDriverPool {
    pub async fn connect(
        &self, profile: &ConnectionProfile, manifest: &DriverManifest,
    ) -> Result<ExternalProcessSession> {
        if !local::eligible(profile) || !manifest.args.is_empty() {
            return ExternalProcessSession::connect(profile, manifest).await;
        }
        let lease = self.acquire(manifest)?;
        ExternalProcessSession::start(profile, Transport::Local(Some(lease))).await
    }
}

impl ExternalProcessSession {
    /// Only a desktop binary which implements the private SQLite entry point opts in.
    /// Never resolve a legacy downloaded SQLite executable or a program on PATH.
    #[cfg(feature = "driver-sqlite")]
    pub(crate) async fn isolated_sqlite(profile: &ConnectionProfile) -> Result<Self> {
        let mut command = driver_command(std::env::current_exe()?);
        command.arg(crate::worker::SQLITE_WORKER_ARG);
        let io = RpcIo::start(command, "SQLite")?;
        Self::start(profile, Transport::Dedicated(Box::new(io))).await
    }

    pub async fn connect(profile: &ConnectionProfile, manifest: &DriverManifest) -> Result<Self> {
        Self::start(profile, Transport::Dedicated(Box::new(RpcIo::spawn(manifest, false)?))).await
    }

    async fn start(profile: &ConnectionProfile, io: Transport) -> Result<Self> {
        let pid = match &io {
            Transport::Dedicated(io) => io.child.id().context("Missing driver process ID")?,
            Transport::Local(lease) => lease.as_ref().context("Closed SQLite session")?.pid(),
        };
        let session = Self {
            pid,
            io: Mutex::new(io),
            // Let the HTTP timeout return a normal, framed error before
            // considering the worker unresponsive and retiring the session.
            timeout: crate::session_manager::query_timeout_for(profile)
                + if profile.engine == EngineKind::S3 || profile.engine.is_service() { std::time::Duration::from_secs(2) }
                  else { std::time::Duration::ZERO },
            next_id: AtomicU64::new(1),
            engine: profile.engine.clone(),
            database: parking_lot::RwLock::new(Some(profile.database.clone())),
            login_tracker: None,
            capabilities: std::sync::OnceLock::new(),
        };

        tokio::time::timeout(
            crate::session_manager::connect_timeout_for(profile),
            session.call(DriverRpcRequest::Connect {
                profile: Box::new(profile.clone()),
            }),
        )
        .await
        .context("Driver connection timed out")??;

        Ok(session)
    }

    async fn call(&self, request: DriverRpcRequest) -> Result<DriverRpcResult> {
        let mut transport = self.io.lock().await;
        self.exchange(&mut transport, request).await
    }

    fn supports(&self, method: &str) -> bool {
        !matches!(self.engine, EngineKind::External(_))
            || self.capabilities.get().is_some_and(|names| names.iter().any(|name| name == method))
    }

    async fn exchange(&self, transport: &mut Transport, request: DriverRpcRequest) -> Result<DriverRpcResult> {
        let switching = matches!(request, DriverRpcRequest::SetActiveDatabase { .. });
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let io = match transport {
            Transport::Dedicated(io) => io,
            Transport::Local(slot) => {
                let reply = local::exchange(slot, request, self.timeout).await?;
                return self.payload(reply, switching);
            }
        };
        // Cancellation can drop a future between a write and its reply. Never
        // send a subsequent statement into a stream that is out of sync.
        if io.awaiting_reply {
            let _ = io.child.start_kill();
            bail!("Previous driver call was interrupted. Reconnect and verify any writes.");
        }
        let line = driver_plugin_sdk::encode_frame(&RpcEnvelope { id, request })
            .context("Cannot encode a driver request within 16 MiB")?;
        io.awaiting_reply = true;
        let exchange = async {
            io.stdin.write_all(&line).await?;
            drop(line);
            io.stdin.flush().await?;
            let resp_line = driver_plugin_sdk::read_frame(&mut io.stdout)
                .await?
                .context("External driver process exited unexpectedly")?;
            let resp: RpcResponse = serde_json::from_str(&resp_line)?;
            anyhow::ensure!(resp.id == id, "Unexpected driver response ID");
            Ok::<_, anyhow::Error>(resp)
        };
        let resp = match tokio::time::timeout(self.timeout, exchange).await {
            Ok(Ok(resp)) => resp,
            failed => {
                let _ = io.child.start_kill();
                let reason = match failed {
                    Ok(Err(e)) => e.to_string(),
                    _ => "Driver timed out".into(),
                };
                bail!("{reason}. Reconnect and verify any writes before retrying.");
            }
        };
        io.awaiting_reply = false;
        self.payload(resp, switching)
    }

    // Called with the transport locked so result order and context order agree.
    fn payload(&self, resp: RpcResponse, switching: bool) -> Result<DriverRpcResult> {
        // An unreported context after a switch is unknown. Do not skip
        // restoration on the assumption that the old database is still active.
        if resp.active_database.is_some() || (resp.ok && switching) {
            *self.database.write() = resp.active_database;
        }
        if let Some(capabilities) = resp.capabilities {
            let _ = self.capabilities.set(capabilities);
        }
        if !resp.ok {
            if let Some(limit) = resp.login_limit {
                if let Some(tracker) = &self.login_tracker {
                    tracker.record(limit);
                }
                return Err(anyhow::Error::new(limit).context(resp.error.unwrap_or_else(|| limit.to_string())));
            }
            bail!(
                resp.error
                    .unwrap_or_else(|| "Unknown external driver error".into())
            );
        }
        resp.result
            .context("External driver returned empty payload")
    }
}

#[async_trait]
impl DatabaseSession for ExternalProcessSession {
    async fn activity(&self) -> database_domain::SessionActivity {
        use database_domain::SessionActivity::*;
        let Ok(mut transport) = self.io.try_lock() else { return Busy };
        match &mut *transport {
            Transport::Local(None) => return Unavailable,
            Transport::Local(Some(lease)) => return if lease.closed() { Unavailable } else { Ready },
            Transport::Dedicated(io) => {
                if io.awaiting_reply || !matches!(io.child.try_wait(), Ok(None)) {
                    return Unavailable;
                }
            }
        }
        // Activity only reads local state on verified network workers.
        if matches!(self.engine, EngineKind::Sqlite | EngineKind::DuckDb | EngineKind::External(_)) {
            return Ready;
        }
        match self.exchange(&mut transport, DriverRpcRequest::Activity).await {
            Ok(DriverRpcResult::Activity(state)) => state,
            _ => Unavailable,
        }
    }

    fn terminated(&self) -> bool {
        let Ok(mut transport) = self.io.try_lock() else { return false };
        match &mut *transport {
            Transport::Local(lease) => lease.as_ref().is_none_or(|lease| lease.closed()),
            Transport::Dedicated(io) => io.awaiting_reply || matches!(io.child.try_wait(), Ok(Some(_))),
        }
    }

    fn driver_pid(&self) -> Option<u32> {
        Some(self.pid)
    }

    fn engine(&self) -> &EngineKind {
        &self.engine
    }

    fn active_database(&self) -> Option<String> {
        self.database.read().clone()
    }

    async fn set_active_database(&self, database: &str) -> Result<()> {
        anyhow::ensure!(self.supports("set_active_database"), "This driver does not advertise database switching");
        let mut transport = self.io.lock().await;
        self.exchange(&mut transport, DriverRpcRequest::SetActiveDatabase {
            database: database.into(),
        }).await?;
        Ok(())
    }

    async fn fetch_table_page_where(
        &self,
        schema: Option<&str>,
        table: &str,
        where_clause: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        let Some(filter) = where_clause.filter(|s| !s.trim().is_empty()) else {
            return self.fetch_table_page(schema, table, offset, limit).await;
        };
        anyhow::ensure!(self.supports("filtered_page"), "This driver does not advertise filtered pages");
        match self
            .call(DriverRpcRequest::FetchFilteredPage {
                schema: schema.map(str::to_owned),
                table: table.into(),
                filter: filter.into(),
                offset,
                limit,
            })
            .await?
        {
            DriverRpcResult::QueryResult(res) => Ok(res),
            _ => bail!("Unexpected response for filtered page"),
        }
    }

    async fn ping(&self) -> Result<()> {
        self.call(DriverRpcRequest::Ping).await?;
        Ok(())
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        match self.call(DriverRpcRequest::IntrospectCatalog).await? {
            DriverRpcResult::Catalog(cat) => Ok(cat),
            _ => bail!("Unexpected RPC response for IntrospectCatalog"),
        }
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        match self
            .call(DriverRpcRequest::ExecuteQuery {
                query: query.to_string(),
                max_rows,
            })
            .await?
        {
            DriverRpcResult::QueryResult(res) => Ok(res),
            _ => bail!("Unexpected RPC response for ExecuteQuery"),
        }
    }

    async fn fetch_table_page(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        match self
            .call(DriverRpcRequest::FetchTablePage {
                schema: schema.map(ToString::to_string),
                table: table.to_string(),
                offset,
                limit,
            })
            .await?
        {
            DriverRpcResult::QueryResult(res) => Ok(res),
            _ => bail!("Unexpected RPC response for FetchTablePage"),
        }
    }

    async fn explain(&self, query: &str) -> Result<String> {
        match self
            .call(DriverRpcRequest::ExplainQuery {
                query: query.to_string(),
            })
            .await?
        {
            DriverRpcResult::Text(txt) => Ok(txt),
            _ => bail!("Unexpected RPC response for ExplainQuery"),
        }
    }

    async fn get_object_ddl(
        &self,
        kind: ObjectKind,
        schema: Option<&str>,
        name: &str,
    ) -> Result<String> {
        match self
            .call(DriverRpcRequest::GetObjectDdl {
                kind: kind.as_str().to_string(),
                schema: schema.map(ToString::to_string),
                name: name.to_string(),
            })
            .await?
        {
            DriverRpcResult::Text(txt) => Ok(txt),
            _ => bail!("Unexpected RPC response for GetObjectDdl"),
        }
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        match self
            .call(DriverRpcRequest::ExecuteBatch {
                statements: statements.to_vec(),
            })
            .await?
        {
            DriverRpcResult::Affected(n) => Ok(n),
            _ => bail!("Unexpected RPC response for ExecuteBatch"),
        }
    }

    async fn close(&self) -> Result<()> {
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            self.call(DriverRpcRequest::Disconnect),
        )
        .await??;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn switch_without_reported_context_forgets_the_previous_database() {
        let session = ExternalProcessSession {
            io: Mutex::new(Transport::Local(None)),
            pid: 0,
            timeout: std::time::Duration::ZERO,
            next_id: AtomicU64::new(1),
            engine: EngineKind::External("fixture".into()),
            database: parking_lot::RwLock::new(Some("sales".into())),
            login_tracker: None,
            capabilities: Default::default(),
        };
        let mut reply = RpcResponse {
            id: 1,
            ok: true,
            result: Some(DriverRpcResult::Ack),
            active_database: None,
            login_limit: None,
            error: None,
            capabilities: None,
        };
        session.payload(reply.clone(), false).unwrap();
        assert_eq!(session.active_database().as_deref(), Some("sales"));
        session.payload(reply.clone(), true).unwrap();
        assert_eq!(session.active_database(), None);
        reply.active_database = Some("warehouse".into());
        session.payload(reply, true).unwrap();
        assert_eq!(session.active_database().as_deref(), Some("warehouse"));
    }

    #[tokio::test]
    async fn child_environment_excludes_parent_secrets() {
        // Use a subprocess to avoid changing environment variables in a parallel test.
        const MARKER: &str = "KOSH_TEST_PARENT_SECRET";
        if std::env::var_os(MARKER).is_none() {
            let status = Command::new(std::env::current_exe().unwrap())
                .arg("child_environment_excludes_parent_secrets")
                .env(MARKER, "fixture")
                .status()
                .await
                .unwrap();
            assert!(status.success());
            return;
        }
        let output = driver_command("/usr/bin/env").output().await.unwrap();
        assert!(output.status.success());
        let env = String::from_utf8_lossy(&output.stdout);
        assert!(!env.contains(MARKER));
        assert!(env.lines().any(|line| line.starts_with("PATH=")));
    }
}
