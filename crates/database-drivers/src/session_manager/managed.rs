//! Tabs share a revocable handle. Only a running operation or the manager
//! should keep a driver, its transaction and its server reservation alive.
use super::*;
use database_domain::SessionActivity;
use tokio::sync::{OwnedRwLockReadGuard, RwLock};

struct Lease {
    driver: Arc<dyn DatabaseSession>,
    // Drop the driver before telling a waiting login it can use the slot.
    _permit: Option<Permit>,
    // Release after the driver finishes closing, even on worker termination.
    _package_locks: Vec<std::fs::File>,
}

type DriverSlot = RwLock<Option<Lease>>;

pub(super) struct ManagedSession {
    pub(super) handle: Arc<dyn DatabaseSession>,
    _owner: Arc<DriverSlot>,
}

struct Handle {
    engine: EngineKind,
    cancelled: CancellationToken,
    lease: Weak<DriverSlot>,
    // Serialize context changes and dispatch without holding the lease while
    // queued. A disconnect must still be able to revoke a waiting operation.
    context: tokio::sync::Mutex<SessionContext>,
}

#[derive(Default)]
struct SessionContext {
    user_transaction: bool,
}

impl SessionContext {
    // Observe only successful explicit transaction commands. The client also
    // uses this path for packaged drivers and needs no extra server query.
    fn observe_postgres(&mut self, query: &str) {
        for statement in split_sql_statements(query) {
            let mut words = statement.split_whitespace().map(str::to_ascii_uppercase);
            let Some(command) = words.next() else {
                continue;
            };
            match command.as_str() {
                "BEGIN" => self.user_transaction = true,
                "START" if words.next().as_deref() == Some("TRANSACTION") => {
                    self.user_transaction = true
                }
                "PREPARE" if words.next().as_deref() == Some("TRANSACTION") => {
                    self.user_transaction = false
                }
                "END" | "COMMIT" | "ABORT" | "ROLLBACK" => {
                    let mut next = words.next();
                    if matches!(next.as_deref(), Some("WORK" | "TRANSACTION")) {
                        next = words.next();
                    }
                    if !matches!(next.as_deref(), Some("TO" | "PREPARED")) {
                        self.user_transaction = next.as_deref() == Some("AND")
                            && words.next().as_deref() == Some("CHAIN");
                    }
                }
                _ => {}
            }
        }
    }
}

fn verify_database(expected: Option<&str>, actual: Option<&str>) -> Result<()> {
    if let Some(target) = expected.filter(|db| !db.is_empty())
        && actual != Some(target)
    {
        bail!(
            "This tab targets {target}, but the session database changed. Select {target} and run again. No SQL was sent."
        );
    }
    Ok(())
}

impl ManagedSession {
    pub(super) fn new(
        driver: Arc<dyn DatabaseSession>,
        permit: Option<Permit>,
        cancelled: CancellationToken,
        package_locks: Vec<std::fs::File>,
    ) -> Self {
        let engine = driver.engine().clone();
        let owner = Arc::new(RwLock::new(Some(Lease {
            driver,
            _permit: permit,
            _package_locks: package_locks,
        })));
        let handle = Arc::new(Handle {
            engine,
            cancelled,
            lease: Arc::downgrade(&owner),
            context: Default::default(),
        });
        Self {
            handle,
            _owner: owner,
        }
    }
}

impl Handle {
    // Only close takes a write lock. Never queue new work behind it.
    fn driver(&self) -> Result<OwnedRwLockReadGuard<Option<Lease>, Arc<dyn DatabaseSession>>> {
        let closed = || anyhow::anyhow!("Session closed. Reconnect to continue.");
        let guard = self
            .lease
            .upgrade()
            .ok_or_else(closed)?
            .try_read_owned()
            .map_err(|_| closed())?;
        if self.cancelled.is_cancelled() {
            return Err(closed());
        }
        OwnedRwLockReadGuard::try_map(guard, |lease| lease.as_ref().map(|l| &l.driver))
            .map_err(|_| closed())
    }
}

#[async_trait]
impl DatabaseSession for Handle {
    fn engine(&self) -> &EngineKind {
        &self.engine
    }

    fn terminated(&self) -> bool {
        self.driver().is_ok_and(|driver| driver.terminated())
    }

    fn driver_pid(&self) -> Option<u32> {
        self.driver().ok()?.driver_pid()
    }

    fn active_database(&self) -> Option<String> {
        self.driver().ok()?.active_database()
    }

    fn interrupt(&self) {
        if let Some(slot) = self.lease.upgrade()
            && let Ok(guard) = slot.try_read()
            && let Some(lease) = guard.as_ref()
        {
            lease.driver.interrupt();
        }
    }

    async fn activity(&self) -> SessionActivity {
        match self.driver() {
            Ok(driver) => driver.activity().await,
            Err(_) => SessionActivity::Unavailable,
        }
    }

    async fn set_active_database(&self, database: &str) -> Result<()> {
        let _context = self.context.lock().await;
        self.driver()?.set_active_database(database).await
    }

    async fn ping(&self) -> Result<()> {
        self.driver()?.ping().await
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        self.driver()?.introspect_catalog().await
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        if !matches!(self.engine, EngineKind::SqlServer | EngineKind::PostgreSql) {
            return self.driver()?.execute(query, max_rows).await;
        }
        let mut context = self.context.lock().await;
        let result = self.driver()?.execute(query, max_rows).await?;
        if self.engine == EngineKind::PostgreSql {
            context.observe_postgres(query);
        }
        Ok(result)
    }

    async fn execute_in_database(
        &self,
        expected: Option<&str>,
        query: &str,
        max_rows: usize,
    ) -> Result<(QueryResult, Option<String>)> {
        anyhow::ensure!(
            self.engine == EngineKind::SqlServer,
            "Expected a SQL Server session"
        );
        let _context = self.context.lock().await;
        let driver = self.driver()?;
        verify_database(expected, driver.active_database().as_deref())?;
        let result = driver.execute(query, max_rows).await?;
        Ok((result, driver.active_database()))
    }

    async fn apply_grid_changes(
        &self,
        expected: Option<&str>,
        statements: &[String],
    ) -> Result<AppliedChanges> {
        let context = self.context.lock().await;
        let driver = self.driver()?;
        if self.engine == EngineKind::SqlServer {
            verify_database(expected, driver.active_database().as_deref())?;
        }
        let count = driver.execute_batch_statements(statements).await?;
        Ok(AppliedChanges {
            statements: count,
            in_user_transaction: context.user_transaction,
        })
    }

    async fn fetch_table_page(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        self.driver()?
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
        self.driver()?
            .fetch_table_page_where(schema, table, filter, offset, limit)
            .await
    }

    async fn explain(&self, query: &str) -> Result<String> {
        self.driver()?.explain(query).await
    }

    async fn get_object_ddl(
        &self,
        kind: ObjectKind,
        schema: Option<&str>,
        name: &str,
    ) -> Result<String> {
        self.driver()?.get_object_ddl(kind, schema, name).await
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        let _context = self.context.lock().await;
        self.driver()?.execute_batch_statements(statements).await
    }

    async fn close(&self) -> Result<()> {
        self.cancelled.cancel();
        self.interrupt();
        // Let accepted operations return their real result. In particular do
        // not report an in-flight write as cancelled when it may have committed.
        let Some(slot) = self.lease.upgrade() else {
            return Ok(());
        };
        let mut guard = slot.write().await;
        if let Some(lease) = guard.take() {
            lease.driver.close().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaced_sql_server_must_match_the_tabs_database() {
        assert!(verify_database(Some("sales"), Some("master")).is_err());
        assert!(verify_database(Some("sales"), None).is_err());
        assert!(verify_database(Some("sales"), Some("sales")).is_ok());
        assert!(verify_database(None, Some("master")).is_ok());
    }

    #[test]
    fn grid_status_follows_explicit_transactions_and_savepoints() {
        let mut context = SessionContext::default();
        context.observe_postgres("/* first */ START TRANSACTION; SAVEPOINT s; ROLLBACK WORK TO s");
        assert!(context.user_transaction);
        context.observe_postgres("COMMIT AND CHAIN");
        assert!(context.user_transaction);
        context.observe_postgres("ROLLBACK AND NO CHAIN");
        assert!(!context.user_transaction);
        context.observe_postgres("BEGIN; SELECT 'COMMIT';");
        assert!(context.user_transaction);
        context.observe_postgres("END");
        assert!(!context.user_transaction);
    }
}
