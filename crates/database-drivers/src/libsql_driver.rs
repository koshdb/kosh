use anyhow::{Context, Result};
use async_trait::async_trait;
use compact_str::ToCompactString;
mod stream;
use database_domain::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DatabaseInfo, EngineKind, GridData,
    QueryResult, SchemaInfo, TableInfo, TableKind, TableRef, Value,
};
use libsql_hrana::proto::{
    self, CursorEntry, Stmt, StreamRequest, StreamResponse, Value as LibSqlValue,
};
use std::sync::Arc;
use std::time::Instant;
use stream::Stream;
use tokio::sync::Mutex;

use crate::session_manager::{DatabaseSession, ObjectKind, ensure_tls_crypto_provider};

pub struct LibSqlSession {
    stream: Mutex<Option<Stream>>,
    engine: EngineKind,
    read_only: bool,
}

impl LibSqlSession {
    pub fn remote_target(profile: &ConnectionProfile) -> Option<String> {
        profile
            .uri
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| profile.file_path.clone())
            .filter(|target| {
                target.starts_with("libsql://")
                    || target.starts_with("https://")
                    || target.starts_with("http://")
            })
    }

    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        ensure_tls_crypto_provider();
        let target = Self::remote_target(profile).context(
            "Remote libSQL / Turso connections require a libsql://, https://, or http:// URL",
        )?;
        anyhow::ensure!(
            !profile.tls_mode.requires_tls() || !target.starts_with("http://"),
            "This libSQL profile requires an https:// or libsql:// URL"
        );
        let stream = Stream::new(profile, &target)?;
        Ok(Self {
            stream: Mutex::new(Some(stream)),
            engine: EngineKind::LibSql,
            read_only: profile.read_only,
        })
    }
}

#[async_trait]
impl DatabaseSession for LibSqlSession {
    fn engine(&self) -> &EngineKind {
        &self.engine
    }

    async fn ping(&self) -> Result<()> {
        let result = self.execute("SELECT 1", 1).await?;
        anyhow::ensure!(
            result.grid.get(0, 0) == Some(&Value::I64(1)),
            "Invalid libSQL ping response"
        );
        Ok(())
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        // Fetch all columns with their owning table in one round trip, without
        // repeating the DDL for each column.
        let result = self
            .execute(
                "SELECT m.name,m.type,CASE WHEN COALESCE(p.cid,0)=0 THEN m.sql END,
                    p.name,p.type,p.[notnull],p.pk,p.dflt_value
             FROM sqlite_master AS m LEFT JOIN pragma_table_info(m.name) AS p
             WHERE m.type IN ('table','view') AND m.name NOT LIKE 'sqlite_%'
             ORDER BY m.name,p.cid",
                usize::MAX,
            )
            .await?;
        anyhow::ensure!(
            result.warnings.is_empty(),
            "The libSQL schema exceeds the preview budget."
        );
        let mut tables: Vec<TableInfo> = Vec::new();
        let mut views: Vec<TableInfo> = Vec::new();
        let (rows, remainder) = result.grid.cells.as_chunks::<8>();
        anyhow::ensure!(
            result.grid.col_count == 8 && remainder.is_empty(),
            "Invalid libSQL catalog response"
        );
        for row in rows {
            let is_view = row[1].display_full() == "view";
            let items = if is_view { &mut views } else { &mut tables };
            let name = row[0].display_full();
            if items.last().is_none_or(|prev| prev.name != name) {
                items.push(TableInfo {
                    schema: Some("main".into()),
                    name,
                    kind: if is_view {
                        TableKind::View
                    } else {
                        TableKind::Table
                    },
                    row_count_estimate: None,
                    columns: Vec::new(),
                    indexes: Vec::new(),
                    foreign_keys: Vec::new(),
                    triggers: Vec::new(),
                    ddl: (!row[2].is_null()).then(|| row[2].display_full()),
                });
            }
            if !row[3].is_null() {
                let pk = matches!(row[6],Value::I64(n) if n>0);
                let dtype = row[4].display_full();
                items
                    .last_mut()
                    .context("Missing libSQL table")?
                    .columns
                    .push(ColumnInfo {
                        name: row[3].display_full(),
                        data_type: if dtype.is_empty() || row[4].is_null() {
                            "ANY".into()
                        } else {
                            dtype
                        },
                        nullable: row[5] == Value::I64(0) && !pk,
                        is_primary_key: pk,
                        is_unique: pk,
                        auto_increment: false,
                        default_value: (!row[7].is_null()).then(|| row[7].display_full()),
                        comment: None,
                    });
            }
        }

        Ok(CatalogSnapshot {
            server_version: "libSQL".to_string(),
            server_product: "libSQL / Turso".to_string(),
            databases: vec![DatabaseInfo {
                name: "main".to_string(),
                schemas: vec![SchemaInfo {
                    name: "main".to_string(),
                    tables,
                    views,
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        })
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        let started = Instant::now();
        let mut guard = self.stream.lock().await;
        let stream = guard.as_mut().context("libSQL session is closed")?;
        let query = query.trim();
        let keyword = query
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_uppercase();
        if self.read_only && !matches!(keyword.as_str(), "SELECT" | "WITH" | "EXPLAIN" | "PRAGMA") {
            anyhow::bail!("Connection is in Read-Only mode.");
        }
        let sql = database_domain::table_preview_sql(&self.engine, query, max_rows);
        // Let SQLite distinguish commands from queries with RETURNING. Use
        // the pipeline for commands so permission errors reach the caller.
        if !matches!(keyword.as_str(), "SELECT" | "EXPLAIN" | "VALUES") {
            let req = proto::DescribeStreamReq {
                sql: Some(sql.to_string()),
                ..Default::default()
            };
            let StreamResponse::Describe(desc) =
                stream.request(StreamRequest::Describe(req)).await?
            else {
                anyhow::bail!("Expected a libSQL statement description");
            };
            anyhow::ensure!(
                !self.read_only || desc.result.is_readonly,
                "Connection is in Read-Only mode."
            );
            if desc.result.cols.is_empty() {
                let request = StreamRequest::Execute(proto::ExecuteStreamReq {
                    stmt: Stmt::new(sql, false),
                });
                let StreamResponse::Execute(response) = stream.request(request).await? else {
                    anyhow::bail!("Expected a libSQL command result");
                };
                return Ok(QueryResult::command_ok(
                    response.result.affected_row_count,
                    started.elapsed().as_secs_f64() * 1000.0,
                    "libSQL statement executed",
                ));
            }
        }
        let mut budget = database_domain::PreviewBudget::default();
        let mut result = QueryResult::empty();
        let oversized = stream
            .cursor(Stmt::new(sql, true), |entry| {
                match entry {
                    CursorEntry::StepBegin(step) => {
                        result.columns = step
                            .cols
                            .into_iter()
                            .enumerate()
                            .map(|(i, c)| {
                                ColumnMeta::simple(
                                    c.name.unwrap_or_else(|| format!("col{i}")),
                                    c.decltype.unwrap_or_else(|| "ANY".into()),
                                )
                            })
                            .collect();
                        result.grid =
                            GridData::with_capacity(result.columns.len(), max_rows.min(1024));
                    }
                    CursorEntry::Row { row } => {
                        anyhow::ensure!(
                            row.values.len() == result.columns.len(),
                            "Invalid libSQL row width"
                        );
                        if result.grid.row_count >= max_rows {
                            // Normal pages include one look-ahead row. Read its
                            // terminator, but stop if the query keeps sending rows.
                            if result.has_more {
                                return Ok(false);
                            }
                            result.has_more = true;
                        } else if !budget.push(
                            &mut result.grid,
                            row.values.into_iter().map(decode_libsql_value).collect(),
                        ) {
                            return Ok(false);
                        }
                    }
                    CursorEntry::StepEnd(_) => {}
                    _ => anyhow::bail!("Unexpected libSQL cursor entry"),
                }
                Ok(true)
            })
            .await?;
        result.execution_time_ms = started.elapsed().as_secs_f64() * 1000.0;
        result.warnings = budget.warnings();
        if oversized {
            result.has_more = false;
            result.warnings.push(database_domain::PREVIEW_NOTICE.into());
        }
        Ok(result)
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
        let sql = crate::session_manager::format_sql_table_page_query(
            &EngineKind::LibSql,
            schema,
            table,
            where_clause,
            offset,
            limit,
        );
        let mut res = self.execute(&sql, limit.max(1)).await?;
        res.page_offset = offset;
        res.source_table = Some(TableRef::new(schema.map(ToString::to_string), table));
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
            format!("EXPLAIN QUERY PLAN {clean}")
        };
        let res = self.execute(&sql, 256).await?;
        Ok(res.to_markdown())
    }

    async fn get_object_ddl(
        &self,
        _kind: ObjectKind,
        _schema: Option<&str>,
        name: &str,
    ) -> Result<String> {
        let sql = format!(
            "SELECT sql FROM sqlite_master WHERE name = '{}' LIMIT 1",
            name.replace('\'', "''")
        );
        let result = self.execute(&sql, 1).await?;
        if let Some(value) = result.grid.get(0, 0).filter(|v| !v.is_null()) {
            return Ok(value.display_full());
        }
        Ok(format!("-- DDL unavailable for {name}"))
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        if self.read_only {
            anyhow::bail!("Connection is in Read-Only mode.");
        }
        if statements.is_empty() {
            return Ok(0);
        }
        let mut guard = self.stream.lock().await;
        let stream = guard.as_mut().context("libSQL session is closed")?;
        let batch = statements
            .iter()
            .map(|s| Stmt::new(s.as_str(), false))
            .collect();
        let req = StreamRequest::Batch(proto::BatchStreamReq { batch });
        let StreamResponse::Batch(response) = stream.request(req).await? else {
            anyhow::bail!("Expected a libSQL batch response");
        };
        if let Some(error) = response.result.step_errors.iter().flatten().next() {
            anyhow::bail!("{} ({})", error.message, error.code);
        }
        anyhow::ensure!(
            response.result.step_results.iter().flatten().count() == statements.len(),
            "Incomplete libSQL batch"
        );
        Ok(statements.len() as u64)
    }

    async fn close(&self) -> Result<()> {
        if let Some(mut stream) = self.stream.lock().await.take() {
            stream.close().await?;
        }
        Ok(())
    }
}

fn decode_libsql_value(val: LibSqlValue) -> Value {
    match val {
        LibSqlValue::None | LibSqlValue::Null => Value::Null,
        LibSqlValue::Integer { value: i } => Value::I64(i),
        LibSqlValue::Float { value: f } => Value::F64(f),
        LibSqlValue::Text { value: s } => {
            let trimmed = s.trim();
            if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
                || (trimmed.starts_with('[') && trimmed.ends_with(']')))
                && serde_json::from_str::<serde::de::IgnoredAny>(trimmed).is_ok()
            {
                return Value::Json(s);
            }
            Value::Text(s.to_compact_string())
        }
        LibSqlValue::Blob { value: b } => crate::spatial_and_type_codecs::decode_wkb_to_wkt(&b)
            .map(|wkt| Value::Text(wkt.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(b.as_ref()))),
    }
}

#[cfg(test)]
mod transport_tests {
    use super::*;

    #[tokio::test]
    async fn strict_transport_rejects_http_before_connecting() {
        let mut profile = ConnectionProfile::new("fixture", EngineKind::LibSql);
        profile.tls_mode = database_domain::TlsMode::Require;
        profile.uri = Some("http://127.0.0.1:1".into());
        let err = LibSqlSession::connect(&profile)
            .await
            .err()
            .expect("HTTP rejected");
        assert!(err.to_string().contains("requires"));
    }
}
