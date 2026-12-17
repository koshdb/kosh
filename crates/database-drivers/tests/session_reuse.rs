use database_domain::{ConnectionProfile, EngineKind, TlsMode};
use database_drivers::ConnectionManager;
use std::sync::Arc;

// Fixtures: disposable databases on loopback with sample(id INT) containing two rows.
#[tokio::test]
#[ignore = "requires local PostgreSQL and MySQL fixtures"]
async fn concurrent_connections_refresh_and_paging_share_one_backend() -> anyhow::Result<()> {
    for (engine, port, username, database, id_query) in [
        (
            EngineKind::MySql,
            33789,
            "root",
            "kosh",
            "SELECT CONNECTION_ID()",
        ),
        (
            EngineKind::PostgreSql,
            54789,
            "kosh",
            "postgres",
            "SELECT pg_backend_pid()",
        ),
    ] {
        let manager = Arc::new(ConnectionManager::new()?);
        let mut profile = ConnectionProfile::new("local", engine);
        profile.host = "127.0.0.1".into();
        profile.port = Some(port);
        profile.username = username.into();
        profile.database = database.into();
        profile.tls_mode = TlsMode::Disable;
        let sessions =
            futures::future::try_join_all((0..32).map(|_| manager.connect(&profile))).await?;
        let session = &sessions[0];
        assert!(sessions.iter().all(|s| Arc::ptr_eq(s, session)));
        let before = session.execute(id_query, 1).await?;
        for _ in 0..3 {
            manager.load_catalog(profile.clone(), None).await?;
        }
        let pages = futures::future::try_join_all(
            (0..24).map(|i| session.fetch_table_page(None, "sample", i % 2, 1)),
        )
        .await?;
        assert!(pages.iter().all(|p| p.grid.row_count == 1));
        let wide = session
            .execute("SELECT REPEAT('x', 1048576) FROM sample a CROSS JOIN sample b", 10)
            .await?;
        assert_eq!(wide.grid.row_count, 3);
        assert!(!wide.has_more);
        assert_eq!(wide.warnings, vec![database_domain::PREVIEW_NOTICE]);
        drop(wide);
        let after = manager
            .get_session(profile.id)
            .unwrap()
            .execute(id_query, 1)
            .await?;
        assert_eq!(before.grid.cells, after.grid.cells);
        println!(
            "{:?}: backend {:?} unchanged",
            profile.engine, after.grid.cells
        );
        manager.disconnect(profile.id).await?;
        assert!(session.ping().await.is_err());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Redis with preview:large and preview:items"]
async fn redis_previews_bound_large_values() -> anyhow::Result<()> {
    let manager = ConnectionManager::new()?;
    let mut profile = ConnectionProfile::new("local", EngineKind::Redis);
    profile.host = "127.0.0.1".into();
    profile.port = Some(63789);
    profile.tls_mode = TlsMode::Disable;
    let session = manager.connect(&profile).await?;
    let preview = session.fetch_table_page(None, "preview:*", 0, 50).await?;
    assert_eq!(preview.grid.row_count, 2);
    let values: Vec<_> = (0..2)
        .map(|i| preview.grid.get(i, 3).unwrap().display_full())
        .collect();
    assert!(values.iter().any(|v| v == "<set: 3 items>"));
    assert!(values.iter().any(|v| v.len() == 4099 && v.ends_with('…')));
    manager.disconnect(profile.id).await?;
    assert!(session.ping().await.is_err());
    Ok(())
}
