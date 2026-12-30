pub mod session_manager;
pub mod external_driver_process;
pub mod sample_playground_datasets;
pub mod spatial_and_type_codecs;
pub mod worker;

#[cfg(feature = "driver-clickhouse")]
pub mod clickhouse_driver;
#[cfg(feature = "driver-duckdb")]
pub mod duckdb_driver;
#[cfg(feature = "driver-libsql")]
pub mod libsql_driver;
#[cfg(feature = "driver-mongodb")]
pub mod mongodb_driver;
#[cfg(feature = "driver-mysql")]
pub mod mysql_mariadb_driver;
#[cfg(feature = "driver-postgres")]
pub mod postgresql_driver;
#[cfg(feature = "driver-redis")]
pub mod redis_valkey_driver;
#[cfg(feature = "driver-sqlite")]
pub mod sqlite_driver;
#[cfg(feature = "driver-mssql")]
pub mod sql_server_driver;
#[cfg(feature = "driver-s3")]
pub mod s3_driver;
#[cfg(any(feature = "driver-rabbitmq", feature = "driver-jenkins", feature = "driver-kubernetes"))]
mod service_driver;

pub use session_manager::{
    ConnectionManager, DatabaseSession, ObjectKind, ensure_tls_crypto_provider,
    extract_first_statement, extract_statement_at_cursor, split_sql_statements,
};

#[cfg(all(test, any(feature = "driver-sqlite", feature = "driver-duckdb")))]
mod tests {
    use super::*;
    use database_domain::{ConnectionProfile, EngineKind};

    #[cfg(feature = "driver-sqlite")]
    #[tokio::test]
    async fn cancelled_catalog_cannot_replace_a_new_session() {
        let manager = std::sync::Arc::new(ConnectionManager::new().unwrap());
        let profile = ConnectionProfile::new("local", EngineKind::Sqlite);
        let pending = manager.load_catalog(profile.clone(), None);
        manager.disconnect(profile.id).await.unwrap();
        let current = manager.connect(&profile).await.unwrap();
        assert!(pending.await.is_err());
        manager.load_catalog(profile.clone(), None).await.unwrap();
        let again = manager.get_session(profile.id).unwrap();
        assert!(std::sync::Arc::ptr_eq(&current, &again));
        manager.close_all().await;
        assert_eq!(manager.active_connection_count(), 0);
    }

    #[cfg(feature = "driver-sqlite")]
    #[tokio::test]
    async fn sqlite_sample_playground_connects_introspects_and_queries() {
        let mut profile = ConnectionProfile::new("Playground SQLite", EngineKind::Sqlite);
        profile
            .options
            .insert("seed_sample".to_string(), "true".to_string());

        let manager = ConnectionManager::new().expect("manager");
        let session = manager.connect(&profile).await.expect("connect sqlite");
        session.ping().await.expect("ping");

        let catalog = session.introspect_catalog().await.expect("introspect");
        assert!(!catalog.all_tables().is_empty());
        assert!(catalog.find_table(Some("main"), "customers").is_some());
        assert!(catalog.find_table(Some("main"), "orders").is_some());

        let page = session
            .fetch_table_page(Some("main"), "customers", 0, 50)
            .await
            .expect("fetch customers");
        assert_eq!(page.grid.row_count, 8);
        assert!(page.columns.iter().any(|c| c.is_primary_key && c.name == "id"));

        let explain = session
            .explain("SELECT * FROM orders WHERE customer_id = 1")
            .await
            .expect("explain");
        assert!(!explain.is_empty());
    }

    #[cfg(feature = "driver-duckdb")]
    #[tokio::test]
    async fn duckdb_sample_connects_and_queries() {
        let mut profile = ConnectionProfile::new("Analytics DuckDB", EngineKind::DuckDb);
        profile
            .options
            .insert("seed_sample".to_string(), "true".to_string());

        let manager = ConnectionManager::new().expect("manager");
        let session = manager.connect(&profile).await.expect("connect duckdb");
        let cat = session.introspect_catalog().await.expect("duckdb catalog");
        assert!(cat.find_table(Some("main"), "telemetry_events").is_some());

        let res = session
            .execute("SELECT service, COUNT(*) AS n FROM telemetry_events GROUP BY service ORDER BY service", 50)
            .await
            .expect("duckdb query");
        assert_eq!(res.grid.row_count, 4);
    }

    #[cfg(feature = "driver-sqlite")]
    #[tokio::test]
    async fn explain_strips_leading_comments_and_trailing_semicolons() {
        let extracted = extract_first_statement(
            "-- comment line\n/* block */ SELECT * FROM customers WHERE id = 1;\nSELECT * FROM orders;",
        );
        assert_eq!(extracted, "SELECT * FROM customers WHERE id = 1");

        let mut profile = ConnectionProfile::new("Explain SQLite", EngineKind::Sqlite);
        profile
            .options
            .insert("seed_sample".to_string(), "true".to_string());
        let manager = ConnectionManager::new().expect("manager");
        let session = manager.connect(&profile).await.expect("connect");
        let plan = session
            .explain("-- header\nSELECT * FROM customers WHERE id = 1; SELECT 1;")
            .await
            .expect("commented explain succeeds");
        assert!(plan.contains("customers"));
    }
}
