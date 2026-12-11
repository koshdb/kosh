use anyhow::Result;
use async_trait::async_trait;
use database_domain::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DatabaseInfo, GridData, QueryResult,
    SchemaInfo, TableInfo, TableKind, Value,
};
use driver_plugin_sdk::{ExternalDriver, serve_stdio};

struct SampleMemoryDriver;

#[async_trait]
impl ExternalDriver for SampleMemoryDriver {
    async fn connect(&self, _profile: ConnectionProfile) -> Result<()> {
        Ok(())
    }

    async fn ping(&self) -> Result<()> {
        Ok(())
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        Ok(CatalogSnapshot {
            server_version: "1.0.0".into(),
            server_product: "Community SDK Demo Driver".into(),
            databases: vec![DatabaseInfo {
                name: "demo".into(),
                schemas: vec![SchemaInfo {
                    name: "default".into(),
                    tables: vec![TableInfo {
                        schema: Some("default".into()),
                        name: "metrics".into(),
                        kind: TableKind::Table,
                        row_count_estimate: Some(2),
                        columns: vec![
                            ColumnInfo {
                                name: "id".into(),
                                data_type: "INTEGER".into(),
                                nullable: false,
                                default_value: None,
                                is_primary_key: true,
                                is_unique: true,
                                auto_increment: false,
                                comment: None,
                            },
                            ColumnInfo {
                                name: "metric".into(),
                                data_type: "TEXT".into(),
                                nullable: false,
                                default_value: None,
                                is_primary_key: false,
                                is_unique: false,
                                auto_increment: false,
                                comment: None,
                            },
                        ],
                        indexes: vec![],
                        foreign_keys: vec![],
                        triggers: vec![],
                        ddl: None,
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        })
    }

    async fn execute_query(&self, _query: &str, _max_rows: usize) -> Result<QueryResult> {
        let mut grid = GridData::with_capacity(2, 2);
        grid.push_row(vec![Value::I64(1), Value::Text("cpu_usage".into())]);
        grid.push_row(vec![Value::I64(2), Value::Text("mem_rss".into())]);
        Ok(QueryResult {
            columns: vec![
                ColumnMeta::simple("id", "INTEGER"),
                ColumnMeta::simple("metric", "TEXT"),
            ],
            grid,
            affected_rows: None,
            execution_time_ms: 0.4,
            total_estimated_rows: Some(2),
            page_offset: 0,
            has_more: false,
            source_table: None,
            warnings: vec![],
            messages: vec!["Served by external SDK driver".into()],
            explain_plan: None,
        })
    }

    async fn fetch_table_page(
        &self,
        _schema: Option<&str>,
        _table: &str,
        _offset: usize,
        _limit: usize,
    ) -> Result<QueryResult> {
        self.execute_query("SELECT * FROM metrics", 100).await
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    serve_stdio(SampleMemoryDriver).await
}
