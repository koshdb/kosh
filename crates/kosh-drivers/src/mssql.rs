use anyhow::{Context, Result};
use async_trait::async_trait;
use compact_str::ToCompactString;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;
use tiberius::{AuthMethod, Client, ColumnData, Config, EncryptionLevel, Row};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};
use kosh_core::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DatabaseInfo, EngineKind,
    GridData, QueryResult, RoutineInfo, RoutineKind, SchemaInfo, TableInfo, TableKind, TableRef,
    TlsMode, Value,
};

use crate::driver::{DatabaseSession, ObjectKind, connect_timeout_for, ensure_tls_crypto_provider};

pub struct MssqlSession {
    client: Mutex<Client<Compat<TcpStream>>>,
    engine: EngineKind,
    database: String,
    read_only: bool,
}

impl MssqlSession {
    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        ensure_tls_crypto_provider();
        let conn_timeout = connect_timeout_for(profile);
        let mut config = Config::new();
        config.host(&profile.host);
        config.port(profile.effective_port());
        config.authentication(AuthMethod::sql_server(
            &profile.username,
            &profile.password,
        ));
        if !profile.database.is_empty() {
            config.database(&profile.database);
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
        let client = tokio::time::timeout(
            conn_timeout,
            Client::connect(config, tcp.compat_write()),
        )
        .await
        .context("SQL Server TDS handshake timed out")?
        .context("SQL Server TDS handshake failed")?;

        Ok(Self {
            client: Mutex::new(client),
            engine: EngineKind::SqlServer,
            database: profile.database.clone(),
            read_only: profile.read_only,
        })
    }
}

#[async_trait]
impl DatabaseSession for MssqlSession {
    fn engine(&self) -> &EngineKind {
        &self.engine
    }

    async fn ping(&self) -> Result<()> {
        let mut client = self.client.lock().await;
        let _ = client.simple_query("SELECT 1").await?.into_first_result().await?;
        Ok(())
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        let mut client = self.client.lock().await;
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

        Ok(CatalogSnapshot {
            server_version: version,
            server_product: "Microsoft SQL Server".to_string(),
            databases: vec![DatabaseInfo {
                name: if self.database.is_empty() {
                    "master".to_string()
                } else {
                    self.database.clone()
                },
                schemas: schemas.into_values().collect(),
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
                "SELECT" | "WITH"
            )
        {
            anyhow::bail!("Connection is in Read-Only mode.");
        }

        let mut client = self.client.lock().await;
        let stream = client.simple_query(trimmed).await?;
        let rows = stream.into_first_result().await?;
        if rows.is_empty() {
            return Ok(QueryResult::command_ok(
                0,
                started.elapsed().as_secs_f64() * 1000.0,
                "T-SQL executed",
            ));
        }

        let columns: Vec<ColumnMeta> = rows[0]
            .columns()
            .iter()
            .map(|c| ColumnMeta::simple(c.name(), format!("{:?}", c.column_type())))
            .collect();

        let has_more = rows.len() > max_rows;
        let mut grid = GridData::with_capacity(columns.len(), rows.len().min(max_rows));
        for row in rows.into_iter().take(max_rows) {
            let mut vals = Vec::with_capacity(columns.len());
            for i in 0..columns.len() {
                vals.push(decode_tds_value(&row, i));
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
    }

    async fn fetch_table_page(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        let target = self.engine.quote_table_ref(schema, table);
        let sql = format!(
            "SELECT * FROM {target} ORDER BY (SELECT NULL) OFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY"
        );
        let mut res = self.execute(&sql, limit).await?;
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
        let mut client = self.client.lock().await;
        let row = client
            .simple_query(format!(
                "SELECT OBJECT_DEFINITION(OBJECT_ID('{}'))",
                full.replace('\'', "''")
            ))
            .await?
            .into_row()
            .await?;
        Ok(row
            .and_then(|r| r.get::<&str, _>(0).map(ToString::to_string))
            .unwrap_or_else(|| format!("-- DDL unavailable for {full}")))
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        if self.read_only {
            anyhow::bail!("Connection is in Read-Only mode.");
        }
        let mut client = self.client.lock().await;
        let batch = format!("BEGIN TRANSACTION;\n{}\nCOMMIT TRANSACTION;", statements.join("\n"));
        client.simple_query(&batch).await?.into_results().await?;
        Ok(statements.len() as u64)
    }

    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

fn decode_tds_value(row: &Row, idx: usize) -> Value {
    match row.try_get::<ColumnData<'_>, _>(idx) {
        Ok(Some(data)) => match data {
            ColumnData::U8(Some(v)) => Value::I64(v as i64),
            ColumnData::I16(Some(v)) => Value::I64(v as i64),
            ColumnData::I32(Some(v)) => Value::I64(v as i64),
            ColumnData::I64(Some(v)) => Value::I64(v),
            ColumnData::F32(Some(v)) => Value::F64(v as f64),
            ColumnData::F64(Some(v)) => Value::F64(v),
            ColumnData::Bit(Some(v)) => Value::Bool(v),
            ColumnData::String(Some(s)) => Value::Text(s.as_ref().to_compact_string()),
            ColumnData::Guid(Some(u)) => Value::Uuid(*u.as_bytes()),
            ColumnData::Binary(Some(b)) => Value::Bytes(Arc::from(b.as_ref())),
            ColumnData::Numeric(Some(n)) => Value::Decimal(n.to_string().to_compact_string()),
            _ => Value::Null,
        },
        _ => Value::Null,
    }
}
