#![cfg(feature = "driver-sqlite")]
use database_domain::{ConnectionProfile, EngineKind, Value};
use database_drivers::{
    DatabaseSession, ObjectKind, external_driver_process::ExternalProcessSession,
};
use driver_plugin_sdk::DriverManifest;

#[tokio::test]
async fn packaged_sqlite_preserves_filters_and_rolls_back_failed_batch() -> anyhow::Result<()> {
    let mut profile = ConnectionProfile::new("sample", EngineKind::Sqlite);
    profile.options.insert("seed_sample".into(), "true".into());
    let manifest = DriverManifest {
        id: "sqlite".into(),
        name: "SQLite".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        executable: env!("CARGO_BIN_EXE_kosh-driver").into(),
        args: vec![],
        author: "Kosh".into(),
        description: String::new(),
        default_port: None,
        supports_sql: true,
    };
    let session = ExternalProcessSession::connect(&profile, &manifest).await?;
    assert_eq!(session.engine(), &EngineKind::Sqlite);
    session.ping().await?;
    let cat = session.introspect_catalog().await?;
    assert!(cat.find_table(Some("main"), "orders").is_some());
    let page = session
        .fetch_table_page_where(Some("main"), "customers", Some("id = 3"), 0, 10)
        .await?;
    assert_eq!(page.grid.row_count, 1);
    assert_eq!(page.grid.get(0, 0), Some(&Value::I64(3)));
    assert!(
        session
            .get_object_ddl(ObjectKind::Table, Some("main"), "customers")
            .await?
            .contains("CREATE TABLE")
    );
    assert!(
        session
            .execute_batch_statements(&[
                "UPDATE customers SET full_name = 'changed' WHERE id = 3;".into(),
                "UPDATE missing SET value = 1;".into()
            ])
            .await
            .is_err()
    );
    let count = session
        .execute(
            "SELECT COUNT(*) FROM customers WHERE full_name='changed'",
            1,
        )
        .await?;
    assert_eq!(count.grid.get(0, 0), Some(&Value::I64(0)));
    session.close().await?;
    Ok(())
}
