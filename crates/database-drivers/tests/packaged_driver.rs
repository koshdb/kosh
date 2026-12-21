#![cfg(feature = "driver-sqlite")]
use database_domain::{ConnectionProfile, EngineKind, Value};
use database_drivers::{
    DatabaseSession, ObjectKind,
    external_driver_process::{ExternalProcessSession, PackagedDriverPool},
};
use driver_plugin_sdk::DriverManifest;

#[tokio::test]
async fn packaged_sqlite_preserves_filters_and_rolls_back_failed_batch() -> anyhow::Result<()> {
    let mut profile = ConnectionProfile::new("sample", EngineKind::Sqlite);
    profile.options.insert("seed_sample".into(), "true".into());
    let manifest = sqlite_package();
    let session = ExternalProcessSession::connect(&profile, &manifest).await?;
    assert_eq!(session.engine(), &EngineKind::Sqlite);
    let pid = session.driver_pid().expect("driver process ID");
    assert_ne!(pid, std::process::id());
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
    let large = session.execute("SELECT zeroblob(4194305)", 1).await?;
    assert_eq!(large.grid.row_count, 0);
    assert_eq!(large.warnings, vec![database_domain::PREVIEW_NOTICE]);
    assert!(!large.has_more);
    let first = session
        .fetch_table_page(Some("main"), "customers", 0, 5)
        .await?;
    assert!(first.has_more);
    assert_eq!(first.total_estimated_rows, None);
    let last = session
        .fetch_table_page(Some("main"), "customers", 5, 5)
        .await?;
    assert!(!last.has_more);
    assert_eq!(last.total_estimated_rows, Some(8));
    session.close().await?;
    Ok(())
}

fn sqlite_package() -> DriverManifest {
    DriverManifest {
        id: "sqlite".into(),
        name: "SQLite".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        executable: env!("CARGO_BIN_EXE_kosh-driver").into(),
        args: vec![],
        author: "Kosh".into(),
        description: String::new(),
        default_port: None,
        supports_sql: true,
    }
}

#[tokio::test]
async fn local_databases_share_a_worker_but_keep_distinct_state() -> anyhow::Result<()> {
    let pool = PackagedDriverPool::default();
    let package = sqlite_package();
    let mut sessions = vec![];
    for i in 0..5 {
        let engine = if i == 1 { EngineKind::LibSql } else { EngineKind::Sqlite };
        let profile = ConnectionProfile::new(format!("fixture-{i}"), engine.clone());
        let db = pool.connect(&profile, &package).await?;
        assert_eq!(db.engine(), &engine);
        db.execute(&format!("CREATE TEMP TABLE mine AS SELECT {i} AS n"), 1)
            .await?;
        sessions.push(db);
    }
    let pid = sessions[0].driver_pid().unwrap();
    assert!(sessions[1..4].iter().all(|s| s.driver_pid() == Some(pid)));
    assert_ne!(sessions[4].driver_pid(), Some(pid));
    sessions[0].execute("BEGIN", 1).await?;
    sessions[0].execute("UPDATE mine SET n=99", 1).await?;
    let replies = futures::future::join_all(
        sessions
            .iter()
            .map(|db| db.execute("SELECT n, hex(zeroblob(65536)) FROM mine", 1)),
    )
    .await;
    for (i, result) in replies.into_iter().enumerate() {
        let expected = if i == 0 { 99 } else { i as i64 };
        assert_eq!(result?.grid.get(0, 0), Some(&Value::I64(expected)));
    }
    sessions[0].execute("ROLLBACK", 1).await?;
    sessions[1].close().await?;
    assert!(sessions[1].ping().await.is_err());
    assert_eq!(
        sessions[0]
            .execute("SELECT n FROM mine", 1)
            .await?
            .grid
            .get(0, 0),
        Some(&Value::I64(0))
    );
    let mut profile = ConnectionProfile::new("new", EngineKind::Sqlite);
    let next = pool.connect(&profile, &package).await?;
    assert_eq!(next.driver_pid(), Some(pid));
    assert!(next.execute("SELECT * FROM mine", 1).await.is_err());
    next.ping().await?;
    next.close().await?;
    profile
        .options
        .insert("sqlite_isolated".into(), "true".into());
    let isolated = pool.connect(&profile, &package).await?;
    assert_ne!(isolated.driver_pid(), Some(pid));
    isolated.close().await?;
    Ok(())
}

#[tokio::test]
async fn cancelled_sqlite_query_and_failed_open_leave_peers_usable() -> anyhow::Result<()> {
    use std::time::Duration;
    let pool = PackagedDriverPool::default();
    let package = sqlite_package();
    let profile = ConnectionProfile::new("peer", EngineKind::Sqlite);
    let peer = pool.connect(&profile, &package).await?;
    let mut other = ConnectionProfile::new("cancel", EngineKind::Sqlite);
    other.file_path = Some("invalid\0path".into());
    assert!(pool.connect(&other, &package).await.is_err());
    other.file_path = None;
    let running = pool.connect(&other, &package).await?;
    assert_eq!(peer.driver_pid(), running.driver_pid());
    let slow = running.execute(
        "WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM t WHERE n<1000000000) SELECT sum(n) FROM t", 1);
    let probe = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        tokio::time::timeout(Duration::from_secs(3), peer.ping()).await??;
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        result = probe => result?,
        result = slow => panic!("Long query stopped too early: {result:?}"),
    }
    assert!(running.terminated());
    assert!(!peer.terminated());
    assert!(running.ping().await.is_err());
    peer.ping().await?;
    let next = pool.connect(&other, &package).await?;
    assert_eq!(next.driver_pid(), peer.driver_pid());
    next.ping().await?;
    next.close().await?;
    peer.close().await?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn worker_exit_fails_closed_until_explicit_reconnect() -> anyhow::Result<()> {
    let pool = PackagedDriverPool::default();
    let package = sqlite_package();
    let profile = ConnectionProfile::new("test", EngineKind::Sqlite);
    let first = pool.connect(&profile, &package).await?;
    let second = pool
        .connect(
            &ConnectionProfile::new("peer", EngineKind::Sqlite),
            &package,
        )
        .await?;
    let pid = first.driver_pid().unwrap();
    assert_eq!(second.driver_pid(), Some(pid));
    assert!(
        std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status()?
            .success()
    );
    assert!(first.ping().await.is_err());
    assert!(second.ping().await.is_err());
    assert!(first.terminated() && second.terminated());
    let replacement = pool.connect(&profile, &package).await?;
    assert!(!replacement.terminated());
    assert_ne!(replacement.driver_pid(), Some(pid));
    replacement.ping().await?;
    assert!(second.ping().await.is_err());
    replacement.close().await?;
    Ok(())
}

#[tokio::test]
async fn shared_worker_blocks_global_changes_and_read_only_writes() -> anyhow::Result<()> {
    let pool = PackagedDriverPool::default();
    let package = sqlite_package();
    let mut profile = ConnectionProfile::new("local", EngineKind::Sqlite);
    let writer = pool.connect(&profile, &package).await?;
    profile.read_only = true;
    let reader = pool.connect(&profile, &package).await?;
    assert_eq!(writer.driver_pid(), reader.driver_pid());
    for db in [&writer, &reader] {
        assert!(
            db.execute("PRAGMA soft_heap_limit = 1048576", 1)
                .await
                .is_err()
        );
        assert!(db.execute("ATTACH ':memory:' AS other", 1).await.is_err());
        db.introspect_catalog().await?;
    }
    reader.execute("/* comment */ SELECT 1", 1).await?;
    reader.execute("PRAGMA table_info('example')", 10).await?;
    assert!(reader.execute("PRAGMA query_only = OFF", 1).await.is_err());
    assert!(reader.execute("CREATE TEMP TABLE x(n)", 1).await.is_err());
    writer.execute("CREATE TEMP TABLE x(n)", 1).await?;
    reader.close().await?;
    writer.close().await?;
    Ok(())
}

#[tokio::test]
async fn interrupted_dedicated_pipe_cannot_accept_another_statement() -> anyhow::Result<()> {
    let profile = ConnectionProfile::new("dedicated", EngineKind::Sqlite);
    let session = ExternalProcessSession::connect(&profile, &sqlite_package()).await?;
    assert!(!session.terminated());
    let slow = session.execute(
        "WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM t WHERE n<1000000000) SELECT sum(n) FROM t", 1);
    assert!(tokio::time::timeout(std::time::Duration::from_millis(50), slow).await.is_err());
    assert!(session.terminated());
    let error = session.execute("SELECT 1", 1).await.unwrap_err();
    assert!(error.to_string().contains("interrupted"));
    Ok(())
}

#[tokio::test]
async fn rejected_login_frame_preserves_the_other_sqlite_transaction() -> anyhow::Result<()> {
    let pool = PackagedDriverPool::default();
    let manifest = sqlite_package();
    let mut profile = ConnectionProfile::new("first", EngineKind::Sqlite);
    let session = pool.connect(&profile, &manifest).await?;
    session.execute("BEGIN", 1).await?;
    profile.name = "x".repeat(driver_plugin_sdk::MAX_FRAME as usize);
    assert!(pool.connect(&profile, &manifest).await.is_err());
    session.execute("ROLLBACK", 1).await?;
    session.close().await
}
