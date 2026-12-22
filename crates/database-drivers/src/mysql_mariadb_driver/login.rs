//! Limit login attempts independently of active sessions. Failed initial
//! connections have no session to remember a server's refusal.
use crate::session_manager::endpoint;
use anyhow::{Context, Result};
use mysql_async::{Conn, Opts};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

const PAUSE: Duration = Duration::from_secs(15);

type Address = (String, u16);
type Gate = Arc<Mutex<Vec<Refusal>>>;

static LOGINS: LazyLock<parking_lot::Mutex<HashMap<Address, Gate>>> =
    LazyLock::new(Default::default);

struct Refusal {
    until: Instant,
    code: u16,
    // An account quota must not block another account using the same host.
    user: Option<String>,
}

impl Refusal {
    fn message(&self, now: Instant) -> anyhow::Error {
        let seconds = self.until.saturating_duration_since(now).as_secs() + 1;
        let reason = if self.user.is_none() {
            "server is full"
        } else {
            "account has reached its connection limit"
        };
        anyhow::anyhow!(
            "MySQL {reason} ({}). New logins paused. Reuse an open session or try again in {seconds}s.",
            self.code
        )
    }
}

fn gate(opts: &Opts) -> Gate {
    let key = match opts.socket() {
        Some(path) => (path.to_owned(), 0),
        None => endpoint(opts.ip_or_hostname(), opts.tcp_port()),
    };
    let mut logins = LOGINS.lock();
    // A waiter holds a strong reference before taking the async lock.
    // Never wait for network I/O while holding the map lock.
    logins.retain(|_, gate| {
        Arc::strong_count(gate) > 1
            || gate
                .try_lock()
                .map_or(true, |last| last.iter().any(|r| r.until > Instant::now()))
    });
    logins.entry(key).or_default().clone()
}

pub(super) async fn connect(opts: Opts, timeout: Duration) -> Result<Conn> {
    let gate = gate(&opts);
    let mut paused = gate.lock().await;
    let now = Instant::now();
    paused.retain(|r| r.until > now);
    if let Some(refused) = paused.iter().find(|r| {
        r.user
            .as_deref()
            .is_none_or(|u| u == opts.user().unwrap_or_default())
    }) {
        return Err(refused.message(now));
    }

    let err = match tokio::time::timeout(timeout, Conn::new(opts.clone()))
        .await
        .context("MySQL/MariaDB connection timed out")?
    {
        Ok(conn) => return Ok(conn),
        Err(mysql_async::Error::Server(err)) => err,
        Err(other) => return Err(other.into()),
    };
    let user = match err.code {
        1040 => None,
        1203 => Some(opts.user().unwrap_or_default().to_owned()),
        1226 if err
            .message
            .to_ascii_lowercase()
            .contains("max_user_connections") =>
        {
            Some(opts.user().unwrap_or_default().to_owned())
        }
        _ => return Err(mysql_async::Error::Server(err).into()),
    };
    let refusal = Refusal {
        code: err.code,
        user,
        until: Instant::now() + PAUSE,
    };
    let message = refusal.message(Instant::now());
    paused.push(refusal);
    Err(message)
}
