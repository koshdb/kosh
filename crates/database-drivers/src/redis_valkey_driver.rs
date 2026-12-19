use anyhow::{Context, Result};
use async_trait::async_trait;
use compact_str::ToCompactString;
use redis::aio::MultiplexedConnection;
use redis::{Client, ConnectionAddr, ConnectionInfo, IntoConnectionInfo, RedisConnectionInfo, Value as RedisValue};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::Mutex;
use database_domain::{
    CatalogSnapshot, ColumnMeta, ConnectionProfile, DatabaseInfo, EngineKind, GridData,
    KeyNamespaceInfo, QueryResult, SchemaInfo, Value,
};

use crate::session_manager::{DatabaseSession, ObjectKind, connect_timeout_for, ensure_tls_crypto_provider};

pub struct RedisValkeySession {
    conn: Mutex<Option<MultiplexedConnection>>,
    engine: EngineKind,
    database: String,
    read_only: bool,
}

fn redis_connection_info(profile: &ConnectionProfile) -> Result<ConnectionInfo> {
    let strict = profile.tls_mode.requires_tls();
    if let Some(uri) = profile.uri.as_deref().filter(|uri| !uri.is_empty()) {
        let info = uri.into_connection_info().context("Invalid Redis/Valkey connection URL")?;
        anyhow::ensure!(
            !strict || matches!(info.addr(), ConnectionAddr::TcpTls { insecure: false, .. }),
            "This profile requires a rediss:// URL with certificate verification"
        );
        return Ok(info);
    }
    let host = profile.host.clone();
    let port = profile.effective_port();
    let addr = if strict {
        ConnectionAddr::TcpTls { host, port, insecure: false, tls_params: None }
    } else {
        ConnectionAddr::Tcp(host, port)
    };
    let mut auth = RedisConnectionInfo::default();
    if !profile.database.is_empty() {
        let db = profile.database.parse::<u32>().context("Expected a numeric Redis database")?;
        auth = auth.set_db(i64::from(db));
    }
    if !profile.username.is_empty() {
        auth = auth.set_username(&profile.username);
    }
    if !profile.password.is_empty() {
        auth = auth.set_password(&profile.password);
    }
    Ok(addr.into_connection_info()?.set_redis_settings(auth))
}

impl RedisValkeySession {
    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        ensure_tls_crypto_provider();
        let conn_timeout = connect_timeout_for(profile);
        let client = Client::open(redis_connection_info(profile)?)?;
        let mut conn = tokio::time::timeout(
            conn_timeout,
            client.get_multiplexed_async_connection(),
        )
        .await
        .context("Redis/Valkey connection timed out")?
        .context("Failed connecting to Redis/Valkey server")?;

        let _: String = tokio::time::timeout(
            conn_timeout,
            redis::cmd("PING").query_async(&mut conn),
        )
        .await
        .context("Redis/Valkey PING timed out")??;

        Ok(Self {
            conn: Mutex::new(Some(conn)),
            engine: profile.engine.clone(),
            database: profile.database.clone(),
            read_only: profile.read_only,
        })
    }
}

#[async_trait]
impl DatabaseSession for RedisValkeySession {
    fn engine(&self) -> &EngineKind {
        &self.engine
    }

    async fn ping(&self) -> Result<()> {
        let mut guard = self.conn.lock().await;
        let conn = guard.as_mut().context("Redis session disconnected")?;
        let _: String = redis::cmd("PING").query_async(conn).await?;
        Ok(())
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        let mut guard = self.conn.lock().await;
        let conn = guard.as_mut().context("Redis session disconnected")?;
        let info_str: String = redis::cmd("INFO")
            .arg("server")
            .query_async(conn)
            .await
            .unwrap_or_default();

        let info_ks: String = redis::cmd("INFO")
            .arg("keyspace")
            .query_async(conn)
            .await
            .unwrap_or_default();

        let is_valkey = info_str.contains("valkey_version") || self.engine == EngineKind::Valkey;
        let version = info_str
            .lines()
            .find(|l| l.starts_with("valkey_version:") || l.starts_with("redis_version:"))
            .and_then(|l| l.split_once(':'))
            .map(|(_, v)| v.trim().to_string())
            .unwrap_or_else(|| "7.x".to_string());

        let (_, keys): (u64, Vec<String>) = redis::cmd("SCAN")
            .arg(0)
            .arg("MATCH")
            .arg("*")
            .arg("COUNT")
            .arg(250)
            .query_async(conn)
            .await
            .unwrap_or((0, Vec::new()));

        let mut types_pipe = redis::pipe();
        let typed_count = keys.len().min(80);
        for key in &keys[..typed_count] {
            types_pipe.cmd("TYPE").arg(key);
        }
        let key_types_res: Vec<String> = if typed_count > 0 {
            types_pipe.query_async(conn).await.unwrap_or_default()
        } else {
            Vec::new()
        };

        let mut grouped: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for (ix, key) in keys.into_iter().enumerate() {
            let prefix = key
                .split_once(':')
                .map(|(p, _)| format!("{p}:*"))
                .unwrap_or_else(|| "(root)".to_string());
            let ktype = key_types_res
                .get(ix)
                .map(|t| t.trim().to_ascii_uppercase())
                .filter(|t| !t.is_empty() && t != "NONE")
                .unwrap_or_else(|| "KEY".to_string());
            grouped.entry(prefix).or_default().push((key, ktype));
        }

        let key_namespaces: Vec<KeyNamespaceInfo> = grouped
            .into_iter()
            .map(|(prefix, items)| {
                let count = items.len();
                let mut sample_keys = Vec::with_capacity(count);
                let mut key_types = Vec::with_capacity(count);
                for (k, t) in items {
                    sample_keys.push(k);
                    key_types.push(t);
                }
                KeyNamespaceInfo {
                    prefix,
                    sample_keys,
                    estimated_count: count,
                    key_types,
                }
            })
            .collect();

        let active_db = format!(
            "db{}",
            if self.database.is_empty() {
                "0"
            } else {
                self.database.as_str()
            }
        );

        let mut databases = vec![DatabaseInfo {
            name: active_db.clone(),
            schemas: vec![SchemaInfo {
                name: "keyspace".to_string(),
                key_namespaces,
                ..Default::default()
            }],
            ..Default::default()
        }];

        for line in info_ks.lines() {
            if let Some((db_name, rest)) = line.split_once(':')
                && db_name.starts_with("db")
                && db_name != active_db
            {
                let count_hint = rest
                    .split(',')
                    .find_map(|part| part.strip_prefix("keys="))
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(0);
                databases.push(DatabaseInfo {
                    name: db_name.trim().to_string(),
                    schemas: vec![SchemaInfo {
                        name: "keyspace".to_string(),
                        key_namespaces: vec![KeyNamespaceInfo {
                            prefix: format!("{db_name} ({count_hint} keys)"),
                            sample_keys: Vec::new(),
                            estimated_count: count_hint,
                            key_types: Vec::new(),
                        }],
                        ..Default::default()
                    }],
                    ..Default::default()
                });
            }
        }

        Ok(CatalogSnapshot {
            server_version: version,
            server_product: if is_valkey { "Valkey" } else { "Redis" }.to_string(),
            databases,
            ..Default::default()
        })
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        let started = Instant::now();
        let args = split_shell_args(query)?;
        if args.is_empty() {
            return Ok(QueryResult::empty());
        }
        let cmd_name = args[0].to_ascii_uppercase();
        if self.read_only
            && !matches!(
                cmd_name.as_str(),
                "GET"
                    | "MGET"
                    | "HGET"
                    | "HGETALL"
                    | "LRANGE"
                    | "SMEMBERS"
                    | "ZRANGE"
                    | "SCAN"
                    | "KEYS"
                    | "TYPE"
                    | "TTL"
                    | "PTTL"
                    | "EXISTS"
                    | "DBSIZE"
                    | "INFO"
                    | "PING"
                    | "XRANGE"
                    | "CLIENT"
            )
        {
            anyhow::bail!("Connection is in Read-Only mode: command '{cmd_name}' blocked.");
        }

        let mut cmd = redis::cmd(&cmd_name);
        for arg in &args[1..] {
            cmd.arg(arg);
        }

        let mut guard = self.conn.lock().await;
        let conn = guard.as_mut().context("Redis session disconnected")?;
        let reply: RedisValue = cmd.query_async(conn).await?;
        Ok(redis_value_to_result(
            reply,
            max_rows,
            started.elapsed().as_secs_f64() * 1000.0,
        ))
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
        _schema: Option<&str>,
        table: &str,
        where_clause: Option<&str>,
        _offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        // `table` represents either a key namespace prefix (e.g. `user:*`) or a custom filter MATCH pattern.
        let pattern = if let Some(custom) = where_clause.map(str::trim).filter(|s| !s.is_empty()) {
            custom.to_string()
        } else if table.ends_with('*') {
            table.to_string()
        } else {
            format!("{table}*")
        };
        let started = Instant::now();
        let mut guard = self.conn.lock().await;
        let conn = guard.as_mut().context("Redis session disconnected")?;
        let (_, keys): (u64, Vec<String>) = redis::cmd("SCAN")
            .arg(0)
            .arg("MATCH")
            .arg(&pattern)
            .arg("COUNT")
            .arg(limit.min(500))
            .query_async(conn)
            .await?;

        let columns = vec![
            ColumnMeta::simple("key", "KEY"),
            ColumnMeta::simple("type", "TYPE"),
            ColumnMeta::simple("ttl_sec", "INT"),
            ColumnMeta::simple("value", "TEXT"),
        ];
        let keys: Vec<_> = keys.into_iter().take(limit.min(500)).collect();
        let mut grid = GridData::with_capacity(4, keys.len());
        let mut metadata = redis::pipe();
        for key in &keys {
            metadata.cmd("TYPE").arg(key).cmd("TTL").arg(key);
        }
        let types: Vec<(String, i64)> = if keys.is_empty() {
            Vec::new()
        } else {
            metadata.query_async(conn).await?
        };
        for (key, (ktype, ttl)) in keys.into_iter().zip(types) {
            // Never download entire collections or large values to paint a preview.
            let preview = match ktype.as_str() {
                "string" => {
                    let bytes: Vec<u8> = redis::cmd("GETRANGE").arg(&key).arg(0).arg(4096)
                        .query_async(conn).await.unwrap_or_default();
                    let mut text = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).into_owned();
                    if bytes.len() > 4096 {
                        text.push('…');
                    }
                    text
                }
                "hash" | "list" | "set" | "zset" => {
                    let command = match ktype.as_str() {
                        "hash" => "HLEN",
                        "list" => "LLEN",
                        "set" => "SCARD",
                        _ => "ZCARD",
                    };
                    match redis::cmd(command).arg(&key).query_async::<u64>(conn).await {
                        Ok(n) => format!("<{ktype}: {n} items>"),
                        Err(_) => format!("<{ktype}>"),
                    }
                }
                _ => format!("<{ktype}>"),
            };

            grid.push_row(vec![
                Value::Text(key.to_compact_string()),
                Value::Text(ktype.to_compact_string()),
                Value::I64(ttl),
                Value::Text(preview.to_compact_string()),
            ]);
        }

        Ok(QueryResult {
            columns,
            grid,
            affected_rows: None,
            execution_time_ms: started.elapsed().as_secs_f64() * 1000.0,
            total_estimated_rows: None,
            page_offset: 0,
            has_more: false,
            source_table: None,
            warnings: Vec::new(),
            messages: Vec::new(),
            explain_plan: None,
        })
    }

    async fn explain(&self, query: &str) -> Result<String> {
        Ok(format!(
            "Redis/Valkey command: {query}\nTip: Use SCAN instead of KEYS in production."
        ))
    }

    async fn get_object_ddl(
        &self,
        _kind: ObjectKind,
        _schema: Option<&str>,
        name: &str,
    ) -> Result<String> {
        Ok(format!("# Redis/Valkey Key Pattern: {name}\nSCAN 0 MATCH {name} COUNT 100"))
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        for stmt in statements {
            let _ = self.execute(stmt, 10).await?;
        }
        Ok(statements.len() as u64)
    }

    async fn close(&self) -> Result<()> {
        self.conn.lock().await.take();
        Ok(())
    }
}

fn redis_value_to_result(val: RedisValue, max_rows: usize, elapsed_ms: f64) -> QueryResult {
    let columns = vec![
        ColumnMeta::simple("index", "INT"),
        ColumnMeta::simple("value", "TEXT"),
    ];
    let mut grid = GridData::with_capacity(2, 16);
    match val {
        RedisValue::Array(items) => {
            for (idx, item) in items.into_iter().take(max_rows).enumerate() {
                grid.push_row(vec![
                    Value::I64(idx as i64),
                    format_redis_scalar(item),
                ]);
            }
        }
        other => {
            grid.push_row(vec![Value::I64(0), format_redis_scalar(other)]);
        }
    }
    QueryResult {
        columns,
        grid,
        affected_rows: None,
        execution_time_ms: elapsed_ms,
        total_estimated_rows: None,
        page_offset: 0,
        has_more: false,
        source_table: None,
        warnings: Vec::new(),
        messages: Vec::new(),
        explain_plan: None,
    }
}

fn format_redis_scalar(val: RedisValue) -> Value {
    match val {
        RedisValue::Nil => Value::Null,
        RedisValue::Int(i) => Value::I64(i),
        RedisValue::BulkString(b) => Value::Text(String::from_utf8_lossy(&b).to_compact_string()),
        RedisValue::SimpleString(s) => Value::Text(s.to_compact_string()),
        RedisValue::Okay => Value::Text("OK".into()),
        RedisValue::Double(f) => Value::F64(f),
        RedisValue::Boolean(b) => Value::Bool(b),
        RedisValue::Array(arr) => {
            let items: Vec<String> = arr
                .into_iter()
                .map(|v| format_redis_scalar(v).display_full())
                .collect();
            Value::Json(Arc::from(
                serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string()),
            ))
        }
        other => Value::Text(format!("{other:?}").to_compact_string()),
    }
}

fn split_shell_args(input: &str) -> Result<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quote: Option<char> = None;
    let mut escape = false;

    for ch in input.chars() {
        if escape {
            current.push(ch);
            escape = false;
            continue;
        }
        if ch == '\\' {
            escape = true;
            continue;
        }
        if let Some(q) = in_quote {
            if ch == q {
                in_quote = None;
            } else {
                current.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            in_quote = Some(ch);
        } else if ch.is_whitespace() {
            if !current.is_empty() {
                args.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    Ok(args)
}

#[cfg(test)]
mod connection_tests {
    use super::*;
    use database_domain::TlsMode;

    #[test]
    fn strict_redis_transport_keeps_secrets_out_of_the_endpoint() {
        let mut profile = ConnectionProfile::new("fixture", EngineKind::Valkey);
        profile.tls_mode = TlsMode::Require;
        profile.username = "hello@host".into();
        profile.password = "a:b/?#@%".into();
        profile.database = "5".into();
        let info = redis_connection_info(&profile).unwrap();
        assert!(matches!(info.addr(), ConnectionAddr::TcpTls { insecure: false, .. }));
        assert_eq!(info.redis_settings().username(), Some("hello@host"));
        assert_eq!(info.redis_settings().password(), Some("a:b/?#@%"));
        assert_eq!(info.redis_settings().db(), 5);
        for url in ["redis://localhost:6379", "rediss://localhost:6379/#insecure"] {
            profile.uri = Some(url.into());
            assert!(redis_connection_info(&profile).is_err());
        }
        for url in ["rediss://localhost:6379/0", "valkeys://localhost:6379/0"] {
            profile.uri = Some(url.into());
            assert!(redis_connection_info(&profile).is_ok());
        }
    }
}
