//! Share the desktop RPC protocol with independently built engine adapters.
use crate::{DatabaseSession, ObjectKind};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use database_domain::{CatalogSnapshot, ConnectionProfile, QueryResult};
use driver_plugin_sdk::{ExternalDriver, serve_stdio};
use futures::future::BoxFuture;
use std::sync::{Arc, OnceLock};

mod local;

/// Open one session for a profile. Reject unrelated engine kinds before connecting.
pub type Connector = fn(&ConnectionProfile) -> BoxFuture<'_, Result<Arc<dyn DatabaseSession>>>;

struct Driver {
    session: OnceLock<Arc<dyn DatabaseSession>>,
    connect: Connector,
}

impl Driver {
    fn new(connect: Connector) -> Self {
        Self {
            session: OnceLock::new(),
            connect,
        }
    }

    fn session(&self) -> Result<&dyn DatabaseSession> {
        self.session.get().map(Arc::as_ref).context("Connect first")
    }
}

#[async_trait]
impl ExternalDriver for Driver {
    fn active_database(&self) -> Option<String> {
        self.session.get()?.active_database()
    }
    fn capabilities(&self) -> &'static [&'static str] {
        &["set_active_database", "filtered_page"]
    }

    async fn connect(&self, profile: ConnectionProfile) -> Result<()> {
        anyhow::ensure!(self.session.get().is_none(), "Already connected");
        let session = (self.connect)(&profile).await?;
        self.session
            .set(session)
            .map_err(|_| anyhow::anyhow!("Already connected"))
    }
    async fn activity(&self) -> database_domain::SessionActivity {
        match self.session() {
            Ok(session) => session.activity().await,
            Err(_) => database_domain::SessionActivity::Unavailable,
        }
    }
    async fn ping(&self) -> Result<()> {
        self.session()?.ping().await
    }
    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        self.session()?.introspect_catalog().await
    }
    async fn execute_query(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        self.session()?.execute(query, max_rows).await
    }
    async fn fetch_table_page(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        self.session()?
            .fetch_table_page(schema, table, offset, limit)
            .await
    }
    async fn fetch_filtered_page(
        &self,
        schema: Option<&str>,
        table: &str,
        filter: &str,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        self.session()?
            .fetch_table_page_where(schema, table, Some(filter), offset, limit)
            .await
    }
    async fn set_active_database(&self, database: &str) -> Result<()> {
        self.session()?.set_active_database(database).await
    }
    async fn explain_query(&self, query: &str) -> Result<String> {
        self.session()?.explain(query).await
    }
    async fn get_object_ddl(&self, kind: &str, schema: Option<&str>, name: &str) -> Result<String> {
        let kind = match kind {
            "table" => ObjectKind::Table,
            "view" => ObjectKind::View,
            "routine" => ObjectKind::Routine,
            "trigger" => ObjectKind::Trigger,
            "index" => ObjectKind::Index,
            _ => bail!("Unknown object type"),
        };
        self.session()?.get_object_ddl(kind, schema, name).await
    }
    async fn execute_batch(&self, statements: &[String]) -> Result<u64> {
        self.session()?.execute_batch_statements(statements).await
    }
    async fn disconnect(&self) -> Result<()> {
        self.session()?.close().await
    }
}

/// Serve a driver over stdin and stdout. Only the packaged SQLite worker
/// provides a second connector for isolated local handles on a shared pipe.
pub async fn serve(connect: Connector, local_sqlite: Option<Connector>) -> Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--local-sqlite")) {
        return local::serve(local_sqlite.context("Local SQLite mode is unavailable")?).await;
    }
    serve_stdio(Driver::new(connect)).await
}
