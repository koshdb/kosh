use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::fmt;
use url::Url;

use crate::connection::{ConnectionProfile, TlsMode};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "driver_id")]
pub enum EngineKind {
    Sqlite,
    LibSql,
    DuckDb,
    PostgreSql,
    MySql,
    MariaDb,
    MongoDb,
    Redis,
    Valkey,
    ClickHouse,
    SqlServer,
    S3,
    RabbitMq,
    Jenkins,
    Kubernetes,
    External(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueryLanguage {
    Sql,
    MongoJson,
    RedisCommand,
    S3,
    Service,
}

impl EngineKind {
    pub fn all_builtin() -> &'static [EngineKind] {
        &[
            EngineKind::PostgreSql,
            EngineKind::MySql,
            EngineKind::MariaDb,
            EngineKind::Sqlite,
            EngineKind::LibSql,
            EngineKind::DuckDb,
            EngineKind::MongoDb,
            EngineKind::Redis,
            EngineKind::Valkey,
            EngineKind::ClickHouse,
            EngineKind::SqlServer,
            EngineKind::S3,
            EngineKind::RabbitMq,
            EngineKind::Jenkins,
            EngineKind::Kubernetes,
        ]
    }

    pub fn id(&self) -> &str {
        match self {
            EngineKind::Sqlite => "sqlite",
            EngineKind::LibSql => "libsql",
            EngineKind::DuckDb => "duckdb",
            EngineKind::PostgreSql => "postgresql",
            EngineKind::MySql => "mysql",
            EngineKind::MariaDb => "mariadb",
            EngineKind::MongoDb => "mongodb",
            EngineKind::Redis => "redis",
            EngineKind::Valkey => "valkey",
            EngineKind::ClickHouse => "clickhouse",
            EngineKind::SqlServer => "sqlserver",
            EngineKind::S3 => "s3",
            EngineKind::RabbitMq => "rabbitmq",
            EngineKind::Jenkins => "jenkins",
            EngineKind::Kubernetes => "kubernetes",
            EngineKind::External(id) => id.as_str(),
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            EngineKind::Sqlite => "SQLite",
            EngineKind::LibSql => "libSQL / Turso",
            EngineKind::DuckDb => "DuckDB",
            EngineKind::PostgreSql => "PostgreSQL",
            EngineKind::MySql => "MySQL",
            EngineKind::MariaDb => "MariaDB",
            EngineKind::MongoDb => "MongoDB",
            EngineKind::Redis => "Redis",
            EngineKind::Valkey => "Valkey",
            EngineKind::ClickHouse => "ClickHouse",
            EngineKind::SqlServer => "SQL Server",
            EngineKind::S3 => "Amazon S3",
            EngineKind::RabbitMq => "RabbitMQ",
            EngineKind::Jenkins => "Jenkins",
            EngineKind::Kubernetes => "Kubernetes",
            EngineKind::External(id) => id.as_str(),
        }
    }

    pub fn short_badge(&self) -> &str {
        match self {
            EngineKind::Sqlite => "SQLite",
            EngineKind::LibSql => "libSQL",
            EngineKind::DuckDb => "DuckDB",
            EngineKind::PostgreSql => "PG",
            EngineKind::MySql => "MySQL",
            EngineKind::MariaDb => "Maria",
            EngineKind::MongoDb => "Mongo",
            EngineKind::Redis => "Redis",
            EngineKind::Valkey => "Valkey",
            EngineKind::ClickHouse => "CH",
            EngineKind::SqlServer => "MSSQL",
            EngineKind::S3 => "S3",
            EngineKind::RabbitMq => "RabbitMQ",
            EngineKind::Jenkins => "Jenkins",
            EngineKind::Kubernetes => "K8s",
            EngineKind::External(_) => "EXT",
        }
    }

    pub fn accent_hex(&self) -> &'static str {
        match self {
            EngineKind::PostgreSql => "#336791",
            EngineKind::MySql => "#00758F",
            EngineKind::MariaDb => "#C0765A",
            EngineKind::Sqlite => "#3B9ED8",
            EngineKind::LibSql => "#14B8A6",
            EngineKind::DuckDb => "#EAB308",
            EngineKind::MongoDb => "#10B981",
            EngineKind::Redis => "#EF4444",
            EngineKind::Valkey => "#6366F1",
            EngineKind::ClickHouse => "#F59E0B",
            EngineKind::SqlServer => "#DC2626",
            EngineKind::S3 => "#65A30D",
            EngineKind::RabbitMq => "#E66B00",
            EngineKind::Jenkins => "#C83D35",
            EngineKind::Kubernetes => "#326CE5",
            EngineKind::External(_) => "#8B5CF6",
        }
    }

    pub fn object_collection_term(&self) -> &'static str {
        match self {
            EngineKind::MongoDb => "Collections",
            EngineKind::Redis | EngineKind::Valkey => "Keyspaces",
            EngineKind::S3 => "Objects",
            engine if engine.is_service() => "Resources",
            _ => "Tables",
        }
    }

    pub fn explorer_uses_schemas(&self) -> bool {
        matches!(
            self,
            EngineKind::PostgreSql | EngineKind::DuckDb | EngineKind::SqlServer
        )
    }

    pub fn default_port(&self) -> Option<u16> {
        match self {
            EngineKind::Sqlite | EngineKind::DuckDb => None,
            EngineKind::LibSql => Some(443),
            EngineKind::PostgreSql => Some(5432),
            EngineKind::MySql | EngineKind::MariaDb => Some(3306),
            EngineKind::MongoDb => Some(27017),
            EngineKind::Redis | EngineKind::Valkey => Some(6379),
            EngineKind::ClickHouse => Some(8123),
            EngineKind::SqlServer => Some(1433),
            EngineKind::S3 => Some(443),
            EngineKind::RabbitMq => Some(15671),
            EngineKind::Jenkins => Some(443),
            EngineKind::Kubernetes => Some(6443),
            EngineKind::External(_) => None,
        }
    }

    pub fn query_language(&self) -> QueryLanguage {
        match self {
            EngineKind::MongoDb => QueryLanguage::MongoJson,
            EngineKind::Redis | EngineKind::Valkey => QueryLanguage::RedisCommand,
            EngineKind::S3 => QueryLanguage::S3,
            engine if engine.is_service() => QueryLanguage::Service,
            _ => QueryLanguage::Sql,
        }
    }

    pub fn is_service(&self) -> bool {
        !self.service_collections().is_empty()
    }

    pub fn service_collections(&self) -> &'static [&'static str] {
        match self {
            Self::RabbitMq => &["queues", "exchanges"],
            Self::Jenkins => &["jobs", "queue"],
            Self::Kubernetes => &["pods", "services", "deployments", "statefulsets", "jobs"],
            _ => &[],
        }
    }

    /// Validate the entire command before the driver issues any request.
    pub fn service_collection(&self, command: &str) -> Option<&'static str> {
        let mut words = command.split_whitespace();
        let verb = words.next()?;
        let resource = words.next()?;
        if !verb.eq_ignore_ascii_case("list") || words.next().is_some() {
            return None;
        }
        self.service_collections().iter().copied().find(|s| resource.eq_ignore_ascii_case(s))
    }

    pub fn is_embedded(&self) -> bool {
        matches!(self, EngineKind::Sqlite | EngineKind::DuckDb)
    }

    pub fn supports_schemas(&self) -> bool {
        matches!(
            self,
            EngineKind::PostgreSql | EngineKind::SqlServer | EngineKind::DuckDb
        )
    }

    pub fn supports_routines(&self) -> bool {
        matches!(
            self,
            EngineKind::PostgreSql | EngineKind::MySql | EngineKind::MariaDb | EngineKind::SqlServer
        )
    }

    pub fn supports_transactions(&self) -> bool {
        matches!(
            self,
            EngineKind::PostgreSql
                | EngineKind::MySql
                | EngineKind::MariaDb
                | EngineKind::Sqlite
                | EngineKind::LibSql
                | EngineKind::DuckDb
                | EngineKind::SqlServer
        )
    }

    pub fn supports_explain(&self) -> bool {
        matches!(
            self,
            EngineKind::PostgreSql
                | EngineKind::MySql
                | EngineKind::MariaDb
                | EngineKind::Sqlite
                | EngineKind::LibSql
                | EngineKind::DuckDb
                | EngineKind::ClickHouse
        )
    }

    pub fn quote_identifier(&self, ident: &str) -> String {
        match self {
            EngineKind::MySql | EngineKind::MariaDb => {
                format!("`{}`", ident.replace('`', "``"))
            }
            EngineKind::SqlServer => {
                format!("[{}]", ident.replace(']', "]]"))
            }
            _ => {
                format!("\"{}\"", ident.replace('"', "\"\""))
            }
        }
    }

    pub fn quote_table_ref(&self, schema: Option<&str>, table: &str) -> String {
        match schema {
            Some(s) if !s.is_empty() => {
                format!("{}.{}", self.quote_identifier(s), self.quote_identifier(table))
            }
            _ => self.quote_identifier(table),
        }
    }

    pub fn sample_query(&self) -> &'static str {
        match self {
            EngineKind::PostgreSql
            | EngineKind::MySql
            | EngineKind::MariaDb
            | EngineKind::Sqlite
            | EngineKind::LibSql
            | EngineKind::DuckDb
            | EngineKind::ClickHouse
            | EngineKind::SqlServer
            | EngineKind::External(_) => "SELECT 1 AS status;",
            EngineKind::MongoDb => {
                "{\n  \"find\": \"users\",\n  \"filter\": {},\n  \"limit\": 50\n}"
            }
            EngineKind::Redis | EngineKind::Valkey => "INFO server",
            EngineKind::S3 => "LIST",
            EngineKind::RabbitMq => "LIST queues",
            EngineKind::Jenkins => "LIST jobs",
            EngineKind::Kubernetes => "LIST pods",
        }
    }

    pub fn from_scheme(scheme: &str) -> Option<Self> {
        match scheme.to_ascii_lowercase().as_str() {
            "sqlite" | "sqlite3" => Some(EngineKind::Sqlite),
            "libsql" | "turso" => Some(EngineKind::LibSql),
            "duckdb" => Some(EngineKind::DuckDb),
            "postgres" | "postgresql" => Some(EngineKind::PostgreSql),
            "mysql" => Some(EngineKind::MySql),
            "mariadb" => Some(EngineKind::MariaDb),
            "mongodb" | "mongodb+srv" => Some(EngineKind::MongoDb),
            "redis" | "rediss" => Some(EngineKind::Redis),
            "valkey" | "valkeys" => Some(EngineKind::Valkey),
            "clickhouse" | "ch" => Some(EngineKind::ClickHouse),
            "sqlserver" | "mssql" => Some(EngineKind::SqlServer),
            _ => None,
        }
    }

    pub fn parse_connection_uri(raw: &str) -> Result<ConnectionProfile> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            bail!("Connection URI cannot be empty");
        }
        let parsed = Url::parse(trimmed)?;
        let scheme = parsed.scheme();
        let engine = Self::from_scheme(scheme)
            .ok_or_else(|| anyhow::anyhow!("Unsupported URI scheme: {scheme}"))?;

        let tls_mode = if matches!(
            scheme.to_ascii_lowercase().as_str(),
            "rediss" | "valkeys" | "mongodb+srv" | "libsql"
        ) {
            TlsMode::Require
        } else {
            TlsMode::Prefer
        };

        let mut profile = ConnectionProfile::new(
            format!("{} ({})", engine.display_name(), parsed.host_str().unwrap_or("local")),
            engine.clone(),
        );
        profile.tls_mode = tls_mode;
        profile.uri = Some(trimmed.to_string());

        if engine.is_embedded() {
            let path = parsed.path().trim();
            if !path.is_empty() {
                profile.file_path = Some(path.to_string());
                profile.database = path.to_string();
            }
            return Ok(profile);
        }

        if let Some(host) = parsed.host_str() {
            profile.host = host.to_string();
        }
        if let Some(port) = parsed.port() {
            profile.port = Some(port);
        }
        if !parsed.username().is_empty() {
            profile.username = parsed.username().to_string();
        }
        if let Some(pass) = parsed.password() {
            profile.password = pass.to_string();
        }
        let db = parsed.path().trim_start_matches('/');
        if !db.is_empty() {
            profile.database = db.to_string();
        }
        Ok(profile)
    }
}

impl fmt::Display for EngineKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}
