use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use uuid::Uuid;

use crate::engine::EngineKind;

/// Last observed driver state. Reading it must never contact a server, extend
/// an idle deadline, or acquire a connection from a pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionActivity {
    Ready,
    Browsing,
    Released,
    Pinned,
    Busy,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TlsMode {
    Disable,
    #[default]
    Prefer,
    Require,
    VerifyFull,
}

impl TlsMode {
    pub fn requires_tls(self) -> bool {
        matches!(self, Self::Require | Self::VerifyFull)
    }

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
            .field("file_path", &self.file_path.as_ref().map(|_| "<set>"))
            .field("tls_mode", &self.tls_mode)
            .field("read_only", &self.read_only)
            .field("environment", &self.environment)
            .finish()
    }
}

impl ConnectionProfile {
    pub fn new(name: impl Into<String>, engine: EngineKind) -> Self {
        let s3 = engine == EngineKind::S3;
        let service = engine.is_service();
        let port = engine.default_port();
        let default_db = match engine {
            EngineKind::PostgreSql => "postgres".to_string(),
            EngineKind::MySql | EngineKind::MariaDb => String::new(),
            EngineKind::MongoDb => "admin".to_string(),
            EngineKind::Redis | EngineKind::Valkey => "0".to_string(),
            EngineKind::ClickHouse => "default".to_string(),
            EngineKind::SqlServer => "master".to_string(),
            EngineKind::Sqlite | EngineKind::DuckDb | EngineKind::LibSql => ":memory:".to_string(),
            EngineKind::RabbitMq => "/".into(),
            EngineKind::Kubernetes => "default".into(),
            EngineKind::Jenkins | EngineKind::S3 | EngineKind::External(_) => String::new(),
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
            host: if s3 { "s3.us-east-1.amazonaws.com" } else { "127.0.0.1" }.into(),
            port,
            database: default_db,
            username: default_user,
            password: String::new(),
            file_path: None,
            uri: None,
            tls_mode: if s3 || service { TlsMode::VerifyFull } else { TlsMode::Prefer },
            read_only: s3 || service,
            environment: EnvironmentTag::Local,
            max_rows_per_page: if service { 100 } else { 500 },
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
            return connection_target(uri);
        }
        if let Some(path) = &self.file_path
            && !path.is_empty()
        {
            if path.contains("://") {
                return connection_target(path);
            }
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

// URI user info, path, query, and fragment may all contain credentials.
// A malformed URL (including a PostgreSQL key/value DSN) must never be echoed.
fn connection_target(uri: &str) -> String {
    let Ok(parsed) = url::Url::parse(uri) else {
        return "Connection URI".into();
    };
    let Some(host) = parsed.host() else {
        return "Connection URI".into();
    };
    match parsed.port() {
        Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
        None => format!("{}://{host}", parsed.scheme()),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionFolder {
    pub name: String,
    pub expanded: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_omit_credentials_and_unparseable_connection_strings() {
        let mut p = ConnectionProfile::new("Example", EngineKind::PostgreSql);
        p.uri = Some("postgres://user:secret@[::1]:5432/db?password=secret#secret".into());
        assert_eq!(p.summary_target(), "postgres://[::1]:5432");
        p.uri = Some("host=example.test user=test password=secret".into());
        assert_eq!(p.summary_target(), "Connection URI");
        p.uri = None;
        p.file_path = Some("libsql://example.test/secret?auth=secret".into());
        assert_eq!(p.summary_target(), "libsql://example.test");
        assert!(!format!("{p:?}").contains("secret"));
    }
}
