//! One short-lived process per connected profile. No listeners, pool or disk protocol.
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use database_domain::{CatalogSnapshot, ConnectionProfile, QueryResult};
use database_drivers::{DatabaseSession, ObjectKind, session_manager::open_native_session};
use driver_plugin_sdk::{ExternalDriver, serve_stdio};
use std::sync::{Arc, OnceLock};

#[derive(Default)]
struct Driver(OnceLock<Arc<dyn DatabaseSession>>);

impl Driver {
    fn session(&self) -> Result<&dyn DatabaseSession> {
        self.0.get().map(Arc::as_ref).context("Connect first")
    }
}

#[async_trait]
impl ExternalDriver for Driver {
    async fn connect(&self, profile: ConnectionProfile) -> Result<()> {
        anyhow::ensure!(self.0.get().is_none(), "Already connected");
        let session = open_native_session(&profile).await?;
        self.0
            .set(session)
            .map_err(|_| anyhow::anyhow!("Already connected"))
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

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    serve_stdio(Driver::default()).await
}
