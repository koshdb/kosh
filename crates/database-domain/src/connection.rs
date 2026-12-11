use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use uuid::Uuid;

use crate::engine::EngineKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TlsMode {
    Disable,
    #[default]
    Prefer,
    Require,
    VerifyFull,
}

impl TlsMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            TlsMode::Disable => "Disable",
            TlsMode::Prefer => "Prefer",
            TlsMode::Require => "Require",
            TlsMode::VerifyFull => "Verify Full",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum EnvironmentTag {
    #[default]
    Local,
    Development,
    Staging,
    Production,
}

impl EnvironmentTag {
    pub fn label(&self) -> &'static str {
        match self {
            EnvironmentTag::Local => "LOCAL",
            EnvironmentTag::Development => "DEV",
            EnvironmentTag::Staging => "STAGING",
            EnvironmentTag::Production => "PROD",
        }
    }

    pub fn accent_hex(&self) -> &'static str {
        match self {
            EnvironmentTag::Local => "#3B82F6",
            EnvironmentTag::Development => "#10B981",
            EnvironmentTag::Staging => "#F59E0B",
            EnvironmentTag::Production => "#EF4444",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ConnectionProfile {
    pub id: Uuid,
    pub name: String,
    pub engine: EngineKind,
    pub host: String,
    pub port: Option<u16>,
    pub database: String,
    pub username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password: String,
    pub file_path: Option<String>,
    pub uri: Option<String>,
    pub tls_mode: TlsMode,
    pub read_only: bool,
    pub environment: EnvironmentTag,
    pub max_rows_per_page: usize,
    pub query_timeout_secs: u64,
    pub folder: Option<String>,
    #[serde(default)]
    pub hidden: bool,
    pub options: BTreeMap<String, String>,
}

impl fmt::Debug for ConnectionProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionProfile")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("engine", &self.engine)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database", &self.database)
            .field("username", &self.username)
            .field("password", &if self.password.is_empty() { "<empty>" } else { "<redacted>" })
            .field("file_path", &self.file_path)
            .field("tls_mode", &self.tls_mode)
            .field("read_only", &self.read_only)
            .field("environment", &self.environment)
            .finish()
    }
}

impl ConnectionProfile {
    pub fn new(name: impl Into<String>, engine: EngineKind) -> Self {
        let port = engine.default_port();
        let default_db = match engine {
            EngineKind::PostgreSql => "postgres".to_string(),
            EngineKind::MySql | EngineKind::MariaDb => String::new(),
            EngineKind::MongoDb => "admin".to_string(),
            EngineKind::Redis | EngineKind::Valkey => "0".to_string(),
            EngineKind::ClickHouse => "default".to_string(),
            EngineKind::SqlServer => "master".to_string(),
            EngineKind::Sqlite | EngineKind::DuckDb | EngineKind::LibSql => ":memory:".to_string(),
            EngineKind::External(_) => String::new(),
        };
        let default_user = match engine {
            EngineKind::PostgreSql => "postgres".to_string(),
            EngineKind::MySql | EngineKind::MariaDb => "root".to_string(),
            EngineKind::ClickHouse => "default".to_string(),
            EngineKind::SqlServer => "sa".to_string(),
            _ => String::new(),
        };

        Self {
            id: Uuid::new_v4(),
            name: name.into(),
            engine,
            host: "127.0.0.1".to_string(),
            port,
            database: default_db,
            username: default_user,
            password: String::new(),
            file_path: None,
            uri: None,
            tls_mode: TlsMode::Prefer,
            read_only: false,
            environment: EnvironmentTag::Local,
            max_rows_per_page: 500,
            query_timeout_secs: 30,
            folder: None,
            hidden: false,
            options: BTreeMap::new(),
        }
    }

    pub fn effective_port(&self) -> u16 {
        self.port
            .or_else(|| self.engine.default_port())
            .unwrap_or(0)
    }

    pub fn summary_target(&self) -> String {
        if let Some(uri) = &self.uri
            && !uri.is_empty()
        {
            return redact_uri_password(uri);
        }
        if let Some(path) = &self.file_path
            && !path.is_empty()
        {
            return path.clone();
        }
        if self.engine.is_embedded() {
            return self.database.clone();
        }
        let port = self.effective_port();
        if self.database.is_empty() {
            format!("{}:{port}", self.host)
        } else {
            format!("{}:{port}/{}", self.host, self.database)
        }
    }
}

fn redact_uri_password(uri: &str) -> String {
    if let Ok(mut parsed) = url::Url::parse(uri) {
        if parsed.password().is_some() {
            let _ = parsed.set_password(Some("***"));
        }
        return parsed.to_string();
    }
    uri.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionFolder {
    pub name: String,
    pub expanded: bool,
}
