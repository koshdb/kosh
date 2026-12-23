use anyhow::{Context, Result};
use async_trait::async_trait;
use compact_str::ToCompactString;
use database_domain::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DatabaseInfo, EngineKind, GridData,
    QueryResult, RoutineInfo, RoutineKind, SchemaInfo, SequenceInfo, TableInfo, TableKind,
    TableRef, Value,
};
use duckdb::{AccessMode, Config, Connection, types::ValueRef};
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use crate::session_manager::{DatabaseSession, ObjectKind, split_sql_statements};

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
            // Keep browsing inexpensive on many-core hosts. SET threads still
            // lets an analytical session opt into more parallelism.
            let config = Config::default().threads(1)?;
            let conn = if path.is_empty() || path == ":memory:" {
                Connection::open_in_memory_with_flags(config)?
            } else if read_only {
                Connection::open_with_flags(&path, config.access_mode(AccessMode::ReadOnly)?)?
            } else {
                Connection::open_with_flags(&path, config)?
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
                "SELECT c.table_schema, c.table_name, c.column_name, c.data_type, c.is_nullable, c.column_default,
                        k.column_name IS NOT NULL
                 FROM information_schema.columns c
                 LEFT JOIN (
                    SELECT database_name, schema_name, table_name, unnest(constraint_column_names) AS column_name
                    FROM duckdb_constraints() WHERE constraint_type = 'PRIMARY KEY'
                 ) k ON k.database_name = c.table_catalog AND k.schema_name = c.table_schema
                    AND k.table_name = c.table_name AND k.column_name = c.column_name
                 WHERE c.table_schema NOT IN ('information_schema', 'pg_catalog')
                 ORDER BY c.table_schema, c.table_name, c.ordinal_position",
            ) && let Ok(citer) = cstmt.query_map([], |cr| {
                Ok((
                    cr.get::<_, String>(0)?,
                    cr.get::<_, String>(1)?,
                    ColumnInfo {
                        name: cr.get(2)?,
                        data_type: cr.get(3)?,
                        nullable: cr.get::<_, String>(4)? == "YES",
                        default_value: cr.get(5).ok(),
                        is_primary_key: cr.get(6)?,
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

            if let Ok(mut stmt) = guard.prepare(
                "SELECT table_schema, table_name, table_type
                 FROM information_schema.tables
                 WHERE table_schema NOT IN ('information_schema', 'pg_catalog')
                 ORDER BY table_schema, table_name",
            ) && let Ok(iter) = stmt.query_map([], |r| {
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

            if let Ok(mut mstmt) = guard.prepare(
                "SELECT schema_name, function_name, function_type, macro_definition
                 FROM duckdb_functions()
                 WHERE internal = false AND function_type IN ('macro', 'aggregate')
                 LIMIT 200",
            ) && let Ok(miter) = mstmt.query_map([], |r| {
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

            if let Ok(mut sstmt) = guard.prepare(
                "SELECT schema_name, sequence_name, start_value, increment_by
                 FROM duckdb_sequences()
                 LIMIT 200",
            ) && let Ok(siter) = sstmt.query_map([], |r| {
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

            let statements = split_sql_statements(trimmed);
            let [statement] = statements.as_slice() else {
                anyhow::bail!("Run one DuckDB statement at a time or use a batch.");
            };
            let head = statement
                .trim_start_matches('(')
                .trim_start()
                .split(|c: char| !c.is_ascii_alphabetic())
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase();
            // DuckDB materializes the result before Rows::next. Bound the result
            // inside DuckDB, preserving aliases, ORDER BY, OFFSET and smaller LIMITs.
            // Keep one extra row to distinguish a full page from a final page.
            let mut stmt = match head.as_str() {
                "SELECT" | "WITH" | "VALUES" | "FROM" | "TABLE" => {
                    let sql = format!("({statement}\n) LIMIT {}", max_rows.saturating_add(1));
                    match guard.prepare(&sql) {
                        // WITH may also introduce a write. Only fall back before
                        // execution, and never allow that path in read-only mode.
                        Err(_) if head == "WITH" && !read_only => guard.prepare(trimmed)?,
                        prepared => prepared?,
                    }
                }
                "EXPLAIN" | "SUMMARIZE" | "DESCRIBE" | "SHOW" | "PRAGMA" => {
                    guard.prepare(trimmed)?
                }
                _ if read_only => anyhow::bail!("Connection is in Read-Only mode."),
                _ => guard.prepare(trimmed)?,
            };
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

            let mut budget = database_domain::PreviewBudget::default();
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
            &EngineKind::DuckDb,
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
                let k = res
                    .grid
                    .get(r, 0)
                    .map(Value::display_full)
                    .unwrap_or_default();
                let v = res
                    .grid
                    .get(r, 1)
                    .map(Value::display_full)
                    .unwrap_or_default();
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
        ValueRef::UBigInt(i) => {
            if let Ok(signed) = i64::try_from(i) {
                Value::I64(signed)
            } else {
                Value::Decimal(i.to_compact_string())
            }
        }
        ValueRef::Float(f) => Value::F64(f as f64),
        ValueRef::Double(f) => Value::F64(f),
        ValueRef::Decimal(d) => Value::Decimal(d.to_compact_string()),
        ValueRef::Timestamp(unit, val) => {
            Value::DateTime(format_duckdb_timestamp(unit, val).to_compact_string())
        }
        ValueRef::Date32(days) => {
            let base = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).expect("epoch");
            let date = base + chrono::Duration::days(days as i64);
            Value::DateTime(date.format("%Y-%m-%d").to_compact_string())
        }
        ValueRef::Time64(unit, val) => {
            Value::DateTime(format_duckdb_time(unit, val).to_compact_string())
        }
        ValueRef::Interval {
            months,
            days,
            nanos,
        } => Value::DateTime(format_duckdb_interval(months, days, nanos).to_compact_string()),
        ValueRef::Geometry(wkb) => crate::spatial_and_type_codecs::decode_wkb_to_wkt(wkb)
            .map(|wkt| Value::Text(wkt.to_compact_string()))
            .unwrap_or_else(|| Value::Bytes(Arc::from(wkb))),
        ValueRef::Enum(..) => match v.as_str() {
            Ok(s) => Value::Text(s.to_compact_string()),
            Err(_) => Value::Text(format!("{:?}", v.to_owned()).to_compact_string()),
        },
        ValueRef::Text(b) => {
            let s = String::from_utf8_lossy(b);
            let trimmed = s.trim();
            if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
                || (trimmed.starts_with('[') && trimmed.ends_with(']')))
                && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
            {
                Value::Json(Arc::from(s.as_ref()))
            } else if let Some(wkt) = crate::spatial_and_type_codecs::decode_hex_wkb_to_wkt(trimmed)
            {
                Value::Text(wkt.to_compact_string())
            } else {
                Value::Text(s.to_compact_string())
            }
        }
        ValueRef::Blob(b) => {
            if let Some(wkt) = crate::spatial_and_type_codecs::decode_wkb_to_wkt(b) {
                Value::Text(wkt.to_compact_string())
            } else {
                Value::Bytes(Arc::from(b))
            }
        }
        ValueRef::List(..)
        | ValueRef::Array(..)
        | ValueRef::Struct(..)
        | ValueRef::Map(..)
        | ValueRef::Union(..) => {
            let owned = v.to_owned();
            let json = duckdb_owned_to_json(&owned);
            Value::Json(Arc::from(
                serde_json::to_string(&json).unwrap_or_else(|_| "null".to_string()),
            ))
        }
        other => Value::Text(format!("{other:?}").to_compact_string()),
    }
}

fn format_duckdb_timestamp(unit: duckdb::types::TimeUnit, val: i64) -> String {
    use duckdb::types::TimeUnit;
    let total_nanos: i128 = match unit {
        TimeUnit::Second => (val as i128) * 1_000_000_000,
        TimeUnit::Millisecond => (val as i128) * 1_000_000,
        TimeUnit::Microsecond => (val as i128) * 1_000,
        TimeUnit::Nanosecond => val as i128,
    };
    let secs = total_nanos.div_euclid(1_000_000_000) as i64;
    let nanos = total_nanos.rem_euclid(1_000_000_000) as u32;
    chrono::DateTime::from_timestamp(secs, nanos)
        .map(|dt| {
            if nanos == 0 {
                dt.naive_utc().format("%Y-%m-%d %H:%M:%S").to_string()
            } else {
                dt.naive_utc().format("%Y-%m-%d %H:%M:%S%.6f").to_string()
            }
        })
        .unwrap_or_else(|| val.to_string())
}

fn format_duckdb_time(unit: duckdb::types::TimeUnit, val: i64) -> String {
    use duckdb::types::TimeUnit;
    let total_micros: i64 = match unit {
        TimeUnit::Second => val.saturating_mul(1_000_000),
        TimeUnit::Millisecond => val.saturating_mul(1_000),
        TimeUnit::Microsecond => val,
        TimeUnit::Nanosecond => val / 1_000,
    };
    if total_micros < 0 {
        return val.to_string();
    }
    let total_secs = total_micros / 1_000_000;
    let rem_micros = total_micros % 1_000_000;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if rem_micros == 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        let frac = format!("{rem_micros:06}");
        format!("{h:02}:{m:02}:{s:02}.{}", frac.trim_end_matches('0'))
    }
}

fn format_duckdb_interval(months: i32, days: i32, nanos: i64) -> String {
    let mut parts = Vec::new();
    let years = months / 12;
    let rem_months = months % 12;
    if years != 0 {
        parts.push(if years.abs() == 1 {
            format!("{years} year")
        } else {
            format!("{years} years")
        });
    }
    if rem_months != 0 {
        parts.push(if rem_months.abs() == 1 {
            format!("{rem_months} mon")
        } else {
            format!("{rem_months} mons")
        });
    }
    if days != 0 {
        parts.push(if days.abs() == 1 {
            format!("{days} day")
        } else {
            format!("{days} days")
        });
    }
    if nanos != 0 || parts.is_empty() {
        let sign = if nanos < 0 { "-" } else { "" };
        let abs = nanos.unsigned_abs();
        let secs = abs / 1_000_000_000;
        let sub_micros = (abs % 1_000_000_000) / 1_000;
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        let s = secs % 60;
        if sub_micros == 0 {
            parts.push(format!("{sign}{h:02}:{m:02}:{s:02}"));
        } else {
            let frac = format!("{sub_micros:06}");
            parts.push(format!(
                "{sign}{h:02}:{m:02}:{s:02}.{}",
                frac.trim_end_matches('0')
            ));
        }
    }
    parts.join(" ")
}

fn duckdb_owned_to_json(val: &duckdb::types::Value) -> serde_json::Value {
    use duckdb::types::Value as DVal;
    match val {
        DVal::Null => serde_json::Value::Null,
        DVal::Boolean(b) => serde_json::Value::Bool(*b),
        DVal::TinyInt(i) => serde_json::Value::from(*i),
        DVal::SmallInt(i) => serde_json::Value::from(*i),
        DVal::Int(i) => serde_json::Value::from(*i),
        DVal::BigInt(i) => serde_json::Value::from(*i),
        DVal::HugeInt(i) => serde_json::Value::String(i.to_string()),
        DVal::UTinyInt(i) => serde_json::Value::from(*i),
        DVal::USmallInt(i) => serde_json::Value::from(*i),
        DVal::UInt(i) => serde_json::Value::from(*i),
        DVal::UBigInt(i) => serde_json::Value::from(*i),
        DVal::Float(f) => serde_json::Number::from_f64(*f as f64)
            .map(serde_json::Value::Number)
            .unwrap_or_else(|| serde_json::Value::String(f.to_string())),
        DVal::Double(f) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .unwrap_or_else(|| serde_json::Value::String(f.to_string())),
        DVal::Decimal(d) => serde_json::Value::String(d.to_string()),
        DVal::Timestamp(u, v) => serde_json::Value::String(format_duckdb_timestamp(*u, *v)),
        DVal::Date32(d) => {
            let base = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).expect("epoch");
            serde_json::Value::String(
                (base + chrono::Duration::days(*d as i64))
                    .format("%Y-%m-%d")
                    .to_string(),
            )
        }
        DVal::Time64(u, v) => serde_json::Value::String(format_duckdb_time(*u, *v)),
        DVal::Interval {
            months,
            days,
            nanos,
        } => serde_json::Value::String(format_duckdb_interval(*months, *days, *nanos)),
        DVal::Text(s) | DVal::Enum(s) => serde_json::Value::String(s.clone()),
        DVal::Geometry(wkb) => crate::spatial_and_type_codecs::decode_wkb_to_wkt(wkb)
            .map(serde_json::Value::String)
            .unwrap_or_else(|| serde_json::Value::String(format!("0x{}", hex::encode(wkb)))),
        DVal::Blob(b) => serde_json::Value::String(format!("0x{}", hex::encode(b))),
        DVal::List(items) | DVal::Array(items) => {
            serde_json::Value::Array(items.iter().map(duckdb_owned_to_json).collect())
        }
        DVal::Struct(map) => {
            let mut obj = serde_json::Map::new();
            for (k, v) in map.iter() {
                obj.insert(k.clone(), duckdb_owned_to_json(v));
            }
            serde_json::Value::Object(obj)
        }
        DVal::Map(map) => {
            let mut obj = serde_json::Map::new();
            for (k, v) in map.iter() {
                let key_str = match duckdb_owned_to_json(k) {
                    serde_json::Value::String(s) => s,
                    other => other.to_string(),
                };
                obj.insert(key_str, duckdb_owned_to_json(v));
            }
            serde_json::Value::Object(obj)
        }
        DVal::Union(inner) => duckdb_owned_to_json(inner),
        other => serde_json::Value::String(format!("{other:?}")),
    }
}
