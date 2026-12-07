use anyhow::{Context, Result};
use async_trait::async_trait;
use compact_str::ToCompactString;
use mysql_async::{
    Opts, OptsBuilder, Pool, PoolConstraints, PoolOpts, SslOpts, Value as MyValue,
    prelude::Queryable,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use kosh_core::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DatabaseInfo, DbEventInfo,
    EngineKind, ForeignKeyInfo, GridData, IndexInfo, QueryResult, RoleInfo, RoutineInfo,
    RoutineKind, SchemaInfo, TableInfo, TableKind, TableRef, TlsMode, TriggerInfo, Value,
};

use crate::driver::{
    DatabaseSession, ObjectKind, connect_timeout_for, ensure_tls_crypto_provider,
    query_timeout_for,
};

pub struct MysqlSession {
    pool: Pool,
    engine: EngineKind,
    database: String,
    read_only: bool,
    query_timeout: Duration,
}

impl MysqlSession {
    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        ensure_tls_crypto_provider();
        let conn_timeout = connect_timeout_for(profile);
        let query_timeout = query_timeout_for(profile);
        let constraints = PoolConstraints::new(0, 2)
            .context("Failed creating MySQL pool constraints")?;
        let pool_opts = PoolOpts::default()
            .with_constraints(constraints)
            .with_reset_connection(false);

        let mut opts_builder = if let Some(uri) = &profile.uri
            && !uri.is_empty()
        {
            let parsed = Opts::from_url(uri).context("Invalid MySQL/MariaDB URI")?;
            OptsBuilder::from_opts(parsed)
        } else {
            let mut b = OptsBuilder::default()
                .ip_or_hostname(&profile.host)
                .tcp_port(profile.effective_port());
            if !profile.username.is_empty() {
                b = b.user(Some(&profile.username));
            }
            if !profile.password.is_empty() {
                b = b.pass(Some(&profile.password));
            }
            if !profile.database.is_empty() {
                b = b.db_name(Some(&profile.database));
            }
            b
        };

        opts_builder = opts_builder
            .pool_opts(pool_opts)
            .wait_timeout(None);

        if matches!(profile.tls_mode, TlsMode::Require | TlsMode::VerifyFull) {
            let mut ssl = SslOpts::default();
            if matches!(profile.tls_mode, TlsMode::Require) {
                ssl = ssl.with_danger_accept_invalid_certs(true);
            }
            opts_builder = opts_builder.ssl_opts(Some(ssl));
        }

        let pool = Pool::new(opts_builder);
        let mut conn = tokio::time::timeout(conn_timeout, pool.get_conn())
            .await
            .context("MySQL/MariaDB connection timed out")??;
        tokio::time::timeout(conn_timeout, conn.query_drop("SELECT 1"))
            .await
            .context("MySQL/MariaDB initial ping timed out")??;

        let exec_ms = (query_timeout.as_millis() as u64).min(600_000);
        let _ = conn
            .query_drop(format!("SET SESSION MAX_EXECUTION_TIME = {exec_ms}"))
            .await;

        Ok(Self {
            pool,
            engine: profile.engine.clone(),
            database: profile.database.clone(),
            read_only: profile.read_only,
            query_timeout,
        })
    }
}

#[async_trait]
impl DatabaseSession for MysqlSession {
    fn engine(&self) -> &EngineKind {
        &self.engine
    }

    async fn ping(&self) -> Result<()> {
        let mut conn = self.pool.get_conn().await?;
        conn.query_drop("SELECT 1").await?;
        Ok(())
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        let db_filter = if self.database.is_empty() {
            "TABLE_SCHEMA NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys')"
                .to_string()
        } else {
            format!(
                "TABLE_SCHEMA = '{}'",
                self.database.replace('\'', "''")
            )
        };

        // Reuse ONE single pooled connection sequentially so small remote MySQL servers
        // (max_connections / max_user_connections) are never hit with concurrent connection storms.
        let mut conn = tokio::time::timeout(Duration::from_secs(12), self.pool.get_conn())
            .await
            .context("MySQL metadata connection timed out")??;

        let version: String = conn
            .query_first::<Option<String>, _>("SELECT VERSION()")
            .await
            .ok()
            .flatten()
            .flatten()
            .unwrap_or_else(|| "8.0".to_string());

        let tables_sql = format!(
            "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE, TABLE_ROWS
             FROM information_schema.TABLES
             WHERE {db_filter}
             ORDER BY TABLE_SCHEMA, TABLE_NAME
             LIMIT 2500"
        );
        let cols_sql = format!(
            "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, COLUMN_DEFAULT, COLUMN_KEY
             FROM information_schema.COLUMNS
             WHERE {db_filter}
             ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION
             LIMIT 15000"
        );

        let table_rows: Vec<(String, String, String, Option<u64>)> = tokio::time::timeout(
            Duration::from_secs(12),
            conn.query(tables_sql),
        )
        .await
        .context("MySQL table list query timed out")??;
        let col_rows: Vec<(String, String, String, String, String, Option<String>, String)> =
            tokio::time::timeout(Duration::from_secs(12), conn.query(cols_sql))
                .await
                .context("MySQL column list query timed out")??;

        let mut cols_map: BTreeMap<(String, String), Vec<ColumnInfo>> = BTreeMap::new();
        for (db, tbl, cname, ctype, nullable, dflt, key) in col_rows {
            let is_pk = key == "PRI";
            cols_map.entry((db, tbl)).or_default().push(ColumnInfo {
                name: cname,
                data_type: ctype,
                nullable: nullable == "YES",
                default_value: dflt,
                is_primary_key: is_pk,
                is_unique: is_pk || key == "UNI",
                auto_increment: false,
                comment: None,
            });
        }

        let mut dbs: BTreeMap<String, SchemaInfo> = BTreeMap::new();
        for (db_name, tname, ttype, row_est) in table_rows {
            let cols = cols_map
                .remove(&(db_name.clone(), tname.clone()))
                .unwrap_or_default();
            let entry = dbs.entry(db_name.clone()).or_insert_with(|| SchemaInfo {
                name: db_name.clone(),
                ..Default::default()
            });
            let is_view = ttype.to_ascii_uppercase().contains("VIEW");
            let info = TableInfo {
                schema: Some(db_name),
                name: tname,
                kind: if is_view {
                    TableKind::View
                } else {
                    TableKind::Table
                },
                row_count_estimate: row_est,
                columns: cols,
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

        let routine_scope = if self.database.is_empty() {
            "ROUTINE_SCHEMA NOT IN ('sys', 'mysql', 'information_schema', 'performance_schema')"
                .to_string()
        } else {
            format!("ROUTINE_SCHEMA = '{}'", self.database.replace('\'', "''"))
        };
        let trigger_scope = if self.database.is_empty() {
            "TRIGGER_SCHEMA NOT IN ('sys', 'mysql', 'information_schema', 'performance_schema')"
                .to_string()
        } else {
            format!("TRIGGER_SCHEMA = '{}'", self.database.replace('\'', "''"))
        };
        let event_scope = if self.database.is_empty() {
            "EVENT_SCHEMA NOT IN ('sys', 'mysql', 'information_schema', 'performance_schema')"
                .to_string()
        } else {
            format!("EVENT_SCHEMA = '{}'", self.database.replace('\'', "''"))
        };

        let idx_sql = format!(
            "SELECT TABLE_SCHEMA, TABLE_NAME, INDEX_NAME, NON_UNIQUE,
                    GROUP_CONCAT(COLUMN_NAME ORDER BY SEQ_IN_INDEX SEPARATOR ','),
                    INDEX_TYPE
             FROM information_schema.STATISTICS
             WHERE {db_filter}
             GROUP BY TABLE_SCHEMA, TABLE_NAME, INDEX_NAME, NON_UNIQUE, INDEX_TYPE
             LIMIT 500"
        );
        let fk_sql = format!(
            "SELECT TABLE_SCHEMA, TABLE_NAME, CONSTRAINT_NAME, COLUMN_NAME,
                    REFERENCED_TABLE_SCHEMA, REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME
             FROM information_schema.KEY_COLUMN_USAGE
             WHERE {db_filter} AND REFERENCED_TABLE_NAME IS NOT NULL
             LIMIT 400"
        );

        let idx_rows: Vec<(String, String, String, i64, Option<String>, Option<String>)> =
            tokio::time::timeout(Duration::from_secs(6), conn.query(idx_sql))
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default();
        let fk_rows: Vec<(String, String, String, String, Option<String>, String, String)> =
            tokio::time::timeout(Duration::from_secs(6), conn.query(fk_sql))
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default();
        let routine_rows: Vec<(String, String, String, Option<String>)> = tokio::time::timeout(
            Duration::from_secs(5),
            conn.query(format!(
                "SELECT ROUTINE_SCHEMA, ROUTINE_NAME, ROUTINE_TYPE, ROUTINE_DEFINITION
                 FROM information_schema.ROUTINES
                 WHERE {routine_scope}
                 LIMIT 300"
            )),
        )
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_default();
        let trg_rows: Vec<(String, String, String, String, String, Option<String>)> =
            tokio::time::timeout(
                Duration::from_secs(5),
                conn.query(format!(
                    "SELECT TRIGGER_SCHEMA, EVENT_OBJECT_TABLE, TRIGGER_NAME, ACTION_TIMING, EVENT_MANIPULATION, ACTION_STATEMENT
                     FROM information_schema.TRIGGERS
                     WHERE {trigger_scope}
                     LIMIT 250"
                )),
            )
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default();
        let event_rows: Vec<(String, String, Option<String>, Option<String>)> =
            tokio::time::timeout(
                Duration::from_secs(4),
                conn.query(format!(
                    "SELECT EVENT_SCHEMA, EVENT_NAME, STATUS, CAST(INTERVAL_VALUE AS CHAR)
                     FROM information_schema.EVENTS
                     WHERE {event_scope}
                     LIMIT 100"
                )),
            )
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default();
        let user_rows: Vec<(String, String)> = tokio::time::timeout(
            Duration::from_secs(4),
            conn.query("SELECT DISTINCT User, Host FROM mysql.user ORDER BY User, Host LIMIT 150"),
        )
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_default();

        for (rschema, rname, rtype, rdef) in routine_rows {
            let entry = dbs.entry(rschema.clone()).or_insert_with(|| SchemaInfo {
                name: rschema.clone(),
                ..Default::default()
            });
            entry.routines.push(RoutineInfo {
                schema: Some(rschema),
                name: rname,
                kind: if rtype.eq_ignore_ascii_case("PROCEDURE") {
                    RoutineKind::Procedure
                } else {
                    RoutineKind::Function
                },
                language: Some("SQL".to_string()),
                return_type: None,
                params: Vec::new(),
                definition: rdef,
            });
        }

        for (s, t, iname, non_uniq, cols, itype) in idx_rows {
            if let Some(sc) = dbs.get_mut(&s)
                && let Some(tbl) = sc.tables.iter_mut().find(|tbl| tbl.name == t)
            {
                tbl.indexes.push(IndexInfo {
                    name: iname,
                    columns: cols
                        .unwrap_or_default()
                        .split(',')
                        .filter(|c| !c.is_empty())
                        .map(|c| c.to_string())
                        .collect(),
                    unique: non_uniq == 0,
                    index_type: itype,
                });
            }
        }

        for (s, t, trname, timing, event, def) in trg_rows {
            if let Some(sc) = dbs.get_mut(&s)
                && let Some(tbl) = sc.tables.iter_mut().find(|tbl| tbl.name == t)
            {
                tbl.triggers.push(TriggerInfo {
                    name: trname,
                    timing,
                    event,
                    definition: def,
                });
            }
        }

        for (s, t, cname, col, rs, rt, rc) in fk_rows {
            if let Some(sc) = dbs.get_mut(&s)
                && let Some(tbl) = sc.tables.iter_mut().find(|tbl| tbl.name == t)
            {
                tbl.foreign_keys.push(ForeignKeyInfo {
                    name: cname,
                    column: col,
                    ref_schema: rs,
                    ref_table: rt,
                    ref_column: rc,
                    on_update: None,
                    on_delete: None,
                });
            }
        }

        let mut events_by_db: BTreeMap<String, Vec<DbEventInfo>> = BTreeMap::new();
        for (eschema, ename, status, interval) in event_rows {
            dbs.entry(eschema.clone()).or_insert_with(|| SchemaInfo {
                name: eschema.clone(),
                ..Default::default()
            });
            events_by_db.entry(eschema).or_default().push(DbEventInfo {
                name: ename,
                status,
                interval,
            });
        }

        let roles = user_rows
            .into_iter()
            .filter(|(u, _)| !u.is_empty())
            .map(|(u, host)| RoleInfo {
                name: format!("'{u}'@'{host}'"),
                can_login: true,
                is_superuser: u == "root",
            })
            .collect();

        let is_maria = version.to_ascii_lowercase().contains("mariadb");
        Ok(CatalogSnapshot {
            server_version: version,
            server_product: if is_maria { "MariaDB" } else { "MySQL" }.to_string(),
            databases: dbs
                .into_iter()
                .map(|(name, schema)| {
                    let events = events_by_db.remove(&name).unwrap_or_default();
                    DatabaseInfo {
                        name,
                        schemas: vec![schema],
                        events,
                        ..Default::default()
                    }
                })
                .collect(),
            roles,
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
                "SELECT" | "WITH" | "SHOW" | "EXPLAIN" | "DESCRIBE" | "DESC"
            )
        {
            anyhow::bail!("Connection is in Read-Only mode.");
        }

        let mut conn = tokio::time::timeout(self.query_timeout, self.pool.get_conn())
            .await
            .context("MySQL connection acquisition timed out")??;
        let mut res = tokio::time::timeout(self.query_timeout, conn.query_iter(trimmed))
            .await
            .context("MySQL query execution timed out")??;
        let cols_ref = res.columns_ref();
        if cols_ref.is_empty() {
            let affected = res.affected_rows();
            return Ok(QueryResult::command_ok(
                affected,
                started.elapsed().as_secs_f64() * 1000.0,
                "MySQL statement executed",
            ));
        }

        let columns: Vec<ColumnMeta> = cols_ref
            .iter()
            .map(|c| {
                ColumnMeta::simple(
                    c.name_str().to_string(),
                    format!("{:?}", c.column_type()),
                )
            })
            .collect();

        let mut grid = GridData::with_capacity(columns.len(), max_rows.min(1024));
        let mut has_more = false;
        let col_len = columns.len();
        tokio::time::timeout(
            self.query_timeout,
            res.for_each(|row| {
                if grid.row_count >= max_rows {
                    has_more = true;
                    return;
                }
                let mut vals = Vec::with_capacity(col_len);
                for i in 0..col_len {
                    vals.push(decode_mysql_value(row.as_ref(i)));
                }
                grid.push_row(vals);
            }),
        )
        .await
        .context("MySQL result stream timed out")??;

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
    }

    async fn fetch_table_page(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        let target = self.engine.quote_table_ref(schema, table);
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
        Ok(res.to_markdown())
    }

    async fn get_object_ddl(
        &self,
        kind: ObjectKind,
        schema: Option<&str>,
        name: &str,
    ) -> Result<String> {
        let target = self.engine.quote_table_ref(schema, name);
        let q = match kind {
            ObjectKind::Routine => format!("SHOW CREATE PROCEDURE {target}"),
            _ => format!("SHOW CREATE TABLE {target}"),
        };
        let res = self.execute(&q, 1).await?;
        Ok(res
            .grid
            .get(0, 1)
            .or_else(|| res.grid.get(0, 2))
            .map(Value::display_full)
            .unwrap_or_else(|| format!("-- DDL unavailable for {name}")))
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        if self.read_only {
            anyhow::bail!("Connection is in Read-Only mode.");
        }
        let mut conn = self.pool.get_conn().await?;
        let mut tx = conn.start_transaction(Default::default()).await?;
        for stmt in statements {
            tx.query_drop(stmt).await?;
        }
        tx.commit().await?;
        Ok(statements.len() as u64)
    }

    async fn close(&self) -> Result<()> {
        self.pool.clone().disconnect().await?;
        Ok(())
    }
}

fn decode_mysql_value(val: Option<&MyValue>) -> Value {
    match val {
        None | Some(MyValue::NULL) => Value::Null,
        Some(MyValue::Int(i)) => Value::I64(*i),
        Some(MyValue::UInt(u)) => Value::I64(*u as i64),
        Some(MyValue::Float(f)) => Value::F64(*f as f64),
        Some(MyValue::Double(d)) => Value::F64(*d),
        Some(MyValue::Bytes(b)) => {
            if let Ok(s) = std::str::from_utf8(b) {
                Value::Text(s.to_compact_string())
            } else {
                Value::Bytes(Arc::from(b.as_slice()))
            }
        }
        Some(MyValue::Date(y, m, d, h, min, s, us)) => Value::DateTime(
            format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02}.{us:06}").to_compact_string(),
        ),
        Some(MyValue::Time(neg, d, h, m, s, us)) => {
            let sign = if *neg { "-" } else { "" };
            Value::DateTime(format!("{sign}{d}d {h:02}:{m:02}:{s:02}.{us:06}").to_compact_string())
        }
    }
}
