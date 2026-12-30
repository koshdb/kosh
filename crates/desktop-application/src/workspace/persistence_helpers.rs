use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;
use database_domain::{
    CatalogSnapshot, ConnectionProfile, EngineKind, TableRef,
};


use crate::theme_and_preferences_bridge::{
    ResolvedKoshTheme,
    hex_hsla,
};


use super::state::*;

pub(super) async fn run_on_tokio<F, T>(rt: &tokio::runtime::Runtime, fut: F) -> anyhow::Result<T>
where
    F: std::future::Future<Output = anyhow::Result<T>> + Send + 'static,
    T: Send + 'static,
{
    match rt.spawn(fut).await {
        Ok(res) => res,
        Err(join_err) => {
            if join_err.is_panic() {
                let msg = if let Ok(p) = join_err.try_into_panic() {
                    if let Some(s) = p.downcast_ref::<&str>() {
                        (*s).to_string()
                    } else if let Some(s) = p.downcast_ref::<String>() {
                        s.clone()
                    } else {
                        "Unknown panic in background database task".to_string()
                    }
                } else {
                    "Panic in background database task".to_string()
                };
                tracing::error!("Recovered panic in async database task: {msg}");
                Err(anyhow::anyhow!(
                    "Database operation failed unexpectedly (panic recovered): {msg}"
                ))
            } else {
                Err(anyhow::anyhow!("Async database task cancelled: {join_err}"))
            }
        }
    }
}

pub(super) fn starter_tab_for_engine(engine: &EngineKind) -> (&'static str, &'static str) {
    match engine {
        EngineKind::MySql | EngineKind::MariaDb => ("Query.sql", "SELECT 1;"),
        EngineKind::MongoDb => (
            "Playground.json",
            "// Press Cmd/Ctrl+Enter to run a MongoDB JSON command\n{\n  \"listCollections\": 1\n}",
        ),
        EngineKind::S3 => ("Objects.s3", "LIST"),
        engine if engine.is_service() => ("Resources", engine.sample_query()),
        EngineKind::Redis | EngineKind::Valkey => ("Playground.cmd", "PING"),
        _ => (
            "Playground.sql",
            "-- Press Cmd/Ctrl+Enter to execute · Cmd/Ctrl+K Search Everywhere\n-- Click any table in Explorer or FK links to navigate relations!\nSELECT\n    o.id AS order_id,\n    o.customer_id,\n    c.full_name,\n    o.status,\n    o.total_amount,\n    o.ordered_at\nFROM orders o\nJOIN customers c ON c.id = o.customer_id\nORDER BY o.total_amount DESC;",
        ),
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    let file = std::fs::File::open(path).ok()?;
    serde_json::from_reader(std::io::BufReader::new(file)).ok()
}

// Keep the last readable snapshot if encoding or a write fails. A temporary
// file in the same directory allows atomic replacement on all desktop targets.
fn store_json<T: serde::Serialize + ?Sized>(path: &std::path::Path, value: &T) -> std::io::Result<()> {
    use std::io::{BufWriter, Write};
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut writer = BufWriter::new(tmp.as_file_mut());
        serde_json::to_writer(&mut writer, value)?;
        writer.flush()?;
    }
    tmp.persist(path)?;
    Ok(())
}

pub(super) fn catalog_cache_dir(config_dir: &std::path::Path) -> PathBuf {
    config_dir.join("catalog_cache")
}

pub(super) fn migrate_legacy_catalog_cache_if_present(config_dir: &std::path::Path) {
    let legacy = config_dir.join("catalog_cache.json");
    if !legacy.exists() {
        return;
    }
    let dir = catalog_cache_dir(config_dir);
    if let Some(map) = read_json::<HashMap<Uuid, CatalogSnapshot>>(&legacy) {
        for (id, cat) in map {
            let p = dir.join(format!("{id}.json"));
            if !p.exists() && store_json(&p, &cat).is_err() {
                // Retry missing entries at the next load.
                return;
            }
        }
        let _ = std::fs::remove_file(&legacy);
    }
}

pub(super) fn load_single_cached_catalog(
    config_dir: &std::path::Path,
    cid: Uuid,
) -> Option<Arc<CatalogSnapshot>> {
    migrate_legacy_catalog_cache_if_present(config_dir);
    let path = catalog_cache_dir(config_dir).join(format!("{cid}.json"));
    read_json(&path).map(Arc::new)
}

pub(super) fn load_initial_cached_catalogs(
    config_dir: &std::path::Path,
    initial_conn_id: Option<Uuid>,
) -> HashMap<Uuid, Arc<CatalogSnapshot>> {
    let mut map = HashMap::new();
    if let Some(cid) = initial_conn_id
        && let Some(cat) = load_single_cached_catalog(config_dir, cid)
    {
        map.insert(cid, cat);
    }
    map
}

pub(super) fn save_single_cached_catalog(
    config_dir: &std::path::Path,
    cid: Uuid,
    cat: &CatalogSnapshot,
) {
    let path = catalog_cache_dir(config_dir).join(format!("{cid}.json"));
    if let Err(error) = store_json(&path, cat) {
        tracing::warn!("Could not save the catalog cache: {error}");
    }
}

pub(super) fn remove_single_cached_catalog(config_dir: &std::path::Path, cid: Uuid) {
    let path = catalog_cache_dir(config_dir).join(format!("{cid}.json"));
    let _ = std::fs::remove_file(path);
}

pub(super) fn open_url_in_os(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd")
            .creation_flags(0x0800_0000)
            .args(["/C", "start", "", url])
            .spawn();
    }
}

pub(super) fn open_path_in_os(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

pub(super) const PROFILE_LOAD_ERROR: &str =
    "Saved connections could not be read. Check connections.json, credentials.vault and vault.key, then restart.";

pub(super) fn save_profiles(config_dir: &std::path::Path, profiles: &[ConnectionProfile]) -> Result<(), String> {
    crate::encrypted_credential_vault::CredentialVault::save_profiles(config_dir, profiles)
        .map_err(|err| {
            tracing::error!("Failed saving connections: {err:#}");
            "Connection changes were not saved. Check vault access and available disk space.".into()
        })
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct PersistedConsoleTab {
    pub(crate) id: Uuid,
    pub(crate) title: String,
    pub(crate) connection_id: Option<Uuid>,
    #[serde(default)]
    pub(crate) database_name: Option<String>,
    #[serde(default)]
    pub(crate) table_context: Option<(Uuid, Option<String>, String)>,
    #[serde(default)]
    pub(crate) active_table_where: Option<String>,
    #[serde(default)]
    pub(crate) view: crate::data_grid::TableView,
    pub(crate) engine: EngineKind,
    #[serde(default)]
    pub(crate) file_path: Option<PathBuf>,
    #[serde(default)]
    pub(crate) saved_query_id: Option<Uuid>,
    #[serde(default)]
    pub(crate) sql: String,
    #[serde(default)]
    pub(crate) saved_snapshot: String,
    #[serde(default)]
    pub(crate) minimized: bool,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct PersistedConsoleSession<T = Vec<PersistedConsoleTab>> {
    pub(crate) tabs: T,
    pub(crate) active_idx: usize,
}

// Decode each tab as it arrives. Clean tabs discard their duplicate SQL
// before the next tab is allocated, even for old session files.
impl<'de> serde::Deserialize<'de> for QueryTab {
    fn deserialize<D: serde::Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        PersistedConsoleTab::deserialize(reader).map(Self::restore)
    }
}

pub(super) fn load_console_session(config_dir: &std::path::Path) -> Option<PersistedConsoleSession<Vec<QueryTab>>> {
    let path = config_dir.join("console_tabs.json");
    let session: PersistedConsoleSession<Vec<QueryTab>> = read_json(&path)?;
    if session.tabs.is_empty() {
        None
    } else {
        Some(session)
    }
}

// Clone the lazy iterator, so only one tab's editor buffer is copied at a time.
struct ConsoleTabs<I>(I);

impl<I: Iterator<Item = PersistedConsoleTab> + Clone> serde::Serialize for ConsoleTabs<I> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.clone())
    }
}

pub(super) fn save_console_session(
    config_dir: &std::path::Path,
    tabs: impl Iterator<Item = PersistedConsoleTab> + Clone,
    active_idx: usize,
) {
    let session = PersistedConsoleSession { tabs: ConsoleTabs(tabs), active_idx };
    if let Err(error) = store_json(&config_dir.join("console_tabs.json"), &session) {
        tracing::warn!("Could not save open SQL tabs: {error}");
    }
}

struct HistoryLimit(usize);

impl<'de> serde::de::Visitor<'de> for HistoryLimit {
    type Value = Vec<HistoryEntry>;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a list of query history records")
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut entries = Vec::new();
        while entries.len() < self.0 {
            let Some(entry) = seq.next_element()? else { return Ok(entries) };
            entries.push(entry);
        }
        // Validate the remaining JSON without retaining older SQL and errors.
        while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
        Ok(entries)
    }
}

pub(super) fn load_history(config_dir: &std::path::Path, max_entries: usize) -> Vec<HistoryEntry> {
    use serde::Deserializer as _;
    let Ok(file) = std::fs::File::open(config_dir.join("history.json")) else {
        return Vec::new();
    };
    let mut stream = serde_json::Deserializer::from_reader(std::io::BufReader::new(file));
    let limit = HistoryLimit(max_entries.clamp(1, 5000));
    match stream.deserialize_seq(limit) {
        Ok(entries) if stream.end().is_ok() => entries,
        _ => Vec::new(),
    }
}

pub(super) fn save_history(config_dir: &std::path::Path, history: &[HistoryEntry], max_entries: usize) {
    let limit = max_entries.clamp(1, 5000);
    let slice = &history[..history.len().min(limit)];
    if let Err(error) = store_json(&config_dir.join("history.json"), slice) {
        tracing::warn!("Could not save query history: {error}");
    }
}

/// Only direct columns of a single base table can be mapped to editable cells.
/// A result label alone cannot tell us whether an expression renamed a key.
pub(super) fn infer_single_source_table(engine: &EngineKind, sql: &str) -> Option<TableRef> {
    use sqlparser::ast::{
        Expr, GroupByExpr, Ident, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, Statement,
        TableFactor, WildcardAdditionalOptions,
    };
    use sqlparser::dialect::{
        ClickHouseDialect, Dialect, DuckDbDialect, MsSqlDialect, MySqlDialect, PostgreSqlDialect,
        SQLiteDialect,
    };
    use sqlparser::parser::Parser;

    // Parsing is optional for editing. Large scripts can still run normally.
    if sql.len() > 32 * 1024 {
        return None;
    }
    let dialect: &dyn Dialect = match engine {
        EngineKind::PostgreSql => &PostgreSqlDialect {},
        EngineKind::MySql | EngineKind::MariaDb => &MySqlDialect {},
        EngineKind::Sqlite | EngineKind::LibSql => &SQLiteDialect {},
        EngineKind::DuckDb => &DuckDbDialect {},
        EngineKind::ClickHouse => &ClickHouseDialect {},
        EngineKind::SqlServer => &MsSqlDialect {},
        _ => return None,
    };
    let statements = Parser::parse_sql(dialect, sql).ok()?;
    let [Statement::Query(query)] = statements.as_slice() else { return None };
    let SetExpr::Select(select) = query.body.as_ref() else { return None };
    let [source] = select.from.as_slice() else { return None };
    if query.with.is_some() || !query.pipe_operators.is_empty() || !source.joins.is_empty()
        || select.distinct.is_some() || select.into.is_some() || select.exclude.is_some()
        || select.having.is_some() || !select.lateral_views.is_empty()
        || !matches!(&select.group_by, GroupByExpr::Expressions(items, _) if items.is_empty())
    {
        return None;
    }
    let TableFactor::Table {
        name, alias, args: None, version: None, json_path: None, inheritance: None, ..
    } = &source.relation else { return None };
    if alias.as_ref().is_some_and(|a| !a.columns.is_empty()) {
        return None;
    }
    let plain_star = |opts: &WildcardAdditionalOptions| {
        opts.opt_ilike.is_none() && opts.opt_exclude.is_none() && opts.opt_except.is_none()
            && opts.opt_replace.is_none() && opts.opt_rename.is_none() && opts.opt_alias.is_none()
    };
    for item in &select.projection {
        match item {
            SelectItem::UnnamedExpr(Expr::Identifier(_) | Expr::CompoundIdentifier(_)) => {}
            SelectItem::Wildcard(opts)
            | SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(_), opts)
                if plain_star(opts) => {}
            _ => return None,
        }
    }
    let identifier = |id: &Ident| {
        if matches!(engine, EngineKind::PostgreSql) && id.quote_style.is_none() {
            id.value.to_ascii_lowercase()
        } else {
            id.value.clone()
        }
    };
    match name.0.as_slice() {
        [table] => Some(TableRef::new(None, identifier(table.as_ident()?))),
        [schema, table] => Some(TableRef::new(
            Some(identifier(schema.as_ident()?)), identifier(table.as_ident()?),
        )),
        _ => None,
    }
}

/// A partial composite key can identify many rows. Only install key metadata
/// once each component is present exactly once and the schema is unambiguous.
pub(super) fn bind_grid_keys(
    catalog: &CatalogSnapshot,
    source: &TableRef,
    columns: &mut [database_domain::ColumnMeta],
) -> bool {
    let mut candidates = catalog.databases.iter().flat_map(|db| &db.schemas)
        .filter(|schema| source.schema.as_deref().is_none_or(|s| schema.name.eq_ignore_ascii_case(s)))
        .flat_map(|schema| &schema.tables)
        .filter(|table| table.name.eq_ignore_ascii_case(&source.name));
    let Some(table) = candidates.next() else { return false };
    if candidates.next().is_some() || table.kind != database_domain::TableKind::Table {
        return false;
    }
    let mut labels = std::collections::HashSet::with_capacity(columns.len());
    if columns.iter().any(|column| !labels.insert(column.name.as_str())) {
        return false;
    }
    let mut keys = std::collections::HashSet::new();
    for field in &table.columns {
        if field.is_primary_key {
            if !labels.contains(field.name.as_str()) {
                return false;
            }
            keys.insert(field.name.as_str());
        }
    }
    if keys.is_empty() {
        return false;
    }
    for column in columns {
        column.is_primary_key = keys.contains(column.name.as_str());
    }
    true
}

pub(super) fn diagnostic_sql_for(
    engine: &EngineKind,
    topic: &str,
    schema: Option<&str>,
    name: Option<&str>,
) -> Option<String> {
    let q_ident = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    match (topic, engine) {
        ("sessions", EngineKind::PostgreSql) => Some(
            "SELECT pid, usename, datname, client_addr, state, wait_event, query_start, left(query, 120) AS query\nFROM pg_stat_activity\nORDER BY backend_start DESC;"
                .to_string(),
        ),
        ("sessions", EngineKind::MySql | EngineKind::MariaDb) => {
            Some("SHOW FULL PROCESSLIST;".to_string())
        }
        ("sessions", EngineKind::ClickHouse) => Some(
            "SELECT query_id, user, address, elapsed, read_rows, memory_usage, left(query, 120) AS query\nFROM system.processes;"
                .to_string(),
        ),
        ("sessions", EngineKind::SqlServer) => Some(
            "SELECT session_id, login_name, status, host_name, program_name, cpu_time, memory_usage\nFROM sys.dm_exec_sessions WHERE is_user_process = 1;"
                .to_string(),
        ),
        ("sessions", EngineKind::DuckDb) => Some(
            "SELECT name, value, description FROM duckdb_settings() WHERE name LIKE '%thread%' OR name LIKE '%memory%';"
                .to_string(),
        ),
        ("sessions", EngineKind::Sqlite | EngineKind::LibSql) => {
            Some("PRAGMA database_list;".to_string())
        }
        ("sessions", EngineKind::Redis | EngineKind::Valkey) => Some("CLIENT LIST".to_string()),
        ("sessions", EngineKind::MongoDb) => Some(r#"{"currentOp": 1}"#.to_string()),

        ("locks", EngineKind::PostgreSql) => Some(
            "SELECT l.locktype, l.mode, l.granted, a.pid, a.usename, left(a.query, 100) AS query\nFROM pg_locks l\nJOIN pg_stat_activity a ON a.pid = l.pid\nORDER BY l.granted ASC, l.pid LIMIT 200;"
                .to_string(),
        ),
        ("locks", EngineKind::MySql | EngineKind::MariaDb) => {
            Some("SELECT * FROM performance_schema.data_locks LIMIT 200;".to_string())
        }
        ("locks", EngineKind::SqlServer) => Some(
            "SELECT request_session_id, resource_type, request_mode, request_status FROM sys.dm_tran_locks;"
                .to_string(),
        ),

        ("variables", EngineKind::PostgreSql) => Some(
            "SELECT name, setting, unit, category, short_desc FROM pg_settings ORDER BY category, name LIMIT 300;"
                .to_string(),
        ),
        ("variables", EngineKind::MySql | EngineKind::MariaDb) => Some("SHOW VARIABLES;".to_string()),
        ("variables", EngineKind::Sqlite | EngineKind::LibSql) => {
            Some("PRAGMA compile_options;".to_string())
        }
        ("variables", EngineKind::DuckDb) => {
            Some("SELECT name, value, description FROM duckdb_settings() ORDER BY name;".to_string())
        }
        ("variables", EngineKind::ClickHouse) => Some(
            "SELECT name, value, changed, description FROM system.settings ORDER BY name LIMIT 300;"
                .to_string(),
        ),
        ("variables", EngineKind::SqlServer) => Some(
            "SELECT name, value, value_in_use, description FROM sys.configurations ORDER BY name;"
                .to_string(),
        ),
        ("variables", EngineKind::Redis | EngineKind::Valkey) => Some("CONFIG GET *".to_string()),

        ("storage", EngineKind::PostgreSql) => Some(
            "SELECT datname AS database, pg_size_pretty(pg_database_size(datname)) AS size, datcollate\nFROM pg_database\nORDER BY pg_database_size(datname) DESC;"
                .to_string(),
        ),
        ("storage", EngineKind::MySql | EngineKind::MariaDb) => Some(
            "SELECT TABLE_SCHEMA AS database_name, COUNT(*) AS tables, ROUND(SUM(DATA_LENGTH + INDEX_LENGTH) / 1024 / 1024, 2) AS size_mb\nFROM information_schema.TABLES\nGROUP BY TABLE_SCHEMA\nORDER BY size_mb DESC;"
                .to_string(),
        ),
        ("storage", EngineKind::DuckDb) => Some("CALL pragma_database_size();".to_string()),
        ("storage", EngineKind::Sqlite | EngineKind::LibSql) => Some("PRAGMA page_count;".to_string()),
        ("storage", EngineKind::ClickHouse) => Some(
            "SELECT database, count() AS parts, formatReadableSize(sum(bytes_on_disk)) AS disk_size\nFROM system.parts WHERE active GROUP BY database ORDER BY sum(bytes_on_disk) DESC;"
                .to_string(),
        ),
        ("storage", EngineKind::SqlServer) => {
            Some("SELECT name, size * 8 / 1024 AS size_mb, physical_name FROM sys.master_files;".to_string())
        }

        ("system_info", EngineKind::PostgreSql) => Some(
            "SELECT version() AS server_version, current_database() AS database, current_user AS active_user, inet_server_addr() AS host, pg_postmaster_start_time() AS started_at;"
                .to_string(),
        ),
        ("system_info", EngineKind::MySql | EngineKind::MariaDb) => Some(
            "SELECT VERSION() AS server_version, DATABASE() AS current_db, CURRENT_USER() AS active_user, @@hostname AS host;"
                .to_string(),
        ),
        ("system_info", EngineKind::Sqlite | EngineKind::LibSql) => {
            Some("SELECT sqlite_version() AS sqlite_version;".to_string())
        }
        ("system_info", EngineKind::DuckDb) => {
            Some("SELECT version() AS duckdb_version, current_database() AS current_db;".to_string())
        }
        ("system_info", EngineKind::ClickHouse) => {
            Some("SELECT version() AS version, uptime() AS uptime_seconds, hostName() AS host;".to_string())
        }
        ("system_info", EngineKind::SqlServer) => Some(
            "SELECT @@VERSION AS server_version, DB_NAME() AS current_db, SYSTEM_USER AS active_user;"
                .to_string(),
        ),
        ("system_info", EngineKind::MongoDb) => Some(r#"{"buildInfo": 1}"#.to_string()),
        ("system_info", EngineKind::Redis | EngineKind::Valkey) => Some("INFO server".to_string()),

        ("extensions", EngineKind::PostgreSql) => Some(
            "SELECT name, default_version, installed_version, comment\nFROM pg_available_extensions\nORDER BY installed_version IS NULL, name;"
                .to_string(),
        ),
        ("extensions", EngineKind::DuckDb) => Some(
            "SELECT extension_name, loaded, installed, install_path, description FROM duckdb_extensions() ORDER BY installed DESC, extension_name;"
                .to_string(),
        ),

        ("roles", EngineKind::PostgreSql) => Some(
            "SELECT rolname, rolsuper, rolinherit, rolcreaterole, rolcreatedb, rolcanlogin, rolconnlimit\nFROM pg_roles\nORDER BY rolname;"
                .to_string(),
        ),
        ("roles", EngineKind::MySql | EngineKind::MariaDb) => Some(
            "SELECT User, Host, plugin, account_locked, password_expired FROM mysql.user ORDER BY User, Host;"
                .to_string(),
        ),

        ("event_triggers", EngineKind::PostgreSql) => Some(
            "SELECT evtname, evtevent, evtowner::regrole, evtenabled, evttags\nFROM pg_event_trigger\nORDER BY evtname;"
                .to_string(),
        ),
        ("events", EngineKind::MySql | EngineKind::MariaDb) => Some("SHOW EVENTS;".to_string()),

        ("sequence", EngineKind::PostgreSql) => {
            let nm = name.unwrap_or("seq");
            if let Some(sc) = schema {
                Some(format!("SELECT * FROM {}.{};", q_ident(sc), q_ident(nm)))
            } else {
                Some(format!("SELECT * FROM {};", q_ident(nm)))
            }
        }
        ("sequence", EngineKind::DuckDb) => {
            let nm = name.unwrap_or("").replace('\'', "''");
            Some(format!("SELECT * FROM duckdb_sequences() WHERE sequence_name = '{nm}';"))
        }
        ("sequence", EngineKind::Sqlite | EngineKind::LibSql) => {
            let nm = name.unwrap_or("").replace('\'', "''");
            Some(format!("SELECT * FROM sqlite_sequence WHERE name = '{nm}';"))
        }

        ("data_types", EngineKind::PostgreSql) => {
            let sc = schema.unwrap_or("public").replace('\'', "''");
            Some(format!(
                "SELECT t.typname, t.typtype::text, format_type(t.oid, NULL) AS formatted\nFROM pg_type t\nJOIN pg_namespace n ON n.oid = t.typnamespace\nWHERE n.nspname = '{sc}' AND t.typtype IN ('c','d','e','r','m')\nORDER BY t.typname;"
            ))
        }

        ("db_stats", EngineKind::MongoDb) => Some(r#"{"dbStats": 1}"#.to_string()),
        ("server_status", EngineKind::MongoDb) => Some(r#"{"serverStatus": 1}"#.to_string()),
        ("host_info", EngineKind::MongoDb) => Some(r#"{"hostInfo": 1}"#.to_string()),
        ("roles", EngineKind::MongoDb) => Some(r#"{"usersInfo": 1}"#.to_string()),
        ("roles", EngineKind::SqlServer) => {
            Some("SELECT name, type_desc, is_disabled FROM sys.server_principals ORDER BY name;".to_string())
        }
        ("keyspace_stats", EngineKind::Redis | EngineKind::Valkey) => Some("INFO keyspace".to_string()),
        ("memory_stats", EngineKind::Redis | EngineKind::Valkey) => Some("MEMORY STATS".to_string()),
        ("slowlog", EngineKind::Redis | EngineKind::Valkey) => Some("SLOWLOG GET 25".to_string()),

        _ => None,
    }
}

pub(super) fn redis_key_type_color(ktype: &str, theme: &ResolvedKoshTheme) -> gpui::Hsla {
    match ktype.trim().to_ascii_uppercase().as_str() {
        "STRING" => hex_hsla("#22D3EE"),
        "HASH" => hex_hsla("#10B981"),
        "LIST" => hex_hsla("#F59E0B"),
        "SET" => hex_hsla("#8B5CF6"),
        "ZSET" => hex_hsla("#EC4899"),
        "STREAM" => hex_hsla("#3B82F6"),
        "JSON" | "REJSON-RL" => hex_hsla("#A855F7"),
        _ => theme.accent,
    }
}

pub(super) fn redis_inspect_query(key: &str, ktype: &str) -> String {
    let quoted = if key.contains(' ') || key.contains('"') {
        format!("\"{}\"", key.replace('"', "\\\""))
    } else {
        key.to_string()
    };
    match ktype.trim().to_ascii_uppercase().as_str() {
        "HASH" => format!("HGETALL {quoted}"),
        "LIST" => format!("LRANGE {quoted} 0 100"),
        "SET" => format!("SMEMBERS {quoted}"),
        "ZSET" => format!("ZRANGE {quoted} 0 100 WITHSCORES"),
        "STREAM" => format!("XRANGE {quoted} - + COUNT 50"),
        "JSON" | "REJSON-RL" => format!("JSON.GET {quoted}"),
        _ => format!("GET {quoted}"),
    }
}

pub(super) use crate::data_grid::relation_navigation::build_fk_where_clause;

pub(super) fn parse_hex_rgb(raw: &str) -> Option<(u8, u8, u8)> {
    let s = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    if s.len() == 6 && s.is_ascii() {
        let r = u8::from_str_radix(&s[0..2], 16).ok()?;
        let g = u8::from_str_radix(&s[2..4], 16).ok()?;
        let b = u8::from_str_radix(&s[4..6], 16).ok()?;
        Some((r, g, b))
    } else if s.len() == 3 && s.is_ascii() {
        let r = u8::from_str_radix(&s[0..1], 16).ok()? * 17;
        let g = u8::from_str_radix(&s[1..2], 16).ok()? * 17;
        let b = u8::from_str_radix(&s[2..3], 16).ok()? * 17;
        Some((r, g, b))
    } else {
        None
    }
}

pub(super) fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d.abs() < 1e-5 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - rf).abs() < 1e-5 {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < 1e-5 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h *= 60.0;
    (h.rem_euclid(360.0), s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

pub(super) fn hex_to_hsl_tuple(raw: &str) -> (f32, f32, f32) {
    if let Some((r, g, b)) = parse_hex_rgb(raw) {
        rgb_to_hsl(r, g, b)
    } else {
        (215.0, 0.85, 0.56)
    }
}

pub(super) fn hsl_to_hex(h_deg: f32, s: f32, l: f32) -> String {
    let h = h_deg.rem_euclid(360.0) / 360.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    let (r, g, b) = if s <= 1e-5 {
        (l, l, l)
    } else {
        let q = if l < 0.5 {
            l * (1.0 + s)
        } else {
            l + s - l * s
        };
        let p = 2.0 * l - q;
        let hue_to_rgb = |t: f32| -> f32 {
            let mut t = t;
            if t < 0.0 {
                t += 1.0;
            }
            if t > 1.0 {
                t -= 1.0;
            }
            if t < 1.0 / 6.0 {
                p + (q - p) * 6.0 * t
            } else if t < 0.5 {
                q
            } else if t < 2.0 / 3.0 {
                p + (q - p) * (2.0 / 3.0 - t) * 6.0
            } else {
                p
            }
        };
        (
            hue_to_rgb(h + 1.0 / 3.0),
            hue_to_rgb(h),
            hue_to_rgb(h - 1.0 / 3.0),
        )
    };
    format!(
        "#{:02X}{:02X}{:02X}",
        (r * 255.0).round().clamp(0.0, 255.0) as u8,
        (g * 255.0).round().clamp(0.0, 255.0) as u8,
        (b * 255.0).round().clamp(0.0, 255.0) as u8
    )
}

pub(super) fn hsla_to_hex(col: gpui::Hsla) -> String {
    hsl_to_hex(col.h * 360.0, col.s, col.l)
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
}

/// Advise the platform allocator to return freed empty pages to the OS after
/// transient bursts (e.g., shader compilation, large catalog JSON parses, or closed result grids).
pub(super) fn trim_allocator_caches() {
    #[cfg(target_os = "macos")]
    unsafe {
        let _ = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        let _ = malloc_trim(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_picker_hex_hsl_roundtrip_is_accurate() {
        let samples = ["#3B82F6", "#34D399", "#F59E0B", "#EF4444", "#000000", "#FFFFFF"];
        for expected in samples {
            let (h, s, l) = hex_to_hsl_tuple(expected);
            let roundtrip = hsl_to_hex(h, s, l);
            assert_eq!(roundtrip, expected);
        }
    }

    #[test]
    fn infer_single_source_table_handles_plain_qualified_and_joins() {
        assert_eq!(
            infer_single_source_table(&EngineKind::PostgreSql, "SELECT * FROM shifts;"),
            Some(TableRef::new(None, "shifts"))
        );
        assert_eq!(
            infer_single_source_table(&EngineKind::PostgreSql,
                "-- active users\nSELECT id, name FROM \"public\".\"users\" u WHERE u.active = 1 ORDER BY id DESC;",
            ),
            Some(TableRef::new(Some("public".to_string()), "users"))
        );
        assert_eq!(
            infer_single_source_table(&EngineKind::PostgreSql, "SELECT * FROM users u JOIN orders o ON u.id = o.user_id"),
            None
        );
        assert_eq!(
            infer_single_source_table(&EngineKind::PostgreSql, "SELECT * FROM users, orders"),
            None
        );
        assert_eq!(
            infer_single_source_table(&EngineKind::PostgreSql, "SELECT COUNT(*) FROM orders GROUP BY status"),
            None
        );
    }

    #[test]
    fn ambiguous_or_derived_columns_are_not_editable() {
        for sql in [
            "SELECT user_id AS id, name FROM orders",
            "SELECT 42 id, name FROM orders",
            "SELECT id + 1, name FROM orders",
            "SELECT DISTINCT id FROM orders",
            "SELECT * FROM orders; SELECT * FROM customers",
            "SELECT id FROM (SELECT * FROM orders) t",
            "SELECT * FROM customers AS t(id, name)",
            "SELECT * FROM orders UNION ALL SELECT * FROM customers",
            "SELECT * FROM generate_series(1, 3)",
        ] {
            assert!(infer_single_source_table(&EngineKind::PostgreSql, sql).is_none(), "{sql}");
        }
        assert_eq!(
            infer_single_source_table(&EngineKind::MySql, "SELECT t.* FROM `shop`.`items` t"),
            Some(TableRef::new(Some("shop".into()), "items")),
        );
    }

    #[test]
    fn composite_keys_require_all_components_and_a_single_table() {
        use database_domain::{ColumnInfo, ColumnMeta, DatabaseInfo, SchemaInfo, TableInfo, TableKind};
        let field = |name: &str| ColumnInfo {
            name: name.into(), data_type: "int".into(), nullable: false, default_value: None,
            is_primary_key: true, is_unique: false, auto_increment: false, comment: None,
        };
        let schema = |name: &str| SchemaInfo {
            name: name.into(),
            tables: vec![TableInfo {
                name: "orders".into(), schema: Some(name.into()), kind: TableKind::Table,
                row_count_estimate: None, columns: vec![field("tenant"), field("id")],
                indexes: vec![], foreign_keys: vec![], triggers: vec![], ddl: None,
            }],
            ..Default::default()
        };
        let catalog = CatalogSnapshot {
            databases: vec![DatabaseInfo {
                schemas: vec![schema("shop"), schema("archive")], ..Default::default()
            }], ..Default::default()
        };
        let table = TableRef::new(Some("shop".into()), "orders");
        let id = ColumnMeta::simple("id", "int");
        let tenant = ColumnMeta::simple("tenant", "int");
        let mut partial = vec![id.clone()];
        assert!(!bind_grid_keys(&catalog, &table, &mut partial));
        assert!(!partial[0].is_primary_key);
        let mut duplicate = vec![tenant.clone(), id.clone(), id.clone()];
        assert!(!bind_grid_keys(&catalog, &table, &mut duplicate));
        let mut full = vec![id, tenant];
        assert!(!bind_grid_keys(&catalog, &TableRef::new(None, "orders"), &mut full));
        assert!(bind_grid_keys(&catalog, &table, &mut full));
        assert!(full.iter().all(|c| c.is_primary_key));
    }

    #[test]
    fn interrupted_snapshot_write_preserves_previous_file() {
        struct Interrupted;
        impl serde::Serialize for Interrupted {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("interrupted"))
            }
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("data.json");
        store_json(&path, "saved").unwrap();
        assert!(store_json(&path, &Interrupted).is_err());
        assert_eq!(read_json::<String>(&path).as_deref(), Some("saved"));
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn console_snapshot_streams_unsaved_text_and_active_index() {
        let root = tempfile::tempdir().unwrap();
        let tabs = (0..12).map(|i| PersistedConsoleTab {
            id: Uuid::new_v4(),
            title: format!("SQL {i}"),
            connection_id: None,
            database_name: None,
            table_context: None,
            active_table_where: None,
            view: Default::default(),
            engine: EngineKind::Sqlite,
            file_path: None,
            saved_query_id: None,
            sql: format!("SELECT '雪', {i};\n"),
            saved_snapshot: "SELECT 1;".into(),
            minimized: i % 2 == 0,
        });
        save_console_session(root.path(), tabs, 9);
        let restored = load_console_session(root.path()).unwrap();
        assert_eq!(restored.active_idx, 9);
        assert_eq!(restored.tabs.len(), 12);
        assert_eq!(restored.tabs[11].lazy_sql.as_ref().map(|sql| sql.text()).as_deref(), Some("SELECT '雪', 11;\n"));
        assert_eq!(restored.tabs[11].saved_snapshot.text(), "SELECT 1;");
        assert!(restored.tabs[0].minimized);
        let serialized: PersistedConsoleSession = read_json(&root.path().join("console_tabs.json")).unwrap();
        let mut sample = serialized.tabs.into_iter().next().unwrap();
        sample.sql.clone_from(&sample.saved_snapshot);
        let clean = QueryTab::restore(sample.clone());
        assert!(!clean.dirty && clean.lazy_sql.is_none());
        assert_eq!(clean.saved_snapshot.text(), "SELECT 1;");
        sample.sql.clear();
        let draft = QueryTab::restore(sample);
        assert!(draft.dirty);
        assert_eq!(draft.lazy_sql.as_ref().map(|sql| sql.text()).as_deref(), Some(""));
        assert_eq!(draft.saved_snapshot.text(), "SELECT 1;");
    }

    #[test]
    fn large_inactive_tab_restores_the_draft_and_saved_copy_separately() {
        let home = tempfile::tempdir().unwrap();
        let sql = "SELECT 'draft 雪';\n".repeat(18_000);
        let saved = "SELECT 'previous';\n".repeat(18_000);
        let tab: PersistedConsoleTab = serde_json::from_value(serde_json::json!({
            "id": Uuid::new_v4(),
            "title": "Large.sql",
            "engine": {"kind":"Sqlite"},
            "sql": sql,
            "saved_snapshot": saved,
        })).unwrap();
        save_console_session(home.path(), std::iter::once(tab), 0);
        let mut session = load_console_session(home.path()).unwrap();
        let restored = &mut session.tabs[0];
        assert!(restored.dirty && restored.editor.is_none());
        assert_eq!(restored.lazy_sql.as_ref().unwrap().text(), sql);
        assert_eq!(restored.saved_snapshot.text(), saved);
        restored.saved_snapshot.expand();
        assert_eq!(restored.saved_snapshot.text(), saved);
        assert_eq!(restored.lazy_sql.as_ref().unwrap().text(), sql);
    }

    #[test]
    fn history_roundtrip_respects_max_limit() {
        let dir = std::env::temp_dir().join(format!("kosh_hist_test_{}", Uuid::new_v4()));
        let cid = Uuid::new_v4();
        let entries: Vec<HistoryEntry> = (0..5)
            .map(|i| HistoryEntry {
                timestamp: format!("10:00:0{i}"),
                engine: "SQLite".to_string(),
                connection_id: Some(cid),
                connection_name: Some("Local DB".to_string()),
                database_name: Some("main".to_string()),
                sql_preview: format!("SELECT {i}"),
                sql: format!("SELECT {i};"),
                duration_ms: 1.5,
                rows: 1,
                ok: true,
                error: None,
            })
            .collect();
        save_history(&dir, &entries, 3);
        let loaded = load_history(&dir, 3);
        assert_eq!(loaded.len(), 3);
        assert_eq!(loaded[0].sql, "SELECT 0;");
        assert_eq!(loaded[0].connection_id, Some(cid));
        assert_eq!(loaded[0].connection_name.as_deref(), Some("Local DB"));
        assert_eq!(loaded[0].database_name.as_deref(), Some("main"));
        assert_eq!(loaded[2].sql, "SELECT 2;");
        assert_eq!(load_history(&dir, 1).len(), 1);
        save_history(&dir, &entries[..1], 3);
        assert_eq!(load_history(&dir, 3).len(), 1);

        let legacy_json = r#"[{"timestamp":"09:00:00","engine":"PG","sql_preview":"SELECT 1","duration_ms":2.0,"rows":1,"ok":true,"error":null}]"#;
        let parsed_legacy: Vec<HistoryEntry> =
            serde_json::from_str(legacy_json).expect("legacy history deserializes");
        assert_eq!(parsed_legacy.len(), 1);
        assert_eq!(parsed_legacy[0].database_name, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn diagnostic_sql_covers_postgresql_mysql_and_sqlite() {
        let pg_ext = diagnostic_sql_for(&EngineKind::PostgreSql, "extensions", None, None);
        assert!(pg_ext.as_deref().is_some_and(|s| s.contains("pg_available_extensions")));
        let pg_seq = diagnostic_sql_for(&EngineKind::PostgreSql, "sequence", Some("public"), Some("orders_id_seq"));
        assert_eq!(pg_seq.as_deref(), Some("SELECT * FROM \"public\".\"orders_id_seq\";"));
        let my_sess = diagnostic_sql_for(&EngineKind::MySql, "sessions", None, None);
        assert_eq!(my_sess.as_deref(), Some("SHOW FULL PROCESSLIST;"));
        let sq_info = diagnostic_sql_for(&EngineKind::Sqlite, "system_info", None, None);
        assert_eq!(sq_info.as_deref(), Some("SELECT sqlite_version() AS sqlite_version;"));
    }

    #[test]
    fn mongo_and_redis_diagnostics_and_key_inspect_queries_are_native() {
        assert_eq!(
            diagnostic_sql_for(&EngineKind::MongoDb, "db_stats", Some("app"), None).as_deref(),
            Some(r#"{"dbStats": 1}"#)
        );
        assert_eq!(
            diagnostic_sql_for(&EngineKind::MongoDb, "roles", None, None).as_deref(),
            Some(r#"{"usersInfo": 1}"#)
        );
        assert_eq!(
            diagnostic_sql_for(&EngineKind::Valkey, "memory_stats", None, None).as_deref(),
            Some("MEMORY STATS")
        );
        assert_eq!(redis_inspect_query("user:42", "HASH"), "HGETALL user:42");
        assert_eq!(redis_inspect_query("queue:jobs", "LIST"), "LRANGE queue:jobs 0 100");
        assert_eq!(redis_inspect_query("my key", "STRING"), "GET \"my key\"");
    }

    #[test]
    fn persisted_console_tab_preserves_table_context_and_where_with_legacy_defaults() {
        let cid = Uuid::new_v4();
        let tab = PersistedConsoleTab {
            id: Uuid::new_v4(),
            title: "users".to_string(),
            connection_id: Some(cid),
            database_name: Some("app".to_string()),
            table_context: Some((cid, Some("app".to_string()), "users".to_string())),
            active_table_where: Some("status = 'active'".to_string()),
            view: Default::default(),
            engine: EngineKind::MySql,
            file_path: None,
            saved_query_id: None,
            sql: "SELECT * FROM `app`.`users` WHERE status = 'active';".to_string(),
            saved_snapshot: String::new(),
            minimized: false,
        };
        let raw = serde_json::to_string(&tab).expect("serialize tab");
        let back: PersistedConsoleTab = serde_json::from_str(&raw).expect("deserialize tab");
        assert_eq!(back.id, tab.id);
        assert_eq!(back.table_context, tab.table_context);
        assert_eq!(back.active_table_where.as_deref(), Some("status = 'active'"));

        let mut obj = serde_json::to_value(&tab).expect("tab to value");
        let map = obj.as_object_mut().expect("json object");
        map.remove("table_context");
        map.remove("active_table_where");
        map.remove("minimized");
        let parsed_legacy: PersistedConsoleTab =
            serde_json::from_value(obj).expect("legacy json deserializes");
        assert_eq!(parsed_legacy.table_context, None);
        assert_eq!(parsed_legacy.active_table_where, None);
        assert!(!parsed_legacy.minimized);
    }
}
