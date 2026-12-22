use anyhow::{Context, Result};
use async_trait::async_trait;
use clickhouse::{Client, Row};
use compact_str::ToCompactString;
use database_domain::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DatabaseInfo, EngineKind, GridData,
    QueryResult, SchemaInfo, TableInfo, TableKind, TableRef, Value,
};
use parking_lot::RwLock;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::session_manager::{
    DatabaseSession, ObjectKind, connect_timeout_for, ensure_tls_crypto_provider,
    query_timeout_for, split_sql_statements,
};

pub struct ClickHouseSession {
    client: RwLock<Client>,
    engine: EngineKind,
    database: RwLock<String>,
    read_only: bool,
    query_timeout: Duration,
}

#[derive(Debug, Row, Deserialize)]
struct ChTableRow {
    database: String,
    name: String,
    engine: String,
    total_rows: Option<u64>,
}

#[derive(Debug, Row, Deserialize)]
struct ChColumnRow {
    database: String,
    table: String,
    name: String,
    #[serde(rename = "type")]
    col_type: String,
    is_in_primary_key: u8,
}

impl ClickHouseSession {
    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        ensure_tls_crypto_provider();
        let conn_timeout = connect_timeout_for(profile);
        let query_timeout = query_timeout_for(profile);
        let url = if let Some(uri) = &profile.uri
            && !uri.is_empty()
        {
            uri.clone()
        } else {
            let scheme = if profile.tls_mode.requires_tls() {
                "https"
            } else {
                "http"
            };
            format!("{scheme}://{}:{}", profile.host, profile.effective_port())
        };

        anyhow::ensure!(
            !profile.tls_mode.requires_tls() || url.starts_with("https://"),
            "This ClickHouse profile requires an https:// URL"
        );
        let mut client = Client::default()
            .with_url(url)
            .with_setting("max_execution_time", query_timeout.as_secs().to_string());
        if !profile.username.is_empty() {
            client = client.with_user(&profile.username);
        }
        if !profile.password.is_empty() {
            client = client.with_password(&profile.password);
        }
        if !profile.database.is_empty() {
            client = client.with_database(&profile.database);
        }

        let _version: String =
            tokio::time::timeout(conn_timeout, client.query("SELECT version()").fetch_one())
                .await
                .context("ClickHouse connection timed out")?
                .context("Failed connecting to ClickHouse HTTP interface")?;

        Ok(Self {
            client: RwLock::new(client),
            engine: EngineKind::ClickHouse,
            database: RwLock::new(if profile.database.trim().is_empty() {
                "default".to_string()
            } else {
                profile.database.trim().to_string()
            }),
            read_only: profile.read_only,
            query_timeout,
        })
    }

    fn current_client(&self) -> Client {
        self.client.read().clone()
    }
}

#[async_trait]
impl DatabaseSession for ClickHouseSession {
    fn engine(&self) -> &EngineKind {
        &self.engine
    }

    fn active_database(&self) -> Option<String> {
        Some(self.database.read().clone())
    }

    async fn set_active_database(&self, database: &str) -> Result<()> {
        let trimmed = database.trim();
        if !trimmed.is_empty() {
            *self.database.write() = trimmed.to_string();
            let updated = self.client.read().clone().with_database(trimmed);
            *self.client.write() = updated;
        }
        Ok(())
    }

    async fn ping(&self) -> Result<()> {
        let _: u8 = self.current_client().query("SELECT 1").fetch_one().await?;
        Ok(())
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        let client = self.current_client();
        let version: String = client
            .query("SELECT version()")
            .fetch_one()
            .await
            .unwrap_or_else(|_| "ClickHouse".to_string());

        let tables: Vec<ChTableRow> = client
            .query(
                "SELECT database, name, engine, total_rows
                 FROM system.tables
                 WHERE database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema')
                 ORDER BY database, name",
            )
            .fetch_all()
            .await
            .unwrap_or_default();

        let cols: Vec<ChColumnRow> = client
            .query(
                "SELECT database, table, name, type, is_in_primary_key
                 FROM system.columns
                 WHERE database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema')
                 ORDER BY database, table, position",
            )
            .fetch_all()
            .await
            .unwrap_or_default();

        let mut cols_map: BTreeMap<(String, String), Vec<ColumnInfo>> = BTreeMap::new();
        for c in cols {
            cols_map
                .entry((c.database, c.table))
                .or_default()
                .push(ColumnInfo {
                    name: c.name,
                    data_type: c.col_type,
                    nullable: false,
                    default_value: None,
                    is_primary_key: c.is_in_primary_key != 0,
                    is_unique: false,
                    auto_increment: false,
                    comment: None,
                });
        }

        let mut dbs: BTreeMap<String, SchemaInfo> = BTreeMap::new();
        for t in tables {
            let entry = dbs.entry(t.database.clone()).or_insert_with(|| SchemaInfo {
                name: t.database.clone(),
                ..Default::default()
            });
            let is_view = t.engine.to_ascii_lowercase().contains("view");
            let info = TableInfo {
                schema: Some(t.database.clone()),
                name: t.name.clone(),
                kind: if is_view {
                    TableKind::View
                } else {
                    TableKind::Table
                },
                row_count_estimate: t.total_rows,
                columns: cols_map.remove(&(t.database, t.name)).unwrap_or_default(),
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
                triggers: Vec::new(),
                ddl: None,
            };
            if is_view {
                entry.views.push(info);
            } else {
                entry.tables.push(info);
            }
        }

        Ok(CatalogSnapshot {
            server_version: version,
            server_product: "ClickHouse".to_string(),
            databases: dbs
                .into_iter()
                .map(|(name, schema)| DatabaseInfo {
                    name,
                    schemas: vec![schema],
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        let statements = split_sql_statements(query);
        if statements.is_empty() {
            return Ok(QueryResult::empty());
        }
        let mut last_result: Option<QueryResult> = None;
        for stmt in &statements {
            let started = Instant::now();
            let trimmed = stmt.trim();
            if self.read_only
                && !matches!(
                    trimmed
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .to_ascii_uppercase()
                        .as_str(),
                    "SELECT" | "WITH" | "SHOW" | "DESCRIBE" | "EXPLAIN" | "USE"
                )
            {
                anyhow::bail!("Connection is in Read-Only mode.");
            }

            let head = trimmed
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_uppercase();
            if head == "USE"
                && let Some((_, db_arg)) = trimmed.split_once(char::is_whitespace)
            {
                let clean_db = db_arg.trim().trim_matches(['`', '"']);
                self.set_active_database(clean_db).await?;
                last_result = Some(QueryResult::command_ok(
                    0,
                    started.elapsed().as_secs_f64() * 1000.0,
                    format!("Switched ClickHouse database to `{clean_db}`"),
                ));
                continue;
            }

            let client = self.current_client();
            if !matches!(
                head.as_str(),
                "SELECT" | "WITH" | "SHOW" | "DESCRIBE" | "EXPLAIN"
            ) {
                client.query(trimmed).execute().await?;
                last_result = Some(QueryResult::command_ok(
                    0,
                    started.elapsed().as_secs_f64() * 1000.0,
                    "ClickHouse statement executed",
                ));
                continue;
            }

            // Consume complete HTTP chunks. An AsyncRead adapter may return
            // Pending between the JSON header and data in a single read.
            // The HTTP setting caps the final result after aggregation and
            // respects a smaller SQL LIMIT. One lookahead row drives has_more.
            let mut reader = client
                .query(trimmed)
                .with_setting("limit", max_rows.saturating_add(1).to_string())
                .fetch_bytes("JSONCompactEachRowWithNamesAndTypes")?;
            let mut preview = JsonPreview::default();
            tokio::time::timeout(self.query_timeout, async {
                while let Some(chunk) = reader.next().await? {
                    preview.feed(&chunk, max_rows)?;
                }
                anyhow::Ok(())
            })
            .await
            .context("ClickHouse response body read timed out")??;
            preview.finish(max_rows)?;
            let JsonPreview {
                columns,
                grid,
                more,
                truncated,
                budget,
                ..
            } = preview;
            let partial = truncated || budget.full();
            last_result = Some(QueryResult {
                columns,
                grid,
                affected_rows: None,
                execution_time_ms: started.elapsed().as_secs_f64() * 1000.0,
                total_estimated_rows: None,
                page_offset: 0,
                has_more: more && !partial,
                source_table: None,
                warnings: if partial {
                    vec![database_domain::PREVIEW_NOTICE.into()]
                } else {
                    Vec::new()
                },
                messages: Vec::new(),
                explain_plan: None,
            });
        }
        Ok(last_result.unwrap_or_else(QueryResult::empty))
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
        let active_db = self.database.read().clone();
        let db = schema.unwrap_or(&active_db).to_string();
        if let Some(s) = schema
            && !s.trim().is_empty()
        {
            self.set_active_database(s).await?;
        }
        let sql = crate::session_manager::format_sql_table_page_query(
            &self.engine,
            Some(&db),
            table,
            where_clause,
            offset,
            limit,
        );
        let mut res = self.execute(&sql, limit.max(1)).await?;
        res.page_offset = offset;
        res.source_table = Some(TableRef::new(Some(db), table));
        Ok(res)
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
            format!("EXPLAIN {clean}")
        };
        let res = self.execute(&sql, 200).await?;
        Ok(res.to_markdown())
    }

    async fn get_object_ddl(
        &self,
        _kind: ObjectKind,
        schema: Option<&str>,
        name: &str,
    ) -> Result<String> {
        let target = self.engine.quote_table_ref(schema, name);
        let ddl: String = self
            .current_client()
            .query(&format!("SHOW CREATE TABLE {target}"))
            .fetch_one()
            .await?;
        Ok(ddl)
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        if self.read_only {
            anyhow::bail!("Connection is in Read-Only mode.");
        }
        let client = self.current_client();
        for s in statements {
            client.query(s).execute().await?;
        }
        Ok(statements.len() as u64)
    }

    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

// The first two JSON lines describe column names and types. Decode one
// complete row at a time, even when an HTTP chunk splits a UTF-8 sequence.
#[derive(Default)]
struct JsonPreview {
    line: Vec<u8>,
    names: Option<Vec<String>>,
    columns: Vec<ColumnMeta>,
    grid: GridData,
    budget: database_domain::PreviewBudget,
    truncated: bool,
    more: bool,
}

impl JsonPreview {
    fn feed(&mut self, bytes: &[u8], max_rows: usize) -> Result<()> {
        for part in bytes.split_inclusive(|&b| b == b'\n') {
            if self.truncated || self.budget.full() || self.more {
                return Ok(());
            }
            if part.len() > database_domain::PREVIEW_BYTES - self.line.len() {
                anyhow::ensure!(
                    !self.columns.is_empty(),
                    "ClickHouse column metadata exceeds 4 MiB"
                );
                self.truncated = true;
                self.line.clear();
                return Ok(());
            }
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                self.row(max_rows)?;
            }
        }
        Ok(())
    }

    fn row(&mut self, max_rows: usize) -> Result<()> {
        if self.line.iter().all(u8::is_ascii_whitespace) {
            self.line.clear();
            return Ok(());
        }
        if let Some(names) = self.names.take() {
            let types: Vec<String> = serde_json::from_slice(&self.line)?;
            anyhow::ensure!(
                types.len() == names.len() && !names.is_empty(),
                "Invalid ClickHouse headers"
            );
            self.columns = names
                .into_iter()
                .zip(types)
                .map(|(name, ty)| ColumnMeta::simple(&name, &ty))
                .collect();
            self.grid = GridData::new(self.columns.len());
        } else if self.columns.is_empty() {
            self.names = Some(serde_json::from_slice(&self.line)?);
        } else if self.grid.row_count >= max_rows {
            self.more = true;
        } else {
            let values: Vec<serde_json::Value> = serde_json::from_slice(&self.line)?;
            anyhow::ensure!(
                values.len() == self.columns.len(),
                "Unexpected ClickHouse row width"
            );
            let row = values
                .iter()
                .zip(&self.columns)
                .map(|(value, col)| json_to_value_typed(value, &col.data_type))
                .collect();
            self.budget.push(&mut self.grid, row);
        }
        self.line.clear();
        Ok(())
    }

    fn finish(&mut self, max_rows: usize) -> Result<()> {
        if !self.line.is_empty() {
            self.row(max_rows)?;
        }
        anyhow::ensure!(
            !self.columns.is_empty(),
            "Missing ClickHouse column headers"
        );
        Ok(())
    }
}

fn json_to_value_typed(v: &serde_json::Value, ch_type: &str) -> Value {
    let lower = ch_type.to_ascii_lowercase();
    match v {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::I64(i)
            } else if let Some(f) = n.as_f64() {
                Value::F64(f)
            } else {
                Value::Decimal(n.to_string().to_compact_string())
            }
        }
        serde_json::Value::String(s) => {
            if lower.contains("date") || lower.contains("time") {
                Value::DateTime(s.to_compact_string())
            } else if lower.contains("uuid") {
                if let Ok(u) = uuid::Uuid::parse_str(s.trim()) {
                    return Value::Uuid(*u.as_bytes());
                }
                Value::Text(s.to_compact_string())
            } else if lower.contains("int64")
                || lower.contains("uint64")
                || lower.contains("int128")
                || lower.contains("int256")
            {
                if let Ok(i) = s.trim().parse::<i64>() {
                    Value::I64(i)
                } else {
                    Value::Decimal(s.to_compact_string())
                }
            } else if lower.contains("decimal") {
                Value::Decimal(s.to_compact_string())
            } else if (lower.contains("json") || s.trim_start().starts_with('{'))
                && serde_json::from_str::<serde_json::Value>(s).is_ok()
            {
                Value::Json(std::sync::Arc::from(s.as_str()))
            } else {
                Value::Text(s.to_compact_string())
            }
        }
        serde_json::Value::Array(arr) => {
            if lower == "point"
                && arr.len() == 2
                && let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64())
            {
                return Value::Text(format!("POINT({x} {y})").to_compact_string());
            }
            Value::Json(std::sync::Arc::from(
                serde_json::Value::Array(arr.clone()).to_string(),
            ))
        }
        other => Value::Json(std::sync::Arc::from(other.to_string())),
    }
}

#[cfg(test)]
mod transport_tests {
    use super::*;

    #[tokio::test]
    async fn strict_transport_rejects_http_before_connecting() {
        let mut profile = ConnectionProfile::new("fixture", EngineKind::ClickHouse);
        profile.tls_mode = database_domain::TlsMode::Require;
        profile.uri = Some("http://127.0.0.1:1".into());
        let err = ClickHouseSession::connect(&profile)
            .await
            .err()
            .expect("HTTP rejected");
        assert!(err.to_string().contains("requires"));
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    #[test]
    fn split_rows_retain_the_prefix_and_stop_at_the_first_oversized_value() -> Result<()> {
        let mut preview = JsonPreview::default();
        let input = "[\"name\"]\n[\"String\"]\n[\"café\"]\n";
        for byte in input.as_bytes() {
            preview.feed(std::slice::from_ref(byte), 20)?;
        }
        for _ in 0..65 {
            preview.feed(&[b'x'; 65536], 20)?;
        }
        preview.feed(b"\n[\"tail\"]\n", 20)?;
        preview.finish(20)?;
        assert!(preview.truncated);
        assert_eq!(preview.grid.row_count, 1);
        assert!(preview.grid.approx_mem_bytes() <= database_domain::PREVIEW_BYTES);
        Ok(())
    }
}
