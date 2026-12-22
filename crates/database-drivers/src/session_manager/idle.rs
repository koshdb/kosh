//! Idle handling for packaged network drivers without a native idle timer.
//! The worker stays alive. Its database client (including topology monitors
//! and HTTP pools) is dropped, then created lazily for the next operation.
use super::{DatabaseSession, ObjectKind, browser_idle_timeout_for};
use crate::worker::Connector;
use anyhow::{Result, ensure};
use async_trait::async_trait;
use database_domain::{
    CatalogSnapshot, ConnectionProfile, EngineKind, QueryResult, SessionActivity,
};
use parking_lot::RwLock;
use std::{ops::Deref, sync::Arc, time::Duration};
use tokio::{
    sync::{Mutex, MutexGuard},
    time::Instant,
};

type Client = Arc<dyn DatabaseSession>;

/// Run the connector once and let Kosh release idle network clients. Independent
/// adapters call this with their raw connector, e.g.
/// `open_with_idle(profile, |p| Box::pin(connect(p))).await`. Engines with a
/// native idle policy, local databases and unknown transports pass through.
pub async fn open_with_idle(profile: &ConnectionProfile, connect: Connector) -> Result<Client> {
    let driver = connect(profile).await?;
    let idle = browser_idle_timeout_for(profile);
    if idle.is_zero()
        || !matches!(
            profile.engine,
            EngineKind::SqlServer
                | EngineKind::MongoDb
                | EngineKind::ClickHouse
                | EngineKind::LibSql
        )
        || (profile.engine == EngineKind::LibSql
            && super::server_limits::remote_uri(profile).is_none())
    {
        return Ok(driver);
    }
    let database = driver.active_database();
    let state = Arc::new(Mutex::new(State {
        client: Some(driver),
        pinned: false,
        closed: false,
        used: Instant::now(),
    }));
    release_after(&state, idle);
    Ok(Arc::new(IdleSession {
        profile: profile.clone(),
        connect,
        state,
        idle,
        database: RwLock::new(database),
    }))
}

struct IdleSession {
    profile: ConnectionProfile,
    connect: Connector,
    state: Arc<Mutex<State>>,
    idle: Duration,
    database: RwLock<Option<String>>,
}

struct State {
    client: Option<Client>,
    pinned: bool,
    closed: bool,
    used: Instant,
}

fn release_after(state: &Arc<Mutex<State>>, idle: Duration) {
    let state = Arc::downgrade(state);
    tokio::spawn(async move {
        let mut delay = idle;
        loop {
            tokio::time::sleep(delay).await;
            let Some(slot) = state.upgrade() else { return };
            let mut guard = slot.lock().await;
            if guard.closed || guard.pinned {
                return;
            }
            delay = idle.saturating_sub(guard.used.elapsed());
            if delay.is_zero() {
                // Hold the operation lock through shutdown. A waking tab must
                // not begin a login while the previous transport is closing.
                if let Some(driver) = guard.client.take() {
                    let _ = driver.close().await;
                }
                return;
            }
        }
    });
}

struct Operation<'a> {
    state: MutexGuard<'a, State>,
    database: &'a RwLock<Option<String>>,
}

impl Deref for Operation<'_> {
    type Target = dyn DatabaseSession;
    fn deref(&self) -> &Self::Target {
        self.state
            .client
            .as_deref()
            .expect("operation holds an open client")
    }
}

impl Drop for Operation<'_> {
    fn drop(&mut self) {
        // Even a failed command may have changed the active database.
        *self.database.write() = self.active_database();
        self.state.used = Instant::now();
    }
}

enum Usage {
    Browse,
    Command,
}

impl IdleSession {
    async fn operation(&self, usage: Usage) -> Result<Operation<'_>> {
        let mut state = self.state.lock().await;
        ensure!(!state.closed, "Session closed. Reconnect to continue.");
        if state.client.is_none() {
            let client = (self.connect)(&self.profile).await?;
            let target = self.database.read().clone();
            if let Some(database) = target
                && client.active_database().as_ref() != Some(&database)
                && let Err(err) = client.set_active_database(&database).await
            {
                let _ = client.close().await;
                return Err(err);
            }
            state.client = Some(client);
            release_after(&self.state, self.idle);
        }
        // A command may have started a transaction, even when its reply
        // was lost. Never expire that client and silently run outside it.
        if matches!(usage, Usage::Command) {
            state.pinned = true;
        }
        Ok(Operation {
            state,
            database: &self.database,
        })
    }
}

#[async_trait]
impl DatabaseSession for IdleSession {
    fn engine(&self) -> &EngineKind {
        &self.profile.engine
    }

    fn active_database(&self) -> Option<String> {
        self.database.read().clone()
    }

    async fn activity(&self) -> SessionActivity {
        let Ok(state) = self.state.try_lock() else {
            return SessionActivity::Busy;
        };
        if state.closed {
            return SessionActivity::Unavailable;
        }
        let Some(driver) = &state.client else {
            return SessionActivity::Released;
        };
        match driver.activity().await {
            SessionActivity::Ready if state.pinned => SessionActivity::Pinned,
            SessionActivity::Ready => SessionActivity::Browsing,
            other => other,
        }
    }

    async fn set_active_database(&self, database: &str) -> Result<()> {
        self.operation(Usage::Browse)
            .await?
            .set_active_database(database)
            .await
    }

    async fn ping(&self) -> Result<()> {
        self.operation(Usage::Browse).await?.ping().await
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        self.operation(Usage::Browse)
            .await?
            .introspect_catalog()
            .await
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        self.operation(Usage::Command)
            .await?
            .execute(query, max_rows)
            .await
    }

    async fn fetch_table_page(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        self.operation(Usage::Browse)
            .await?
            .fetch_table_page(schema, table, offset, limit)
            .await
    }

    async fn fetch_table_page_where(
        &self,
        schema: Option<&str>,
        table: &str,
        filter: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        self.operation(Usage::Browse)
            .await?
            .fetch_table_page_where(schema, table, filter, offset, limit)
            .await
    }

    async fn explain(&self, query: &str) -> Result<String> {
        self.operation(Usage::Command).await?.explain(query).await
    }

    async fn get_object_ddl(
        &self,
        kind: ObjectKind,
        schema: Option<&str>,
        name: &str,
    ) -> Result<String> {
        self.operation(Usage::Browse)
            .await?
            .get_object_ddl(kind, schema, name)
            .await
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        self.operation(Usage::Command)
            .await?
            .execute_batch_statements(statements)
            .await
    }

    async fn close(&self) -> Result<()> {
        let mut state = self.state.lock().await;
        state.closed = true;
        if let Some(driver) = state.client.take() {
            driver.close().await?;
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "driver-sqlite"))]
mod tests {
    use super::*;
    use database_domain::SessionActivity::{Browsing, Pinned, Released, Unavailable};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::time::{sleep, timeout};

    // Use short-lived in-memory clients so the test is offline and losing a
    // transaction would be immediately visible. The lab checks physical sockets.
    static LOGINS: AtomicUsize = AtomicUsize::new(0);

    async fn fixture(_: &ConnectionProfile) -> Result<Client> {
        LOGINS.fetch_add(1, Ordering::Relaxed);
        let p = ConnectionProfile::new("isolated", EngineKind::Sqlite);
        Ok(Arc::new(
            crate::sqlite_driver::SqliteSession::connect(&p).await?,
        ))
    }

    #[tokio::test]
    async fn idle_release_reopens_once_and_never_expires_a_transaction() -> Result<()> {
        let mut clients = Vec::new();
        for kind in [
            EngineKind::SqlServer,
            EngineKind::MongoDb,
            EngineKind::ClickHouse,
            EngineKind::LibSql,
        ] {
            let mut profile = ConnectionProfile::new("fixture", kind);
            profile
                .options
                .insert("browser_idle_secs".into(), "1".into());
            if profile.engine == EngineKind::LibSql {
                profile.uri = Some("libsql://example.invalid".into());
            }
            let session = open_with_idle(&profile, |p| Box::pin(fixture(p))).await?;
            session.introspect_catalog().await?;
            assert_eq!(session.activity().await, Browsing);
            clients.push(session);
        }

        timeout(Duration::from_secs(5), async {
            for db in &clients {
                while db.activity().await != Released {
                    sleep(Duration::from_millis(20)).await;
                }
            }
        })
        .await?;
        assert_eq!(LOGINS.load(Ordering::Relaxed), 4);
        for db in &clients {
            futures::future::try_join_all((0..16).map(|_| db.ping())).await?;
            assert_eq!(db.activity().await, Browsing);
            db.execute("BEGIN", 1).await?;
            assert_eq!(db.activity().await, Pinned);
        }
        sleep(Duration::from_millis(1200)).await;
        for db in clients {
            assert_eq!(db.activity().await, Pinned);
            db.execute("ROLLBACK", 1).await?;
            db.close().await?;
            assert_eq!(db.activity().await, Unavailable);
            assert!(db.ping().await.is_err());
        }
        assert_eq!(LOGINS.load(Ordering::Relaxed), 8);
        Ok(())
    }
}
