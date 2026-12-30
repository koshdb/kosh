//! Local admission control. Count one reservation per profile, including login
//! and disconnect, without contacting the server or sharing session state.
use super::LoginLimit;
use anyhow::{Context, Result, ensure};
use database_domain::{ConnectionProfile, EngineKind};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use uuid::Uuid;

pub(super) fn remote_uri(profile: &ConnectionProfile) -> Option<&str> {
    let uri = profile.uri.as_deref().filter(|s| !s.is_empty());
    match profile.engine {
        EngineKind::SqlServer | EngineKind::Sqlite | EngineKind::DuckDb => None, // This driver uses the host and port fields.
        EngineKind::LibSql => uri.or(profile.file_path.as_deref()).filter(|s| {
            s.starts_with("libsql://") || s.starts_with("https://") || s.starts_with("http://")
        }),
        _ => uri,
    }
}

fn local_file(profile: &ConnectionProfile) -> Option<&str> {
    match profile.engine {
        EngineKind::Sqlite | EngineKind::DuckDb | EngineKind::LibSql
            if remote_uri(profile).is_none() =>
        {
            Some(
                profile
                    .file_path
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&profile.database),
            )
        }
        _ => None,
    }
}

/// The former per-profile option cannot relax the limit. A private in-memory
/// database has no shared target and is already isolated by profile UUID.
pub fn server_connection_limit(profile: &ConnectionProfile) -> Option<usize> {
    match local_file(profile) {
        Some("" | ":memory:") => None,
        _ => Some(1),
    }
}

type Endpoint = (String, u16);

/// Normalize an endpoint without resolving its name or contacting the server.
pub fn endpoint(host: &str, port: u16) -> Endpoint {
    let host = host.trim().trim_end_matches('.').trim_matches(['[', ']']);
    let name = if host.is_empty() || host.starts_with('/') {
        "localhost".into()
    } else if let Ok(ip) = host.parse::<IpAddr>() {
        ip.to_canonical().to_string()
    } else {
        // Canonicalize IDNs, percent escapes and abbreviated IPv4 literals.
        url::Host::parse(host)
            .map(|h| h.to_string())
            .unwrap_or_else(|_| host.to_ascii_lowercase())
    };
    if name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
        ("localhost".into(), port)
    } else {
        (name, port)
    }
}

fn host_port(raw: &str) -> (&str, Option<u16>) {
    if let Some((host, port)) = raw.rsplit_once(':')
        && (!host.contains(':') || host.ends_with(']'))
        && let Ok(port) = port.parse()
    {
        return (host, Some(port));
    }
    (raw, None)
}

// PostgreSQL also accepts key=value strings. Skip all unrelated fields,
// including quoted passwords with whitespace, backslashes and embedded '='.
fn postgres_fields(mut input: &str, mut field: impl FnMut(&str, &str)) {
    while let Some((key, rest)) = input.trim_start().split_once('=') {
        let value = rest.trim_start();
        let quoted = value.starts_with('\'');
        let mut chars = value[usize::from(quoted)..].chars();
        let mut text = String::new();
        let key = key.trim_end();
        let relevant = matches!(key, "host" | "hostaddr" | "port");
        while let Some(ch) = chars.next() {
            if (quoted && ch == '\'') || (!quoted && ch.is_whitespace()) {
                break;
            }
            let ch = if ch == '\\' {
                chars.next().unwrap_or(ch)
            } else {
                ch
            };
            if relevant {
                text.push(ch);
            }
        }
        if relevant {
            field(key, &text);
        }
        input = chars.as_str();
    }
}

fn endpoints(profile: &ConnectionProfile) -> HashSet<Endpoint> {
    let Some(uri) = remote_uri(profile) else {
        return HashSet::from([endpoint(&profile.host, profile.effective_port())]);
    };

    let mut port = profile
        .engine
        .default_port()
        .unwrap_or_else(|| profile.effective_port());
    let mut hosts = Vec::new();
    let mut addresses = Vec::new();
    let mut ports = Vec::new();
    let mut field = |key: &str, value: &str| match key {
        "host" => hosts.extend(value.split(',').map(str::to_owned)),
        "hostaddr" => addresses.extend(value.split(',').map(str::to_owned)),
        "port" => ports.extend(value.split(',').map(|s| s.parse::<u16>().ok())),
        _ => {}
    };

    let uri = uri.trim();
    // mysql_async uses an explicit socket even with prefer_socket disabled.
    // Its last socket parameter wins. Host and TCP port are ignored in this case.
    if matches!(profile.engine, EngineKind::MySql | EngineKind::MariaDb)
        && let Ok(parsed) = url::Url::parse(uri)
        && let Some(socket) = parsed
            .query_pairs()
            .filter_map(|(k, v)| (k == "socket").then_some(v))
            .last()
    {
        // Fold repeated separators and "." without following symlinks or
        // touching a network filesystem while the session list is drawn.
        let path = std::path::Path::new(socket.as_ref());
        let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let normalized = absolute.components().collect::<std::path::PathBuf>();
        return HashSet::from([(format!("socket:{}", normalized.display()), 0)]);
    }
    let postgres = profile.engine == EngineKind::PostgreSql;
    if postgres && !uri.starts_with("postgres://") && !uri.starts_with("postgresql://") {
        postgres_fields(uri, field);
    } else if let Some((scheme, rest)) = uri.split_once("://") {
        if scheme.eq_ignore_ascii_case("http") {
            port = 80;
        } else if scheme.eq_ignore_ascii_case("https") {
            port = 443;
        }
        // Discard credentials *before* splitting replica/failover host lists.
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let servers = authority.rsplit('@').next().unwrap_or_default();
        if !servers.is_empty() {
            field("host", servers);
        }
        if postgres && let Some((_, query)) = rest.split_once('?') {
            for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
                field(&key, &value);
            }
        }
    }
    if hosts.is_empty() && addresses.is_empty() {
        hosts.push("localhost".into());
    }

    // Include both the logical name and PostgreSQL's optional IP override.
    // No DNS resolution, service discovery, database names or credentials.
    let mut targets = HashSet::new();
    for list in [&hosts, &addresses] {
        for (i, raw) in list.iter().enumerate() {
            let (host, explicit) = host_port(raw);
            let configured = ports
                .get(if ports.len() == 1 { 0 } else { i })
                .copied()
                .flatten();
            let from_host = hosts.get(i).and_then(|h| host_port(h).1);
            targets.insert(endpoint(
                host,
                explicit.or(configured).or(from_host).unwrap_or(port),
            ));
        }
    }
    targets
}

enum Request {
    Network(HashSet<Endpoint>),
    File(std::path::PathBuf),
}

impl Request {
    fn new(profile: &ConnectionProfile) -> Option<Self> {
        server_connection_limit(profile)?;
        if let Some(path) = local_file(profile) {
            // Use the same path precedence as SQLite and DuckDB. The UI can
            // inspect reservations without statting a file on a remote drive.
            let file = url::Url::parse(path)
                .ok()
                .and_then(|uri| uri.to_file_path().ok())
                .unwrap_or_else(|| path.into());
            return Some(Self::File(std::path::absolute(&file).unwrap_or(file)));
        }
        Some(Self::Network(endpoints(profile)))
    }

    fn conflicts(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Network(a), Self::Network(b)) => !a.is_disjoint(b),
            (Self::File(a), Self::File(b)) => a == b,
            _ => false,
        }
    }

    fn usage(&self, active: &Active) -> (usize, usize) {
        (
            usize::from(active.values().any(|(r, _)| self.conflicts(r))),
            1,
        )
    }
}

type Active = HashMap<Uuid, (Request, watch::Sender<()>)>;

#[derive(Default)]
pub(super) struct ServerLimits {
    active: Arc<Mutex<Active>>,
    refusals: Arc<Mutex<Vec<Refusal>>>,
}

struct Refusal {
    endpoints: HashSet<Endpoint>,
    account: Option<String>,
    limit: LoginLimit,
    until: Instant,
}

fn mysql_user(profile: &ConnectionProfile) -> String {
    remote_uri(profile)
        .and_then(|s| url::Url::parse(s).ok())
        .map(|url| {
            percent_encoding::percent_decode_str(url.username())
                .decode_utf8_lossy()
                .into_owned()
        })
        .unwrap_or_else(|| profile.username.clone())
}

pub(super) struct Permit {
    active: Arc<Mutex<Active>>,
    id: Uuid,
}

impl Drop for Permit {
    fn drop(&mut self) {
        // Dropping the sender wakes an edit/reconnect waiting on this UUID.
        self.active.lock().remove(&self.id);
    }
}

// The worker may exit immediately after a failed idle reconnect. Keep the
// limit in the manager without copying the profile, credentials or URI.
pub(crate) struct LoginTracker {
    refusals: Arc<Mutex<Vec<Refusal>>>,
    endpoints: HashSet<Endpoint>,
    account: String,
}

impl LoginTracker {
    pub(crate) fn record(&self, limit: LoginLimit) {
        let mut holds = self.refusals.lock();
        let now = Instant::now();
        holds.retain(|r| r.until > now);
        let account = (limit != LoginLimit::ServerFull).then_some(&self.account);
        // A worker can repeat the same refusal during the pause. Retrying
        // locally must not move the end of the cooldown.
        if holds
            .iter()
            .any(|r| r.endpoints == self.endpoints && r.account.as_ref() == account)
        {
            return;
        }
        holds.push(Refusal {
            endpoints: self.endpoints.clone(),
            account: account.cloned(),
            limit,
            until: now + Duration::from_secs(15),
        });
    }
}

impl ServerLimits {
    pub(super) fn tracker(&self, profile: &ConnectionProfile) -> Option<LoginTracker> {
        matches!(profile.engine, EngineKind::MySql | EngineKind::MariaDb).then(|| LoginTracker {
            refusals: self.refusals.clone(),
            endpoints: endpoints(profile),
            account: mysql_user(profile),
        })
    }

    pub(super) fn refused(&self, profile: &ConnectionProfile, limit: LoginLimit) {
        if let Some(tracker) = self.tracker(profile) {
            tracker.record(limit);
        }
    }

    fn check_refusal(&self, profile: &ConnectionProfile, request: &Request) -> Result<()> {
        if !matches!(profile.engine, EngineKind::MySql | EngineKind::MariaDb) {
            return Ok(());
        }
        let Request::Network(addresses) = request else {
            return Ok(());
        };
        let now = Instant::now();
        let mut holds = self.refusals.lock();
        holds.retain(|r| r.until > now);
        if holds.is_empty() {
            return Ok(());
        }
        let account = mysql_user(profile);
        if let Some(hold) = holds.iter().find(|r| {
            !r.endpoints.is_disjoint(addresses)
                && r.account.as_ref().is_none_or(|user| user == &account)
        }) {
            let seconds = hold.until.saturating_duration_since(now).as_secs() + 1;
            anyhow::bail!(
                "{}. New logins paused. Reuse an open session or try again in {seconds}s.",
                hold.limit
            );
        }
        Ok(())
    }

    pub(super) fn usage(&self, profile: &ConnectionProfile) -> Option<(usize, usize)> {
        let request = Request::new(profile)?;
        Some(request.usage(&self.active.lock()))
    }

    pub(super) async fn reserve(&self, profile: &ConnectionProfile) -> Result<Option<Permit>> {
        let Some(request) = Request::new(profile) else {
            return Ok(None);
        };
        let id = profile.id;
        loop {
            let mut previous = {
                let mut active = self.active.lock();
                if let Some((_, closed)) = active.get(&id) {
                    closed.subscribe()
                } else {
                    self.check_refusal(profile, &request)?;
                    let (used, cap) = request.usage(&active);
                    ensure!(
                        used < cap,
                        "Server connection limit reached ({cap}). Reuse a connected profile or disconnect one before connecting another."
                    );
                    active.insert(id, (request, watch::channel(()).0));
                    return Ok(Some(Permit {
                        active: self.active.clone(),
                        id,
                    }));
                }
            };
            // An edit may enqueue a new login before the old close future runs.
            // Never hold the registry lock during I/O or while waiting.
            tokio::time::timeout(super::connect_timeout_for(profile), previous.changed())
                .await
                .context("The previous connection is still closing. Try again shortly.")?
                .ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn idle_refusal_outlives_worker_without_extending_the_pause() {
        let limits = ServerLimits::default();
        let profile = ConnectionProfile::new("resume", EngineKind::MySql);
        let permit = limits.reserve(&profile).await.unwrap();
        let tracker = limits.tracker(&profile).unwrap();
        tracker.record(LoginLimit::ServerFull);
        let until = limits.refusals.lock()[0].until;
        tracker.record(LoginLimit::ServerFull);
        drop(tracker);
        drop(permit);
        assert!(limits.reserve(&profile).await.is_err());
        let holds = limits.refusals.lock();
        assert_eq!(holds.len(), 1);
        assert_eq!(holds[0].until, until);
    }

    #[tokio::test]
    async fn socket_reservations_and_refusals_follow_the_socket() {
        let limits = ServerLimits::default();
        let mut first = ConnectionProfile::new("first", EngineKind::MySql);
        first.uri = Some("mysql://localhost/db?socket=%2Ftmp%2Fa".into());
        let mut alias = ConnectionProfile::new("alias", EngineKind::MariaDb);
        alias.uri = Some("mysql://remote:3307/other?socket=/tmp//./a".into());
        let mut second = ConnectionProfile::new("second", EngineKind::MySql);
        second.uri = Some("mysql://localhost/db?socket=/tmp/b".into());
        let permit = limits.reserve(&first).await.unwrap();
        assert!(limits.reserve(&alias).await.is_err());
        assert!(limits.reserve(&second).await.is_ok());
        limits.refused(&first, LoginLimit::ServerFull);
        drop(permit);
        assert!(limits.reserve(&alias).await.is_err());
        assert!(limits.reserve(&second).await.is_ok());
        second.uri = Some("mysql://localhost/db".into());
        assert!(limits.reserve(&second).await.is_ok());
    }

    #[tokio::test]
    async fn worker_exit_preserves_only_the_refused_endpoint_or_account() {
        let limits = ServerLimits::default();
        let mut profile = ConnectionProfile::new("first", EngineKind::MySql);
        profile.uri = Some("mysql://worker%2B1:secret@localhost:3306/app".into());
        let mut other = ConnectionProfile::new("second", EngineKind::MariaDb);
        other.host = "127.0.0.1".into();
        other.username = "worker+1".into();
        for kind in [
            LoginLimit::AccountFull,
            LoginLimit::AccountQuota,
            LoginLimit::ServerFull,
        ] {
            let permit = limits.reserve(&profile).await.unwrap();
            limits.refused(&profile, kind);
            drop(permit);
            for _ in 0..6 {
                let message = limits.reserve(&other).await.err().unwrap().to_string();
                assert!(message.contains("paused") && !message.contains("secret"));
            }
            let mut different = other.clone();
            different.username = "reader".into();
            assert_eq!(
                limits.reserve(&different).await.is_ok(),
                kind != LoginLimit::ServerFull
            );
            different.port = Some(3307);
            assert!(limits.reserve(&different).await.is_ok());
            limits.refusals.lock()[0].until = Instant::now();
            assert!(limits.reserve(&other).await.is_ok());
        }
    }

    #[test]
    fn legacy_options_cannot_open_a_second_session() {
        for engine in [
            EngineKind::MySql,
            EngineKind::MariaDb,
            EngineKind::PostgreSql,
            EngineKind::MongoDb,
            EngineKind::Redis,
            EngineKind::Valkey,
            EngineKind::SqlServer,
            EngineKind::ClickHouse,
            EngineKind::S3,
            EngineKind::RabbitMq,
            EngineKind::Jenkins,
            EngineKind::Kubernetes,
            EngineKind::External("custom".into()),
        ] {
            let mut p = ConnectionProfile::new("test", engine);
            assert_eq!(server_connection_limit(&p), Some(1));
            for value in ["1", "2", "0", "99", ""] {
                p.options
                    .insert("server_connection_limit".into(), value.into());
                assert_eq!(server_connection_limit(&p), Some(1));
            }
        }
    }

    #[tokio::test]
    async fn files_share_the_limit_even_across_compatible_engines() -> Result<()> {
        let limits = ServerLimits::default();
        let mut p = ConnectionProfile::new("sqlite", EngineKind::Sqlite);
        p.file_path = Some("local.db".into());
        let permit = limits.reserve(&p).await?;
        let mut other = ConnectionProfile::new("libsql", EngineKind::LibSql);
        other.database = "./local.db".into();
        assert_eq!(limits.usage(&other), Some((1, 1)));
        assert!(limits.reserve(&other).await.is_err());
        other.file_path = Some("unrelated.db".into());
        assert_eq!(limits.usage(&other), Some((0, 1)));
        drop(permit);
        assert_eq!(limits.usage(&p), Some((0, 1)));
        Ok(())
    }

    #[test]
    fn endpoints_ignore_credentials_and_normalize_default_ports_and_loopbacks() {
        let mut p = ConnectionProfile::new("test", EngineKind::MySql);
        let local = endpoints(&p);
        p.port = Some(1234); // The URI takes precedence.
        for uri in [
            "mysql://name:password@LOCALHOST./db?password=secret",
            "mysql://[::1]:3306",
            "mysql://[::ffff:127.0.0.1]/",
            "mysql://127.0.0.2",
            "mysql://%6cocalhost",
        ] {
            p.uri = Some(uri.into());
            assert_eq!(endpoints(&p), local);
        }
        p.uri = Some("mysql://LOCALHOST:3307".into());
        assert_ne!(endpoints(&p), local);
    }

    #[test]
    fn only_private_memory_databases_are_exempt() {
        let limits = ServerLimits::default();
        for engine in [EngineKind::Sqlite, EngineKind::DuckDb, EngineKind::LibSql] {
            let p = ConnectionProfile::new("test", engine);
            assert_eq!(limits.usage(&p), None);
        }
        let mut p = ConnectionProfile::new("remote", EngineKind::LibSql);
        p.file_path = Some("libsql://endpoint.example/db".into());
        assert_eq!(limits.usage(&p), Some((0, 1)));
        assert_eq!(
            endpoints(&p),
            HashSet::from([endpoint("endpoint.example", 443)])
        );
        p.uri = Some("http://endpoint.example".into());
        assert_eq!(
            endpoints(&p),
            HashSet::from([endpoint("endpoint.example", 80)])
        );
    }

    #[test]
    fn postgres_failover_names_and_addresses_are_all_reserved() {
        let mut p = ConnectionProfile::new("test", EngineKind::PostgreSql);
        let expected = HashSet::from([
            endpoint("primary.example", 5432),
            endpoint("backup.example", 5433),
            endpoint("192.0.2.1", 5432),
            endpoint("192.0.2.2", 5433),
        ]);
        for uri in [
            "postgresql://user:p,ass@primary.example,BACKUP.EXAMPLE:5433/db?hostaddr=192.0.2.1,192.0.2.2",
            "postgres:///db?host=primary.example%2Cbackup.example&hostaddr=192.0.2.1,192.0.2.2&port=5432,5433",
            r"password='quote\' host=private' host = 'primary.example,backup.example' hostaddr=192.0.2.1,192.0.2.2 port=5432,5433",
        ] {
            p.uri = Some(uri.into());
            assert_eq!(endpoints(&p), expected);
        }
    }

    #[tokio::test]
    async fn a_full_seed_blocks_the_whole_cluster_without_reserving_other_hosts() -> Result<()> {
        let limits = ServerLimits::default();
        let mut cluster = ConnectionProfile::new("replicas", EngineKind::MongoDb);
        cluster
            .options
            .insert("server_connection_limit".into(), "2".into());
        cluster.uri = Some("mongodb://first,second,second:27017/?replicaSet=test".into());
        let mut p = ConnectionProfile::new("test", EngineKind::MongoDb);
        p.host = "second".into();
        let _permit = limits.reserve(&p).await?;
        assert_eq!(limits.usage(&cluster), Some((1, 1)));
        assert!(limits.reserve(&cluster).await.is_err());
        p.host = "first".into();
        assert_eq!(limits.usage(&p), Some((0, 1)));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn simultaneous_profiles_share_one_reservation_across_engines() -> Result<()> {
        let limits = Arc::new(ServerLimits::default());
        let mut p = ConnectionProfile::new("test", EngineKind::MariaDb);
        let single = ConnectionProfile::new("test", EngineKind::MySql);
        assert_eq!(limits.usage(&p), Some((0, 1)));
        p.options
            .insert("server_connection_limit".into(), "2".into());
        let pending = (0..32).map(|i| {
            let limits = limits.clone();
            tokio::spawn(async move {
                let mut p = ConnectionProfile::new("test", EngineKind::MySql);
                p.username = i.to_string();
                p.options
                    .insert("server_connection_limit".into(), "2".into());
                limits.reserve(&p).await
            })
        });
        let permits = futures::future::try_join_all(pending).await?;
        assert_eq!(permits.iter().filter(|p| p.is_ok()).count(), 1);
        assert_eq!(limits.usage(&p), Some((1, 1)));
        assert!(limits.reserve(&single).await.is_err());
        drop(permits);
        let permit = limits.reserve(&single).await?;
        assert_eq!(limits.usage(&p), Some((1, 1)));
        assert!(limits.reserve(&p).await.is_err());
        p.port = Some(3307);
        assert_eq!(limits.usage(&p), Some((0, 1)));
        drop(permit);
        assert_eq!(limits.usage(&single), Some((0, 1)));
        Ok(())
    }

    #[tokio::test]
    async fn edit_waits_for_the_previous_generation_to_close() -> Result<()> {
        let limits = ServerLimits::default();
        let p = ConnectionProfile::new("test", EngineKind::PostgreSql);
        let first = limits.reserve(&p).await?;
        let mut next = Box::pin(limits.reserve(&p));
        assert!(futures::poll!(&mut next).is_pending());
        drop(first);
        let _second = next.await?;
        assert_eq!(limits.usage(&p), Some((1, 1)));
        Ok(())
    }
}
