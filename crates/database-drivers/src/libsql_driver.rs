use anyhow::{Context, Result};
use async_trait::async_trait;
use compact_str::ToCompactString;
use libsql::{Builder, Connection, Database, Value as LibSqlValue};
use std::sync::Arc;
use std::time::Instant;
use database_domain::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DatabaseInfo, EngineKind,
    GridData, QueryResult, SchemaInfo, TableInfo, TableKind, TableRef, Value,
};

use crate::session_manager::{DatabaseSession, ObjectKind, connect_timeout_for, ensure_tls_crypto_provider};

pub struct LibSqlSession {
    _db: Database,
    conn: Connection,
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
        let conn_timeout = connect_timeout_for(profile);
        let target = Self::remote_target(profile).context(
            "Remote libSQL / Turso connections require a libsql://, https://, or http:// URL",
        )?;
        anyhow::ensure!(
            !profile.tls_mode.requires_tls() || !target.starts_with("http://"),
            "This libSQL profile requires an https:// or libsql:// URL"
        );
        let auth_token = profile
            .options
            .get("auth_token")
            .cloned()
            .unwrap_or_else(|| profile.password.clone());

        let db = tokio::time::timeout(
            conn_timeout,
            Builder::new_remote(target, auth_token).build(),
        )
        .await
        .context("libSQL / Turso connection timed out")?
        .context("Failed connecting to remote libSQL / Turso endpoint")?;

        let conn = db.connect().context("Failed creating libSQL connection")?;
        Ok(Self {
            _db: db,
            conn,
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
        let mut rows = self.conn.query("SELECT 1", ()).await?;
        let _ = rows.next().await?;
        Ok(())
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        let mut rows = self
            .conn
            .query(
                "SELECT name, type, sql FROM sqlite_master
                 WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%'
                 ORDER BY name",
                (),
            )
            .await?;

        let mut tables = Vec::new();
        let mut views = Vec::new();

        while let Some(row) = rows.next().await? {
            let name = row.get::<String>(0)?;
            let kind_str = row.get::<String>(1)?;
            let ddl = row.get::<Option<String>>(2).ok().flatten();

            let mut columns = Vec::new();
            let pragma = format!("PRAGMA table_info(\"{}\")", name.replace('"', "\"\""));
            if let Ok(mut col_rows) = self.conn.query(&pragma, ()).await {
                while let Ok(Some(cr)) = col_rows.next().await {
                    let cname = cr.get::<String>(1).unwrap_or_default();
                    let dtype = cr.get::<String>(2).unwrap_or_else(|_| "ANY".to_string());
                    let notnull = cr.get::<i64>(3).unwrap_or(0);
                    let pk = cr.get::<i64>(5).unwrap_or(0);
                    columns.push(ColumnInfo {
                        name: cname,
                        data_type: if dtype.is_empty() { "ANY".into() } else { dtype },
                        nullable: notnull == 0 && pk == 0,
                        default_value: cr.get::<Option<String>>(4).ok().flatten(),
                        is_primary_key: pk > 0,
                        is_unique: pk > 0,
                        auto_increment: false,
                        comment: None,
                    });
                }
            }

            let info = TableInfo {
                schema: Some("main".to_string()),
                name,
                kind: if kind_str == "view" {
                    TableKind::View
                } else {
                    TableKind::Table
                },
                row_count_estimate: None,
                columns,
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
                triggers: Vec::new(),
                ddl,
            };
            if kind_str == "view" {
                views.push(info);
            } else {
                tables.push(info);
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
        let trimmed = query.trim();
        if self.read_only
            && !matches!(
                trimmed
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_uppercase()
                    .as_str(),
                "SELECT" | "WITH" | "EXPLAIN" | "PRAGMA"
            )
        {
            anyhow::bail!("Connection is in Read-Only mode.");
        }

        let sql = database_domain::table_preview_sql(&self.engine, trimmed, max_rows);
        let mut rows = self.conn.query(&sql, ()).await?;
        let col_count = rows.column_count() as usize;
        if col_count == 0 {
            return Ok(QueryResult::command_ok(
                self.conn.changes(),
                started.elapsed().as_secs_f64() * 1000.0,
                "libSQL statement executed",
            ));
        }

        let columns: Vec<ColumnMeta> = (0..col_count)
            .map(|i| {
                let cname = rows.column_name(i as i32).unwrap_or("col").to_string();
                let ctype = rows.column_type(i as i32).map(|t| format!("{t:?}")).unwrap_or_else(|_| "ANY".into());
                ColumnMeta::simple(cname, ctype)
            })
            .collect();

        let mut budget = database_domain::PreviewBudget::default();
        let mut grid = GridData::with_capacity(col_count, max_rows.min(1024));
        let mut has_more = false;
        while let Some(row) = rows.next().await? {
            if grid.row_count >= max_rows {
                has_more = true;
                break;
            }
            let mut vals = Vec::with_capacity(col_count);
            for c in 0..col_count {
                let val = row.get_value(c as i32)?;
                vals.push(decode_libsql_value(val));
            }
            if !budget.push(&mut grid, vals) {
                break;
            }
        }

        Ok(QueryResult {
            columns,
            grid,
            affected_rows: None,
            execution_time_ms: started.elapsed().as_secs_f64() * 1000.0,
            total_estimated_rows: None,
            page_offset: 0,
            has_more: has_more && !budget.full(),
            source_table: None,
            warnings: budget.warnings(),
            messages: Vec::new(),
            explain_plan: None,
        })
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
        let mut rows = self
            .conn
            .query(
                "SELECT sql FROM sqlite_master WHERE name = ?1 LIMIT 1",
                [name],
            )
            .await?;
        if let Some(row) = rows.next().await?
            && let Ok(Some(sql)) = row.get::<Option<String>>(0)
        {
            return Ok(sql);
        }
        Ok(format!("-- DDL unavailable for {name}"))
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        if self.read_only {
            anyhow::bail!("Connection is in Read-Only mode.");
        }
        self.conn.execute_batch(&statements.join("\n")).await?;
        Ok(statements.len() as u64)
    }

    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

fn decode_libsql_value(val: LibSqlValue) -> Value {
    match val {
        LibSqlValue::Null => Value::Null,
        LibSqlValue::Integer(i) => Value::I64(i),
        LibSqlValue::Real(f) => Value::F64(f),
        LibSqlValue::Text(s) => {
            let trimmed = s.trim();
            if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
                || (trimmed.starts_with('[') && trimmed.ends_with(']')))
                && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
            {
                return Value::Json(Arc::from(s.as_str()));
            }
            Value::Text(s.to_compact_string())
        }
        LibSqlValue::Blob(b) => crate::spatial_and_type_codecs::decode_wkb_to_wkt(&b)
            .map(|wkt| Value::Text(wkt.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(b.as_slice()))),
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
        let err = LibSqlSession::connect(&profile).await.err().expect("HTTP rejected");
        assert!(err.to_string().contains("requires"));
    }
}
