//! Tabs share a revocable handle. Only a running operation or the manager
//! should keep a driver, its transaction and its server reservation alive.
use super::*;
use database_domain::SessionActivity;
use tokio::sync::{OwnedRwLockReadGuard, RwLock};

struct Lease {
    driver: Arc<dyn DatabaseSession>,
    // Drop the driver before telling a waiting login it can use the slot.
    _permit: Option<Permit>,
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
}

impl ManagedSession {
    pub(super) fn new(
        driver: Arc<dyn DatabaseSession>,
        permit: Option<Permit>,
        cancelled: CancellationToken,
    ) -> Self {
        let engine = driver.engine().clone();
        let owner = Arc::new(RwLock::new(Some(Lease {
            driver,
            _permit: permit,
        })));
        let handle = Arc::new(Handle {
            engine,
            cancelled,
            lease: Arc::downgrade(&owner),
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
        self.driver()?.set_active_database(database).await
    }

    async fn ping(&self) -> Result<()> {
        self.driver()?.ping().await
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        self.driver()?.introspect_catalog().await
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        self.driver()?.execute(query, max_rows).await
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
