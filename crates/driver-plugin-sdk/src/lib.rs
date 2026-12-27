use anyhow::{Context, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use database_domain::{CatalogSnapshot, ConnectionProfile, QueryResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub default_port: Option<u16>,
    pub executable: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_true")]
    pub supports_sql: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum DriverRpcRequest {
    Connect {
        profile: Box<ConnectionProfile>,
    },
    Ping,
    Activity,
    SetActiveDatabase { database: String },
    FetchFilteredPage { schema: Option<String>, table: String, filter: String, offset: usize, limit: usize },
    IntrospectCatalog,
    ExecuteQuery {
        query: String,
        max_rows: usize,
    },
    FetchTablePage {
        schema: Option<String>,
        table: String,
        offset: usize,
        limit: usize,
    },
    ExplainQuery {
        query: String,
    },
    GetObjectDdl {
        kind: String,
        schema: Option<String>,
        name: String,
    },
    ExecuteBatch {
        statements: Vec<String>,
    },
    Disconnect,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcEnvelope {
    pub id: u64,
    #[serde(flatten)]
    pub request: DriverRpcRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload")]
pub enum DriverRpcResult {
    Ack,
    Activity(database_domain::SessionActivity),
    Catalog(CatalogSnapshot),
    QueryResult(QueryResult),
    Text(String),
    Affected(u64),
}

/// An admission refusal survives the short-lived login worker. It carries
/// only the scope and server code, never the URI, user or original message.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoginLimit {
    ServerFull,
    AccountFull,
    AccountQuota,
}

impl std::fmt::Display for LoginLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::ServerFull => "MySQL server is full (1040)",
            Self::AccountFull => "MySQL account has reached its connection limit (1203)",
            Self::AccountQuota => "MySQL account has reached its connection limit (1226)",
        })
    }
}

impl std::error::Error for LoginLimit {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub id: u64,
    pub ok: bool,
    pub result: Option<DriverRpcResult>,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_limit: Option<LoginLimit>,
    /// Effective context after this call. Missing on older drivers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_database: Option<String>,
    /// Optional RPCs supported by this process. Advertised only at login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<String>>,
}

/// Trait implemented by community-authored database drivers compiled with `driver-plugin-sdk`.
#[async_trait]
pub trait ExternalDriver: Send + Sync {
    async fn connect(&self, profile: ConnectionProfile) -> Result<()>;
    fn active_database(&self) -> Option<String> {
        None
    }
    fn capabilities(&self) -> &'static [&'static str] {
        &[]
    }
    async fn ping(&self) -> Result<()>;
    async fn activity(&self) -> database_domain::SessionActivity {
        database_domain::SessionActivity::Ready
    }
    async fn introspect_catalog(&self) -> Result<CatalogSnapshot>;
    async fn execute_query(&self, query: &str, max_rows: usize) -> Result<QueryResult>;
    async fn fetch_table_page(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult>;
    async fn set_active_database(&self, _database: &str) -> Result<()> {
        anyhow::bail!("This driver does not support switching databases")
    }
    async fn fetch_filtered_page(&self, _schema: Option<&str>, _table: &str, _filter: &str, _offset: usize, _limit: usize) -> Result<QueryResult> {
        anyhow::bail!("This driver does not support filtered pages")
    }
    async fn explain_query(&self, _query: &str) -> Result<String> {
        Ok("EXPLAIN not implemented by this driver".to_string())
    }
    async fn get_object_ddl(
        &self,
        _kind: &str,
        _schema: Option<&str>,
        name: &str,
    ) -> Result<String> {
        Ok(format!("-- DDL unavailable for {name}"))
    }
    async fn execute_batch(&self, statements: &[String]) -> Result<u64> {
        let mut total = 0u64;
        for stmt in statements {
            let res = self.execute_query(stmt, 1).await?;
            total += res.affected_rows.unwrap_or(1);
        }
        Ok(total)
    }
    async fn disconnect(&self) -> Result<()> {
        Ok(())
    }
}

pub const MAX_FRAME: u64 = 16 * 1024 * 1024;

// Reject oversized frames during serialization, before writing anything to the
// pipe. Escaped strings and binary values can be much bigger than the source.
struct FrameWriter {
    data: Vec<u8>,
    limit: usize,
}

impl std::io::Write for FrameWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.data.len()) {
            return Err(std::io::Error::other("Driver message exceeds the frame limit"));
        }
        self.data.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn encode_frame(message: &impl Serialize) -> Result<Vec<u8>> {
    let mut frame = FrameWriter { data: Vec::new(), limit: MAX_FRAME as usize - 1 };
    serde_json::to_writer(&mut frame, message)?;
    frame.data.push(b'\n');
    Ok(frame.data)
}

pub async fn read_frame(reader: &mut (impl tokio::io::AsyncBufRead + Unpin)) -> Result<Option<String>> {
    use tokio::io::AsyncReadExt;
    let mut line = String::new();
    if reader.take(MAX_FRAME).read_line(&mut line).await? == 0 {
        return Ok(None);
    }
    anyhow::ensure!(line.ends_with('\n'), "Truncated driver message or response larger than 16 MiB");
    Ok(Some(line))
}

/// Serves an `ExternalDriver` over newline-delimited JSON-RPC on stdin/stdout.
pub async fn serve_stdio<D: ExternalDriver>(driver: D) -> Result<()> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin);

    while let Some(line) = read_frame(&mut lines).await.context("Failed reading stdin")? {
        if line.trim().is_empty() {
            continue;
        }
        let envelope: RpcEnvelope = match serde_json::from_str(&line) {
            Ok(env) => env,
            Err(err) => {
                let resp = RpcResponse {
                    id: 0,
                    active_database: None,
                    capabilities: None,
                    ok: false,
                    result: None,
                    login_limit: None,
                    error: Some(format!("Invalid RPC envelope: {err}")),
                };
                let encoded = encode_frame(&resp)?;
                stdout.write_all(&encoded).await?;
                stdout.flush().await?;
                continue;
            }
        };

        drop(line);
        let should_exit = matches!(envelope.request, DriverRpcRequest::Disconnect);
        let encoded = encode_reply(&driver, envelope).await?;
        stdout.write_all(&encoded).await?;
        stdout.flush().await?;

        if should_exit {
            break;
        }
    }
    Ok(())
}

/// Dispatch one complete request and bound its reply before touching the pipe.
pub async fn encode_reply<D: ExternalDriver>(driver: &D, envelope: RpcEnvelope) -> Result<Vec<u8>> {
    let login = matches!(envelope.request, DriverRpcRequest::Connect { .. });
    let outcome = dispatch(driver, envelope.request).await;
    let resp = match outcome {
        Ok(payload) => RpcResponse {
            id: envelope.id,
            ok: true,
            active_database: driver.active_database(),
            capabilities: login.then(|| driver.capabilities().iter().map(|s| s.to_string()).collect()),
            result: Some(payload),
            login_limit: None,
            error: None,
        },
        Err(err) => RpcResponse {
            id: envelope.id,
            active_database: driver.active_database(),
            capabilities: None,
            ok: false,
            result: None,
            // An operation can reconnect after idle release. Only a typed login
            // error carries a hold, never a SQL error with similar wording.
            login_limit: err.downcast_ref::<LoginLimit>().copied(),
            error: Some(format!("{err:#}")),
        },
    };

    let encoded = encode_frame(&resp).or_else(|_| encode_frame(&RpcResponse {
        id: resp.id, ok: false, result: None,
        active_database: resp.active_database.clone(),
        capabilities: None,
        login_limit: None,
        error: Some("Cannot encode result within 16 MiB. Select fewer rows or columns. Check transaction state before retrying.".into()),
    }))?;
    drop(resp);
    Ok(encoded)
}

async fn dispatch<D: ExternalDriver>(driver: &D, req: DriverRpcRequest) -> Result<DriverRpcResult> {
    match req {
        DriverRpcRequest::Connect { profile } => {
            driver.connect(*profile).await?;
            Ok(DriverRpcResult::Ack)
        }
        DriverRpcRequest::SetActiveDatabase { database } => {
            driver.set_active_database(&database).await?;
            Ok(DriverRpcResult::Ack)
        }
        DriverRpcRequest::FetchFilteredPage { schema, table, filter, offset, limit } => {
            Ok(DriverRpcResult::QueryResult(driver.fetch_filtered_page(schema.as_deref(), &table, &filter, offset, limit).await?))
        }
        DriverRpcRequest::Activity => Ok(DriverRpcResult::Activity(driver.activity().await)),
        DriverRpcRequest::Ping => {
            driver.ping().await?;
            Ok(DriverRpcResult::Ack)
        }
        DriverRpcRequest::IntrospectCatalog => {
            Ok(DriverRpcResult::Catalog(driver.introspect_catalog().await?))
        }
        DriverRpcRequest::ExecuteQuery { query, max_rows } => Ok(DriverRpcResult::QueryResult(
            driver.execute_query(&query, max_rows).await?,
        )),
        DriverRpcRequest::FetchTablePage {
            schema,
            table,
            offset,
            limit,
        } => Ok(DriverRpcResult::QueryResult(
            driver
                .fetch_table_page(schema.as_deref(), &table, offset, limit)
                .await?,
        )),
        DriverRpcRequest::ExplainQuery { query } => {
            Ok(DriverRpcResult::Text(driver.explain_query(&query).await?))
        }
        DriverRpcRequest::GetObjectDdl { kind, schema, name } => Ok(DriverRpcResult::Text(
            driver
                .get_object_ddl(&kind, schema.as_deref(), &name)
                .await?,
        )),
        DriverRpcRequest::ExecuteBatch { statements } => {
            Ok(DriverRpcResult::Affected(driver.execute_batch(&statements).await?))
        }
        DriverRpcRequest::Disconnect => {
            driver.disconnect().await?;
            Ok(DriverRpcResult::Ack)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use database_domain::{ColumnMeta, EngineKind, GridData, Value};

    struct TestDriver;

    #[test]
    fn frame_limit_includes_json_escapes() {
        let mut frame = FrameWriter { data: Vec::new(), limit: 8 };
        assert!(serde_json::to_writer(&mut frame, "\n\n\n\n").is_err());
        assert!(frame.data.len() <= frame.limit);
        assert_eq!(encode_frame(&"line\n").unwrap(), b"\"line\\n\"\n");
    }

    #[tokio::test]
    async fn accepts_exactly_one_complete_frame() {
        let mut input = &b"{}\ntruncated"[..];
        assert_eq!(read_frame(&mut input).await.unwrap().as_deref(), Some("{}\n"));
        assert!(read_frame(&mut input).await.is_err());
    }

    #[async_trait]
    impl ExternalDriver for TestDriver {
        fn active_database(&self) -> Option<String> {
            Some("inventory".into())
        }
        fn capabilities(&self) -> &'static [&'static str] {
            &["filtered_page"]
        }
        async fn connect(&self, _profile: ConnectionProfile) -> Result<()> {
            Ok(())
        }
        async fn ping(&self) -> Result<()> {
            Ok(())
        }
        async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
            Ok(CatalogSnapshot::default())
        }
        async fn execute_query(&self, query: &str, _max_rows: usize) -> Result<QueryResult> {
            if query == "resume" {
                return Err(LoginLimit::AccountFull.into());
            }
            let mut grid = GridData::with_capacity(1, 1);
            grid.push_row(vec![Value::Text(query.into())]);
            Ok(QueryResult {
                columns: vec![ColumnMeta::simple("echo", "TEXT")],
                grid,
                ..QueryResult::empty()
            })
        }
        async fn fetch_table_page(
            &self,
            _schema: Option<&str>,
            table: &str,
            _offset: usize,
            _limit: usize,
        ) -> Result<QueryResult> {
            self.execute_query(table, 10).await
        }
    }

    #[tokio::test]
    async fn optional_metadata_preserves_old_frames_and_reports_context_on_failure() -> Result<()> {
        let old: RpcResponse = serde_json::from_str(r#"{"id":1,"ok":false,"error":"denied"}"#)?;
        assert!(old.active_database.is_none() && old.capabilities.is_none());
        let login = RpcEnvelope {
            id: 2,
            request: DriverRpcRequest::Connect {
                profile: Box::new(ConnectionProfile::new("test", EngineKind::External("fixture".into()))),
            },
        };
        let connected: RpcResponse = serde_json::from_slice(&encode_reply(&TestDriver, login).await?)?;
        assert!(connected.ok);
        assert_eq!(connected.capabilities.unwrap(), ["filtered_page"]);
        let switch = RpcEnvelope {
            id: 3,
            request: DriverRpcRequest::SetActiveDatabase { database: "missing".into() },
        };
        let failed: RpcResponse = serde_json::from_slice(&encode_reply(&TestDriver, switch).await?)?;
        assert!(!failed.ok);
        assert_eq!(failed.active_database.as_deref(), Some("inventory"));
        assert!(failed.capabilities.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn resume_failure_preserves_the_typed_login_limit() -> Result<()> {
        let frame = RpcEnvelope {
            id: 18,
            request: DriverRpcRequest::ExecuteQuery { query: "resume".into(), max_rows: 1 },
        };
        let reply: RpcResponse = serde_json::from_slice(&encode_reply(&TestDriver, frame).await?)?;
        assert!(!reply.ok);
        assert!(matches!(reply.login_limit, Some(LoginLimit::AccountFull)));
        Ok(())
    }

    #[tokio::test]
    async fn rpc_envelope_roundtrip_and_dispatch() {
        let env = RpcEnvelope {
            id: 7,
            request: DriverRpcRequest::Connect {
                profile: Box::new(ConnectionProfile::new("Ext", EngineKind::External("custom".into()))),
            },
        };
        let raw = serde_json::to_string(&env).expect("serialize");
        let parsed: RpcEnvelope = serde_json::from_str(&raw).expect("deserialize");
        let res = dispatch(&TestDriver, parsed.request).await.expect("dispatch");
        assert!(matches!(res, DriverRpcResult::Ack));

        let qres = dispatch(
            &TestDriver,
            DriverRpcRequest::ExecuteQuery {
                query: "SELECT 42".into(),
                max_rows: 10,
            },
        )
        .await
        .expect("query");
        match qres {
            DriverRpcResult::QueryResult(qr) => {
                assert_eq!(qr.grid.get(0, 0), Some(&Value::Text("SELECT 42".into())));
            }
            _ => panic!("expected QueryResult"),
        }
    }
}
