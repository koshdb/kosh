use anyhow::Result;
use database_drivers::{session_manager::open_native_session, worker};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    #[cfg(feature = "driver-sqlite")]
    let local: Option<worker::Connector> = Some(|profile| {
        Box::pin(async move {
            let session =
                database_drivers::sqlite_driver::SqliteSession::connect_local(profile).await?;
            Ok(std::sync::Arc::new(session)
                as std::sync::Arc<dyn database_drivers::DatabaseSession>)
        })
    });
    #[cfg(not(feature = "driver-sqlite"))]
    let local = None;
    worker::serve(|profile| Box::pin(open_native_session(profile)), local).await
}
