//! Local admission control. Count one reservation per profile, including login
//! and disconnect, without contacting the server or sharing session state.
use anyhow::{Context, Result, ensure};
use database_domain::{ConnectionProfile, EngineKind};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use tokio::sync::watch;
use uuid::Uuid;

fn remote_uri(profile: &ConnectionProfile) -> Option<&str> {
    let uri = profile.uri.as_deref().filter(|s| !s.is_empty());
    match profile.engine {
        EngineKind::SqlServer => None, // This driver uses the host and port fields.
        EngineKind::LibSql => uri.or(profile.file_path.as_deref()).filter(|s| {
            s.starts_with("libsql://") || s.starts_with("https://") || s.starts_with("http://")
        }),
        _ => uri,
    }
}

/// Maximum number of profiles for a configured network address. Embedded
/// engines and third-party plugins without a known transport have no such cap.
pub fn server_connection_limit(profile: &ConnectionProfile) -> Option<usize> {
    match profile.engine {
        EngineKind::Sqlite | EngineKind::DuckDb | EngineKind::External(_) => None,
        EngineKind::LibSql if remote_uri(profile).is_none() => None,
        // Keep room for the driver's separate monitoring connection.
        EngineKind::MongoDb => Some(1),
        _ => Some(profile_limit(
            &profile.engine,
            profile
                .options
                .get("server_connection_limit")
                .map(String::as_str),
        )),
    }
}

pub fn profile_limit(engine: &EngineKind, setting: Option<&str>) -> usize {
    match setting.map(str::trim) {
        Some("1") => 1,
        Some("2") => 2,
        _ if matches!(engine, EngineKind::MySql | EngineKind::MariaDb) => 1,
        _ => 2,
    }
}

type Endpoint = (String, u16);

pub(crate) fn endpoint(host: &str, port: u16) -> Endpoint {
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

    let mut port = profile.engine.default_port().unwrap_or_default();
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

struct Request {
    targets: HashSet<Endpoint>,
    cap: usize,
}

impl Request {
    fn new(profile: &ConnectionProfile) -> Option<Self> {
        let cap = server_connection_limit(profile)?;
        Some(Self {
            targets: endpoints(profile),
            cap,
        })
    }

    fn usage(&self, active: &Active) -> (usize, usize) {
        self.targets
            .iter()
            .map(|address| {
                active
                    .values()
                    .filter(|(r, _)| r.targets.contains(address))
                    .fold((0, self.cap), |(used, cap), (r, _)| {
                        (used + 1, cap.min(r.cap))
                    })
            })
            .min_by_key(|(used, cap)| (cap.saturating_sub(*used), *cap))
            .unwrap_or((0, self.cap))
    }
}

type Active = HashMap<Uuid, (Request, watch::Sender<()>)>;

#[derive(Default)]
pub(super) struct ServerLimits(Arc<Mutex<Active>>);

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

impl ServerLimits {
    pub(super) fn usage(&self, profile: &ConnectionProfile) -> Option<(usize, usize)> {
        let request = Request::new(profile)?;
        Some(request.usage(&self.0.lock()))
    }

    pub(super) async fn reserve(&self, profile: &ConnectionProfile) -> Result<Option<Permit>> {
        let Some(request) = Request::new(profile) else {
            return Ok(None);
        };
        let id = profile.id;
        loop {
            let mut previous = {
                let mut active = self.0.lock();
                if let Some((_, closed)) = active.get(&id) {
                    closed.subscribe()
                } else {
                    let (used, cap) = request.usage(&active);
                    ensure!(
                        used < cap,
                        "Server connection limit reached ({cap}). Reuse a connected profile or disconnect one before connecting another."
                    );
                    active.insert(id, (request, watch::channel(()).0));
                    return Ok(Some(Permit {
                        active: self.0.clone(),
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

    fn strict(profile: &mut ConnectionProfile) {
        profile
            .options
            .insert("server_connection_limit".into(), "1".into());
    }

    #[test]
    fn mysql_two_sessions_require_an_explicit_choice() {
        for engine in [EngineKind::MySql, EngineKind::MariaDb] {
            for setting in [None, Some("1"), Some("0"), Some("99"), Some("")] {
                assert_eq!(profile_limit(&engine, setting), 1);
            }
            assert_eq!(profile_limit(&engine, Some(" 2 ")), 2);
        }
        assert_eq!(profile_limit(&EngineKind::PostgreSql, None), 2);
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
    fn embedded_and_unknown_transports_are_exempt_but_remote_libsql_counts() {
        let limits = ServerLimits::default();
        for engine in [
            EngineKind::Sqlite,
            EngineKind::DuckDb,
            EngineKind::LibSql,
            EngineKind::External("plugin".into()),
        ] {
            let mut p = ConnectionProfile::new("test", engine);
            strict(&mut p);
            assert_eq!(limits.usage(&p), None);
        }
        let mut p = ConnectionProfile::new("remote", EngineKind::LibSql);
        p.file_path = Some("libsql://endpoint.example/db".into());
        assert_eq!(limits.usage(&p), Some((0, 2)));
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
    async fn simultaneous_profiles_never_exceed_the_strictest_live_limit() -> Result<()> {
        let limits = Arc::new(ServerLimits::default());
        let mut p = ConnectionProfile::new("test", EngineKind::MariaDb);
        let mut single = ConnectionProfile::new("test", EngineKind::MySql);
        strict(&mut single);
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
        assert_eq!(permits.iter().filter(|p| p.is_ok()).count(), 2);
        assert_eq!(limits.usage(&p), Some((2, 2)));
        assert!(limits.reserve(&single).await.is_err());
        drop(permits);
        let permit = limits.reserve(&single).await?;
        assert_eq!(limits.usage(&p), Some((1, 1)));
        assert!(limits.reserve(&p).await.is_err());
        p.port = Some(3307);
        assert_eq!(limits.usage(&p), Some((0, 2)));
        drop(permit);
        assert_eq!(limits.usage(&single), Some((0, 1)));
        Ok(())
    }

    #[tokio::test]
    async fn edit_waits_for_the_previous_generation_to_close() -> Result<()> {
        let limits = ServerLimits::default();
        let mut p = ConnectionProfile::new("test", EngineKind::PostgreSql);
        strict(&mut p);
        let first = limits.reserve(&p).await?;
        let mut next = Box::pin(limits.reserve(&p));
        assert!(futures::poll!(&mut next).is_pending());
        drop(first);
        let _second = next.await?;
        assert_eq!(limits.usage(&p), Some((1, 1)));
        Ok(())
    }
}
