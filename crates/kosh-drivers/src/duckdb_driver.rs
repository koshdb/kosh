use anyhow::{Context, Result};
use async_trait::async_trait;
use compact_str::ToCompactString;
use duckdb::{Connection, types::ValueRef};
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;
use kosh_core::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DatabaseInfo, EngineKind,
    GridData, QueryResult, RoutineInfo, RoutineKind, SchemaInfo, SequenceInfo, TableInfo,
    TableKind, TableRef, Value,
};

use crate::driver::{DatabaseSession, ObjectKind};

pub struct DuckDbSession {
    conn: Arc<Mutex<Connection>>,
    engine: EngineKind,
    read_only: bool,
}

impl DuckDbSession {
    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        let path = profile
            .file_path
            .clone()
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| profile.database.clone());
        let seed_demo = profile
            .options
            .get("seed_sample")
            .is_some_and(|v| v == "true");
        let read_only = profile.read_only;

        let conn = tokio::task::spawn_blocking(move || -> Result<Connection> {
            let conn = if path.is_empty() || path == ":memory:" {
                Connection::open_in_memory()?
            } else {
                Connection::open(&path)?
            };
            if seed_demo && !read_only {
                conn.execute_batch(
                    "CREATE TABLE IF NOT EXISTS telemetry_events (
                        event_id BIGINT,
                        service VARCHAR,
                        latency_ms DOUBLE,
                        status_code INTEGER,
                        recorded_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
                    );
                    INSERT INTO telemetry_events (event_id, service, latency_ms, status_code) VALUES
                        (1001, 'api-gateway', 4.2, 200),
                        (1002, 'auth-worker', 12.8, 200),
                        (1003, 'billing-engine', 41.5, 502),
                        (1004, 'search-index', 7.9, 200);
                    CREATE OR REPLACE VIEW v_service_p95 AS
                        SELECT service, COUNT(*) AS requests, AVG(latency_ms) AS avg_ms
                        FROM telemetry_events GROUP BY service;",
                )
                .context("Failed seeding DuckDB sample tables")?;
            }
            Ok(conn)
        })
        .await??;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            engine: EngineKind::DuckDb,
            read_only,
        })
    }
}

#[async_trait]
impl DatabaseSession for DuckDbSession {
    fn engine(&self) -> &EngineKind {
        &self.engine
    }

    async fn ping(&self) -> Result<()> {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let guard = conn.lock();
            guard.query_row("SELECT 1", [], |_| Ok(()))?;
            Ok(())
        })
        .await??;
        Ok(())
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<CatalogSnapshot> {
            let guard = conn.lock();
            let version: String = guard
                .query_row("SELECT version()", [], |r| r.get(0))
                .unwrap_or_else(|_| "1.x".to_string());

            let mut schemas_map: BTreeMap<String, SchemaInfo> = BTreeMap::new();

            let mut cols_by_table: BTreeMap<(String, String), Vec<ColumnInfo>> = BTreeMap::new();
            if let Ok(mut cstmt) = guard.prepare(
                "SELECT table_schema, table_name, column_name, data_type, is_nullable, column_default
                 FROM information_schema.columns
                 WHERE table_schema NOT IN ('information_schema', 'pg_catalog')
                 ORDER BY table_schema, table_name, ordinal_position",
            ) {
                if let Ok(citer) = cstmt.query_map([], |cr| {
                    Ok((
                        cr.get::<_, String>(0)?,
                        cr.get::<_, String>(1)?,
                        ColumnInfo {
                            name: cr.get(2)?,
                            data_type: cr.get(3)?,
                            nullable: cr.get::<_, String>(4)? == "YES",
                            default_value: cr.get(5).ok(),
                            is_primary_key: false,
                            is_unique: false,
                            auto_increment: false,
                            comment: None,
                        },
                    ))
                }) {
                    for (sname, tname, col) in citer.filter_map(|r| r.ok()) {
                        cols_by_table.entry((sname, tname)).or_default().push(col);
                    }
                }
            }

            if let Ok(mut stmt) = guard.prepare(
                "SELECT table_schema, table_name, table_type
                 FROM information_schema.tables
                 WHERE table_schema NOT IN ('information_schema', 'pg_catalog')
                 ORDER BY table_schema, table_name",
            ) {
                if let Ok(iter) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                }) {
                    for (schema_name, table_name, table_type) in iter.filter_map(|r| r.ok()) {
                        let cols = cols_by_table
                            .remove(&(schema_name.clone(), table_name.clone()))
                            .unwrap_or_default();

                        let schema_entry = schemas_map
                            .entry(schema_name.clone())
                            .or_insert_with(|| SchemaInfo {
                                name: schema_name.clone(),
                                ..Default::default()
                            });

                        let is_view = table_type.to_ascii_uppercase().contains("VIEW");
                        let info = TableInfo {
                            schema: Some(schema_name),
                            name: table_name,
                            kind: if is_view {
                                TableKind::View
                            } else {
                                TableKind::Table
                            },
                            row_count_estimate: None,
                            columns: cols,
                            indexes: Vec::new(),
                            foreign_keys: Vec::new(),
                            triggers: Vec::new(),
                            ddl: None,
                        };
                        if is_view {
                            schema_entry.views.push(info);
                        } else {
                            schema_entry.tables.push(info);
                        }
                    }
                }
            }

            if let Ok(mut mstmt) = guard.prepare(
                "SELECT schema_name, function_name, function_type, macro_definition
                 FROM duckdb_functions()
                 WHERE internal = false AND function_type IN ('macro', 'aggregate')
                 LIMIT 200",
            ) {
                if let Ok(miter) = mstmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                    ))
                }) {
                    for (sname, fname, ftype, def) in miter.filter_map(|r| r.ok()) {
                        let schema_entry = schemas_map
                            .entry(sname.clone())
                            .or_insert_with(|| SchemaInfo {
                                name: sname.clone(),
                                ..Default::default()
                            });
                        let kind = if ftype == "aggregate" {
                            RoutineKind::Aggregate
                        } else {
                            RoutineKind::Macro
                        };
                        schema_entry.routines.push(RoutineInfo {
                            schema: Some(sname),
                            name: fname,
                            kind,
                            language: Some("SQL".to_string()),
                            return_type: None,
                            params: Vec::new(),
                            definition: def,
                        });
                    }
                }
            }

            if let Ok(mut sstmt) = guard.prepare(
                "SELECT schema_name, sequence_name, start_value, increment_by
                 FROM duckdb_sequences()
                 LIMIT 200",
            ) {
                if let Ok(siter) = sstmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2).ok(),
                        r.get::<_, i64>(3).ok(),
                    ))
                }) {
                    for (sname, seq_name, start_value, increment) in siter.filter_map(|r| r.ok()) {
                        let schema_entry = schemas_map
                            .entry(sname.clone())
                            .or_insert_with(|| SchemaInfo {
                                name: sname,
                                ..Default::default()
                            });
                        schema_entry.sequences.push(SequenceInfo {
                            name: seq_name,
                            data_type: Some("BIGINT".to_string()),
                            start_value,
                            increment,
                        });
                    }
                }
            }

            Ok(CatalogSnapshot {
                server_version: version,
                server_product: "DuckDB".to_string(),
                databases: vec![DatabaseInfo {
                    name: "memory".to_string(),
                    schemas: schemas_map.into_values().collect(),
                    ..Default::default()
                }],
                ..Default::default()
            })
        })
        .await?
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        let conn = self.conn.clone();
        let sql = query.to_string();
        let read_only = self.read_only;

        tokio::task::spawn_blocking(move || -> Result<QueryResult> {
            let started = Instant::now();
            let guard = conn.lock();
            let trimmed = sql.trim();

            if read_only
                && !matches!(
                    trimmed
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .to_ascii_uppercase()
                        .as_str(),
                    "SELECT" | "WITH" | "EXPLAIN" | "SUMMARIZE" | "DESCRIBE" | "SHOW" | "PRAGMA"
                )
            {
                anyhow::bail!("Connection is in Read-Only mode.");
            }

            let mut stmt = guard.prepare(trimmed)?;
            let mut rows = stmt.query([])?;
            let col_count = rows.as_ref().map(|s| s.column_count()).unwrap_or(0);
            if col_count == 0 {
                return Ok(QueryResult::command_ok(
                    0,
                    started.elapsed().as_secs_f64() * 1000.0,
                    "DuckDB statement executed",
                ));
            }

            let Some(stmt_ref) = rows.as_ref() else {
                return Ok(QueryResult::command_ok(
                    0,
                    started.elapsed().as_secs_f64() * 1000.0,
                    "DuckDB statement executed",
                ));
            };
            let columns: Vec<ColumnMeta> = (0..col_count)
                .map(|i| {
                    let name = stmt_ref
                        .column_name(i)
                        .map(|v| v.to_string())
                        .unwrap_or_else(|_| format!("col_{i}"));
                    let dtype = format!("{:?}", stmt_ref.column_type(i));
                    ColumnMeta::simple(name, dtype)
                })
                .collect();

            let mut grid = GridData::with_capacity(col_count, max_rows.min(1024));
            let mut has_more = false;
            while let Some(row) = rows.next()? {
                if grid.row_count >= max_rows {
                    has_more = true;
                    break;
                }
                let mut vals = Vec::with_capacity(col_count);
                for c in 0..col_count {
                    vals.push(decode_duckdb_value(row.get_ref(c)?));
                }
                grid.push_row(vals);
            }

            Ok(QueryResult {
                columns,
                grid,
                affected_rows: None,
                execution_time_ms: started.elapsed().as_secs_f64() * 1000.0,
                total_estimated_rows: None,
                page_offset: 0,
                has_more,
                source_table: None,
                warnings: Vec::new(),
                messages: Vec::new(),
                explain_plan: None,
            })
        })
        .await?
    }

    async fn fetch_table_page(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        let target = EngineKind::DuckDb.quote_table_ref(schema, table);
        let sql = format!("SELECT * FROM {target} LIMIT {limit} OFFSET {offset}");
        let mut res = self.execute(&sql, limit).await?;
        res.page_offset = offset;
        res.source_table = Some(TableRef::new(schema.map(ToString::to_string), table));
        Ok(res)
    }

    async fn explain(&self, query: &str) -> Result<String> {
        let clean = crate::driver::extract_first_statement(query);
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
        if res.grid.col_count >= 2
            && res
                .columns
                .first()
                .is_some_and(|c| c.name.eq_ignore_ascii_case("explain_key"))
        {
            let mut out = Vec::new();
            for r in 0..res.grid.row_count {
                let k = res.grid.get(r, 0).map(Value::display_full).unwrap_or_default();
                let v = res.grid.get(r, 1).map(Value::display_full).unwrap_or_default();
                if !k.is_empty() {
                    out.push(format!("=== {k} ==="));
                }
                if !v.is_empty() {
                    out.push(v);
                }
            }
            if !out.is_empty() {
                return Ok(out.join("\n"));
            }
        }
        Ok(res.to_markdown())
    }

    async fn get_object_ddl(
        &self,
        _kind: ObjectKind,
        _schema: Option<&str>,
        name: &str,
    ) -> Result<String> {
        let res = self
            .execute(
                &format!(
                    "SELECT sql FROM duckdb_tables() WHERE table_name = '{}' UNION ALL SELECT sql FROM duckdb_views() WHERE view_name = '{}'",
                    name.replace('\'', "''"),
                    name.replace('\'', "''")
                ),
                1,
            )
            .await?;
        Ok(res
            .grid
            .get(0, 0)
            .map(Value::display_full)
            .unwrap_or_else(|| format!("-- DDL unavailable for {name}")))
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        if self.read_only {
            anyhow::bail!("Connection is in Read-Only mode.");
        }
        let conn = self.conn.clone();
        let batch = statements.join("\n");
        let stmt_count = statements.len() as u64;
        tokio::task::spawn_blocking(move || -> Result<u64> {
            let guard = conn.lock();
            guard.execute_batch(&batch)?;
            Ok(stmt_count)
        })
        .await?
    }

    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

fn decode_duckdb_value(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Boolean(b) => Value::Bool(b),
        ValueRef::TinyInt(i) => Value::I64(i as i64),
        ValueRef::SmallInt(i) => Value::I64(i as i64),
        ValueRef::Int(i) => Value::I64(i as i64),
        ValueRef::BigInt(i) => Value::I64(i),
        ValueRef::HugeInt(i) => Value::Decimal(i.to_compact_string()),
        ValueRef::UTinyInt(i) => Value::I64(i as i64),
        ValueRef::USmallInt(i) => Value::I64(i as i64),
        ValueRef::UInt(i) => Value::I64(i as i64),
        ValueRef::UBigInt(i) => Value::Decimal(i.to_compact_string()),
        ValueRef::Float(f) => Value::F64(f as f64),
        ValueRef::Double(f) => Value::F64(f),
        ValueRef::Decimal(d) => Value::Decimal(d.to_compact_string()),
        ValueRef::Text(b) => Value::Text(String::from_utf8_lossy(b).to_compact_string()),
        ValueRef::Blob(b) => Value::Bytes(Arc::from(b)),
        other => Value::Text(format!("{other:?}").to_compact_string()),
    }
}
