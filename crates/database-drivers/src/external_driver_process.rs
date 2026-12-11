use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use database_domain::{CatalogSnapshot, ConnectionProfile, EngineKind, QueryResult};
use driver_plugin_sdk::{
    DriverManifest, DriverRpcRequest, DriverRpcResult, RpcEnvelope, RpcResponse,
};

use crate::session_manager::{DatabaseSession, ObjectKind};

struct RpcIo {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

/// Hosts a community-authored native database driver binary via stdio JSON-RPC 2.0.
pub struct ExternalProcessSession {
    io: Mutex<RpcIo>,
    next_id: AtomicU64,
    engine: EngineKind,
}

impl ExternalProcessSession {
    pub async fn connect(profile: &ConnectionProfile, manifest: &DriverManifest) -> Result<Self> {
        let mut cmd = Command::new(&manifest.executable);
        cmd.args(&manifest.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x0800_0000);

        let mut child = cmd.spawn().with_context(|| {
            format!(
                "Failed spawning external driver '{}' ({})",
                manifest.name, manifest.executable
            )
        })?;

        let stdin = child.stdin.take().context("Missing external driver stdin")?;
        let stdout = BufReader::new(
            child
                .stdout
                .take()
                .context("Missing external driver stdout")?,
        );

        let session = Self {
            io: Mutex::new(RpcIo {
                _child: child,
                stdin,
                stdout,
            }),
            next_id: AtomicU64::new(1),
            engine: EngineKind::External(manifest.id.clone()),
        };

        session
            .call(DriverRpcRequest::Connect {
                profile: Box::new(profile.clone()),
            })
            .await?;

        Ok(session)
    }

    async fn call(&self, request: DriverRpcRequest) -> Result<DriverRpcResult> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let env = RpcEnvelope { id, request };
        let line = serde_json::to_string(&env)? + "\n";

        let mut io = self.io.lock().await;
        io.stdin.write_all(line.as_bytes()).await?;
        io.stdin.flush().await?;

        let mut resp_line = String::new();
        let bytes = io.stdout.read_line(&mut resp_line).await?;
        if bytes == 0 {
            bail!("External driver process exited unexpectedly");
        }
        let resp: RpcResponse = serde_json::from_str(&resp_line)?;
        if !resp.ok {
            bail!(resp.error.unwrap_or_else(|| "Unknown external driver error".into()));
        }
        resp.result.context("External driver returned empty payload")
    }
}

#[async_trait]
impl DatabaseSession for ExternalProcessSession {
    fn engine(&self) -> &EngineKind {
        &self.engine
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
        let _ = self.call(DriverRpcRequest::Disconnect).await;
        Ok(())
    }
}
