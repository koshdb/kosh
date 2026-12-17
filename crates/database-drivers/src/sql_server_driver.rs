use anyhow::{Context, Result};
use async_trait::async_trait;
use compact_str::ToCompactString;
use parking_lot::RwLock;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tiberius::{AuthMethod, Client, ColumnData, Config, EncryptionLevel, Row};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};
use database_domain::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DatabaseInfo, EngineKind,
    GridData, QueryResult, RoutineInfo, RoutineKind, SchemaInfo, TableInfo, TableKind, TableRef,
    TlsMode, Value,
};

use crate::session_manager::{
    DatabaseSession, ObjectKind, connect_timeout_for, ensure_tls_crypto_provider,
    query_timeout_for, split_sql_statements,
};

struct MssqlConnHolder {
    closed: bool,
    client: Option<Client<Compat<TcpStream>>>,
    applied_database: Option<String>,
}

pub struct MssqlSession {
    profile: ConnectionProfile,
    conn: Mutex<MssqlConnHolder>,
    engine: EngineKind,
    active_db: RwLock<Option<String>>,
    read_only: bool,
    query_timeout: Duration,
}

fn quote_mssql_ident(ident: &str) -> String {
    format!("[{}]", ident.replace(']', "]]"))
}

fn extract_tsql_use_target(stmt: &str) -> Option<String> {
    let trimmed = stmt.trim().trim_end_matches(';').trim();
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    if !parts.next()?.eq_ignore_ascii_case("USE") {
        return None;
    }
    let rest = parts.next()?.trim();
    let unquoted = rest
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .or_else(|| rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
        .unwrap_or(rest)
        .trim();
    (!unquoted.is_empty()).then(|| unquoted.to_string())
}

fn is_mssql_reconnectable_error(err: &tiberius::error::Error) -> bool {
    let lower = err.to_string().to_ascii_lowercase();
    lower.contains("broken pipe")
        || lower.contains("unexpected eof")
        || lower.contains("connection reset")
        || lower.contains("connection aborted")
        || matches!(err, tiberius::error::Error::Io { .. })
}

impl MssqlSession {
    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        ensure_tls_crypto_provider();
        let query_timeout = query_timeout_for(profile);
        let initial_db = (!profile.database.trim().is_empty())
            .then(|| profile.database.trim().to_string());
        let client = Self::open_raw_client(profile, initial_db.as_deref()).await?;
        Ok(Self {
            profile: profile.clone(),
            conn: Mutex::new(MssqlConnHolder {
                closed: false,
                client: Some(client),
                applied_database: initial_db.clone(),
            }),
            engine: EngineKind::SqlServer,
            active_db: RwLock::new(initial_db),
            read_only: profile.read_only,
            query_timeout,
        })
    }

    async fn open_raw_client(
        profile: &ConnectionProfile,
        target_db: Option<&str>,
    ) -> Result<Client<Compat<TcpStream>>> {
        let conn_timeout = connect_timeout_for(profile);
        let mut config = Config::new();
        config.host(&profile.host);
        config.port(profile.effective_port());
        config.authentication(AuthMethod::sql_server(
            &profile.username,
            &profile.password,
        ));
        if let Some(db) = target_db
            && !db.is_empty()
        {
            config.database(db);
        }
        match profile.tls_mode {
            TlsMode::Disable => config.encryption(EncryptionLevel::NotSupported),
            TlsMode::Prefer | TlsMode::Require => {
                config.encryption(EncryptionLevel::Required);
                config.trust_cert();
            }
            TlsMode::VerifyFull => config.encryption(EncryptionLevel::Required),
        }

        let tcp = tokio::time::timeout(conn_timeout, TcpStream::connect(config.get_addr()))
            .await
            .context("SQL Server TCP connection timed out")?
            .context("Failed connecting TCP socket to SQL Server")?;
        tcp.set_nodelay(true)?;
        let mut client = tokio::time::timeout(
            conn_timeout,
            Client::connect(config, tcp.compat_write()),
        )
        .await
        .context("SQL Server TDS handshake timed out")?
        .context("SQL Server TDS handshake failed")?;

        if let Some(db) = target_db
            && !db.is_empty()
        {
            let use_sql = format!("USE {}", quote_mssql_ident(db));
            let _ = client.simple_query(&use_sql).await?.into_results().await?;
        }
        Ok(client)
    }

    async fn ensure_ready_client<'a>(
        &self,
        holder: &'a mut MssqlConnHolder,
    ) -> Result<&'a mut Client<Compat<TcpStream>>> {
        let desired_db = self.active_db.read().clone();
        anyhow::ensure!(!holder.closed, "SQL Server session disconnected");
        if holder.client.is_none() {
            let client = Self::open_raw_client(&self.profile, desired_db.as_deref()).await?;
            holder.applied_database = desired_db;
            return Ok(holder.client.insert(client));
        }
        if let Some(db) = desired_db
            && holder.applied_database.as_deref() != Some(db.as_str())
        {
            let use_sql = format!("USE {}", quote_mssql_ident(&db));
            let ok = if let Some(c) = holder.client.as_mut() {
                c.simple_query(&use_sql)
                    .await
                    .ok()
                    .map(|_| true)
                    .unwrap_or(false)
            } else {
                false
            };
            if ok {
                if let Some(c) = holder.client.as_mut() {
                    let _ = c
                        .simple_query("SELECT 1")
                        .await
                        .ok();
                }
                holder.applied_database = Some(db);
            } else {
                holder.client.take();
                let client = Self::open_raw_client(&self.profile, Some(&db)).await?;
                holder.applied_database = Some(db);
                return Ok(holder.client.insert(client));
            }
        }
        Ok(holder.client.as_mut().expect("client open"))
    }
}

#[async_trait]
impl DatabaseSession for MssqlSession {
    fn engine(&self) -> &EngineKind {
        &self.engine
    }

    fn active_database(&self) -> Option<String> {
        self.active_db.read().clone()
    }

    async fn set_active_database(&self, database: &str) -> Result<()> {
        let trimmed = database.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        *self.active_db.write() = Some(trimmed.to_string());
        let mut guard = self.conn.lock().await;
        self.ensure_ready_client(&mut guard).await?;
        Ok(())
    }

    async fn ping(&self) -> Result<()> {
        let mut guard = self.conn.lock().await;
        let client = self.ensure_ready_client(&mut guard).await?;
        let _ = tokio::time::timeout(self.query_timeout, async {
            client.simple_query("SELECT 1").await?.into_first_result().await
        })
        .await
        .context("SQL Server ping timed out")??;
        Ok(())
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        let mut guard = self.conn.lock().await;
        let client = self.ensure_ready_client(&mut guard).await?;
        let version: String = client
            .simple_query("SELECT @@VERSION")
            .await?
            .into_row()
            .await?
            .and_then(|r| r.get::<&str, _>(0).map(ToString::to_string))
            .unwrap_or_else(|| "SQL Server".to_string());

        let tbl_rows = client
            .simple_query(
                "SELECT s.name, o.name, o.type
                 FROM sys.objects o
                 JOIN sys.schemas s ON s.schema_id = o.schema_id
                 WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0
                 ORDER BY s.name, o.name",
            )
            .await?
            .into_first_result()
            .await?;

        let col_rows = client
            .simple_query(
                "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, DATA_TYPE, IS_NULLABLE, COLUMN_DEFAULT
                 FROM INFORMATION_SCHEMA.COLUMNS
                 ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION",
            )
            .await?
            .into_first_result()
            .await?;

        let mut cols_map: BTreeMap<(String, String), Vec<ColumnInfo>> = BTreeMap::new();
        for r in col_rows {
            let sname = r.get::<&str, _>(0).unwrap_or("dbo").to_string();
            let tname = r.get::<&str, _>(1).unwrap_or("").to_string();
            let cname = r.get::<&str, _>(2).unwrap_or("").to_string();
            let dtype = r.get::<&str, _>(3).unwrap_or("").to_string();
            let nullable = r.get::<&str, _>(4).unwrap_or("YES") == "YES";
            let dflt = r.get::<&str, _>(5).map(ToString::to_string);
            cols_map.entry((sname, tname)).or_default().push(ColumnInfo {
                name: cname,
                data_type: dtype,
                nullable,
                default_value: dflt,
                is_primary_key: false,
                is_unique: false,
                auto_increment: false,
                comment: None,
            });
        }

        let mut schemas: BTreeMap<String, SchemaInfo> = BTreeMap::new();
        for r in tbl_rows {
            let sname = r.get::<&str, _>(0).unwrap_or("dbo").to_string();
            let tname = r.get::<&str, _>(1).unwrap_or("").to_string();
            let otype = r.get::<&str, _>(2).unwrap_or("U").trim();
            let is_view = otype == "V";
            let entry = schemas.entry(sname.clone()).or_insert_with(|| SchemaInfo {
                name: sname.clone(),
                ..Default::default()
            });
            let info = TableInfo {
                schema: Some(sname.clone()),
                name: tname.clone(),
                kind: if is_view {
                    TableKind::View
                } else {
                    TableKind::Table
                },
                row_count_estimate: None,
                columns: cols_map.remove(&(sname, tname)).unwrap_or_default(),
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

        // Stored procedures & functions
        if let Ok(proc_rows) = client
            .simple_query(
                "SELECT s.name, p.name, p.type, m.definition
                 FROM sys.objects p
                 JOIN sys.schemas s ON s.schema_id = p.schema_id
                 LEFT JOIN sys.sql_modules m ON m.object_id = p.object_id
                 WHERE p.type IN ('P', 'FN', 'TF', 'IF') AND p.is_ms_shipped = 0
                 ORDER BY s.name, p.name",
            )
            .await?
            .into_first_result()
            .await
        {
            for r in proc_rows {
                let sname = r.get::<&str, _>(0).unwrap_or("dbo").to_string();
                let pname = r.get::<&str, _>(1).unwrap_or("").to_string();
                let ptype = r.get::<&str, _>(2).unwrap_or("P").trim();
                let def = r.get::<&str, _>(3).map(ToString::to_string);
                let entry = schemas.entry(sname.clone()).or_insert_with(|| SchemaInfo {
                    name: sname.clone(),
                    ..Default::default()
                });
                entry.routines.push(RoutineInfo {
                    schema: Some(sname),
                    name: pname,
                    kind: if ptype == "P" {
                        RoutineKind::Procedure
                    } else {
                        RoutineKind::Function
                    },
                    language: Some("T-SQL".to_string()),
                    return_type: None,
                    params: Vec::new(),
                    definition: def,
                });
            }
        }

        let active_db = self
            .active_db
            .read()
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "master".to_string());
        Ok(CatalogSnapshot {
            server_version: version,
            server_product: "Microsoft SQL Server".to_string(),
            databases: vec![DatabaseInfo {
                name: active_db,
                schemas: schemas.into_values().collect(),
                ..Default::default()
            }],
            ..Default::default()
        })
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        let statements = split_sql_statements(query);
        if statements.is_empty() {
            return Ok(QueryResult::empty());
        }
        if self.read_only {
            for stmt in &statements {
                let head = stmt
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_uppercase();
                if !matches!(head.as_str(), "SELECT" | "WITH" | "USE") {
                    anyhow::bail!("Connection is in Read-Only mode.");
                }
            }
        }

        let mut guard = self.conn.lock().await;
        let mut last_result: Option<QueryResult> = None;
        for stmt in &statements {
            if let Some(target_db) = extract_tsql_use_target(stmt) {
                let started = Instant::now();
                let use_sql = format!("USE {}", quote_mssql_ident(&target_db));
                let client = self.ensure_ready_client(&mut guard).await?;
                let _ = tokio::time::timeout(self.query_timeout, async {
                    client.simple_query(&use_sql).await?.into_results().await
                })
                .await
                .context("SQL Server USE database timed out")??;
                guard.applied_database = Some(target_db.clone());
                *self.active_db.write() = Some(target_db.clone());
                last_result = Some(QueryResult::command_ok(
                    0,
                    started.elapsed().as_secs_f64() * 1000.0,
                    format!("Switched database to [{target_db}]"),
                ));
                continue;
            }
            last_result = Some(self.execute_single_with_retry(&mut guard, stmt, max_rows).await?);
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
        let sql = crate::session_manager::format_sql_table_page_query(
            &EngineKind::SqlServer,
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
        Ok(format!(
            "T-SQL Execution Plan hint: run SET SHOWPLAN_TEXT ON;\n{query}"
        ))
    }

    async fn get_object_ddl(
        &self,
        _kind: ObjectKind,
        schema: Option<&str>,
        name: &str,
    ) -> Result<String> {
        let full = match schema {
            Some(s) => format!("{s}.{name}"),
            None => name.to_string(),
        };
        let mut guard = self.conn.lock().await;
        let client = self.ensure_ready_client(&mut guard).await?;
        let row = tokio::time::timeout(self.query_timeout, async {
            client
                .simple_query(format!(
                    "SELECT OBJECT_DEFINITION(OBJECT_ID('{}'))",
                    full.replace('\'', "''")
                ))
                .await?
                .into_row()
                .await
        })
        .await
        .context("SQL Server DDL fetch timed out")??;
        Ok(row
            .and_then(|r| r.get::<&str, _>(0).map(ToString::to_string))
            .unwrap_or_else(|| format!("-- DDL unavailable for {full}")))
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        if self.read_only {
            anyhow::bail!("Connection is in Read-Only mode.");
        }
        let mut guard = self.conn.lock().await;
        let client = self.ensure_ready_client(&mut guard).await?;
        let batch = format!("BEGIN TRANSACTION;\n{}\nCOMMIT TRANSACTION;", statements.join("\n"));
        tokio::time::timeout(self.query_timeout, async {
            client.simple_query(&batch).await?.into_results().await
        })
        .await
        .context("SQL Server batch commit timed out")??;
        Ok(statements.len() as u64)
    }

    async fn close(&self) -> Result<()> {
        let mut guard = self.conn.lock().await;
        guard.closed = true;
        guard.applied_database = None;
        guard.client.take();
        Ok(())
    }
}

impl MssqlSession {
    async fn execute_single_with_retry(
        &self,
        guard: &mut MssqlConnHolder,
        stmt: &str,
        max_rows: usize,
    ) -> Result<QueryResult> {
        for attempt in 0..2 {
            let started = Instant::now();
            if attempt > 0 {
                guard.client.take();
                guard.applied_database = None;
            }
            let client = self.ensure_ready_client(guard).await?;
            let res = tokio::time::timeout(self.query_timeout, async {
                let stream = client.simple_query(stmt).await?;
                stream.into_first_result().await
            })
            .await
            .context("SQL Server query timed out")?;
            let rows = match res {
                Ok(r) => r,
                Err(err) if attempt == 0 && is_mssql_reconnectable_error(&err) => continue,
                Err(err) => return Err(err.into()),
            };
            if rows.is_empty() {
                return Ok(QueryResult::command_ok(
                    0,
                    started.elapsed().as_secs_f64() * 1000.0,
                    "T-SQL executed",
                ));
            }
            let col_types: Vec<tiberius::ColumnType> =
                rows[0].columns().iter().map(|c| c.column_type()).collect();
            let columns: Vec<ColumnMeta> = rows[0]
                .columns()
                .iter()
                .map(|c| ColumnMeta::simple(c.name(), format_mssql_column_type(c.column_type())))
                .collect();
            let has_more = rows.len() > max_rows;
            let mut grid = GridData::with_capacity(columns.len(), rows.len().min(max_rows));
            for row in rows.into_iter().take(max_rows) {
                let mut vals = Vec::with_capacity(columns.len());
                for (i, col_ty) in col_types.iter().copied().enumerate() {
                    vals.push(decode_tds_value(&row, i, col_ty));
                }
                grid.push_row(vals);
            }
            return Ok(QueryResult {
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
            });
        }
        anyhow::bail!("SQL Server query failed after reconnect retry")
    }
}

fn format_mssql_column_type(col_ty: tiberius::ColumnType) -> &'static str {
    use tiberius::ColumnType as CT;
    match col_ty {
        CT::Null => "NULL",
        CT::Bit | CT::Bitn => "BIT",
        CT::Int1 => "TINYINT",
        CT::Int2 => "SMALLINT",
        CT::Int4 => "INT",
        CT::Int8 | CT::Intn => "BIGINT",
        CT::Float4 => "REAL",
        CT::Float8 | CT::Floatn => "FLOAT",
        CT::Money | CT::Money4 => "MONEY",
        CT::Numericn | CT::Decimaln => "NUMERIC",
        CT::Guid => "UNIQUEIDENTIFIER",
        CT::Datetime | CT::Datetimen | CT::Datetime4 => "DATETIME",
        CT::Daten => "DATE",
        CT::Timen => "TIME",
        CT::Datetime2 => "DATETIME2",
        CT::DatetimeOffsetn => "DATETIMEOFFSET",
        CT::Xml => "XML",
        CT::Udt => "UDT",
        CT::NVarchar | CT::NChar | CT::NText => "NVARCHAR",
        CT::BigVarChar | CT::BigChar | CT::Text => "VARCHAR",
        CT::BigVarBin | CT::BigBinary | CT::Image => "VARBINARY",
        _ => "SQL_VARIANT",
    }
}

fn decode_tds_value(row: &Row, idx: usize, col_ty: tiberius::ColumnType) -> Value {
    use crate::spatial_and_type_codecs::{
        decode_mssql_spatial_to_wkt, format_mssql_date, format_mssql_datetime,
        format_mssql_datetimeoffset, format_mssql_smalldatetime, format_mssql_time,
    };

    match row.try_get::<ColumnData<'_>, _>(idx) {
        Ok(Some(data)) => match data {
            ColumnData::U8(Some(v)) => Value::I64(v as i64),
            ColumnData::I16(Some(v)) => Value::I64(v as i64),
            ColumnData::I32(Some(v)) => Value::I64(v as i64),
            ColumnData::I64(Some(v)) => Value::I64(v),
            ColumnData::F32(Some(v)) => Value::F64(v as f64),
            ColumnData::F64(Some(v)) => Value::F64(v),
            ColumnData::Bit(Some(v)) => Value::Bool(v),
            ColumnData::String(Some(s)) => {
                let raw = s.as_ref();
                let trimmed = raw.trim();
                if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
                    || (trimmed.starts_with('[') && trimmed.ends_with(']')))
                    && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
                {
                    Value::Json(Arc::from(raw))
                } else {
                    Value::Text(raw.to_compact_string())
                }
            }
            ColumnData::Guid(Some(u)) => Value::Uuid(*u.as_bytes()),
            ColumnData::Binary(Some(b)) => {
                if matches!(col_ty, tiberius::ColumnType::Udt)
                    && let Some(wkt) = decode_mssql_spatial_to_wkt(b.as_ref())
                {
                    Value::Text(wkt.to_compact_string())
                } else {
                    Value::Bytes(Arc::from(b.as_ref()))
                }
            }
            ColumnData::Numeric(Some(n)) => Value::Decimal(n.to_string().to_compact_string()),
            ColumnData::Xml(Some(x)) => Value::Text(x.as_ref().to_compact_string()),
            ColumnData::DateTime(Some(dt)) => {
                Value::DateTime(format_mssql_datetime(dt.days(), dt.seconds_fragments()).to_compact_string())
            }
            ColumnData::SmallDateTime(Some(dt)) => {
                Value::DateTime(format_mssql_smalldatetime(dt.days(), dt.seconds_fragments()).to_compact_string())
            }
            ColumnData::Date(Some(d)) => {
                Value::DateTime(format_mssql_date(d.days()).to_compact_string())
            }
            ColumnData::Time(Some(t)) => {
                Value::DateTime(format_mssql_time(t.increments(), t.scale()).to_compact_string())
            }
            ColumnData::DateTime2(Some(dt2)) => {
                let d = format_mssql_date(dt2.date().days());
                let t = format_mssql_time(dt2.time().increments(), dt2.time().scale());
                Value::DateTime(format!("{d} {t}").to_compact_string())
            }
            ColumnData::DateTimeOffset(Some(dto)) => {
                let dt2 = dto.datetime2();
                Value::DateTime(
                    format_mssql_datetimeoffset(
                        dt2.date().days(),
                        dt2.time().increments(),
                        dt2.time().scale(),
                        dto.offset(),
                    )
                    .to_compact_string(),
                )
            }
            _ => Value::Null,
        },
        _ => Value::Null,
    }
}
