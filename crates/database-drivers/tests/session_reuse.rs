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
        profile
            .options
            .insert("server_connection_limit".into(), "2".into());
        let sessions =
            futures::future::try_join_all((0..32).map(|_| manager.connect(&profile))).await?;
        let session = &sessions[0];
        assert!(sessions.iter().all(|s| Arc::ptr_eq(s, session)));
        let before = session.execute(id_query, 1).await?;
        if profile.engine == EngineKind::PostgreSql {
            session.execute("CREATE TEMP TABLE draft(n int)", 1).await?;
            let edit = ["INSERT INTO draft VALUES (1)".to_string()];
            assert!(
                !session
                    .apply_grid_changes(None, &edit)
                    .await?
                    .in_user_transaction
            );
            session.execute("BEGIN", 1).await?;
            assert!(
                sessions[1]
                    .apply_grid_changes(None, &edit)
                    .await?
                    .in_user_transaction
            );
            session.execute("ROLLBACK", 1).await?;
            let result = session.execute("SELECT * FROM draft", 5).await?;
            assert_eq!(result.grid.row_count, 1);
        }
        for _ in 0..3 {
            manager.load_catalog(profile.clone(), None).await?;
        }
        let pages = futures::future::try_join_all(
            (0..24).map(|i| session.fetch_table_page(None, "sample", i % 2, 1)),
        )
        .await?;
        assert!(pages.iter().all(|p| p.grid.row_count == 1));
        let wide = session
            .execute(
                "SELECT REPEAT('x', 1048576) FROM sample a CROSS JOIN sample b",
                10,
            )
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
        // Count physical backends from the first connection. The fixture is
        // private, so the observer must see only the original backend.
        let count_sql = match profile.engine {
            EngineKind::MySql => {
                "SELECT COUNT(*) FROM information_schema.processlist WHERE db = DATABASE()"
            }
            _ => {
                "SELECT COUNT(*) FROM pg_stat_activity WHERE datname = current_database() AND backend_type = 'client backend'"
            }
        };
        let mut third = profile.clone();
        third.id = uuid::Uuid::new_v4();
        assert!(manager.connect(&third).await.is_err());
        let err = manager.load_catalog(third.clone(), None).await.unwrap_err();
        assert!(
            err.to_string()
                .contains("Server connection limit reached (1)")
        );
        let count = session.execute(count_sql, 1).await?;
        assert_eq!(count.grid.get(0, 0).unwrap().display_full(), "1");
        assert_eq!(manager.server_usage(&third), Some((1, 1)));
        manager.disconnect(profile.id).await?;
        manager.connect(&third).await?.ping().await?;
        manager.disconnect(third.id).await?;
        assert!(session.ping().await.is_err());
        assert_eq!(manager.server_usage(&profile), Some((0, 1)));

        profile
            .options
            .insert("server_connection_limit".into(), "1".into());
        manager.connect(&profile).await?;
        let queued = manager.load_catalog(profile.clone(), None);
        let disconnect = manager.disconnect(profile.id);
        let (reopened, ()) = tokio::try_join!(biased; manager.connect(&profile), disconnect)?;
        assert!(queued.await.is_err());
        assert_eq!(manager.server_usage(&profile), Some((1, 1)));
        reopened.ping().await?;
        manager.close_all().await;
        assert_eq!(manager.server_usage(&profile), Some((0, 1)));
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

#[cfg(feature = "driver-mysql")]
#[tokio::test]
async fn pending_mysql_logins_count_before_handshake_and_release_on_cancel() -> anyhow::Result<()> {
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio::time::timeout;

    // Keep the handshake pending without a database, credentials or any remote I/O.
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let manager = Arc::new(ConnectionManager::new()?);
    let mut profile = ConnectionProfile::new("first", EngineKind::MySql);
    profile.port = Some(listener.local_addr()?.port());
    profile
        .options
        .insert("server_connection_limit".into(), "1".into());
    let mut other = ConnectionProfile::new("other", EngineKind::MariaDb);
    other.port = profile.port;
    let deadline = Duration::from_secs(3);

    let pending = tokio::spawn(manager.load_catalog(profile.clone(), None));
    let (_socket, _) = timeout(deadline, listener.accept()).await??;
    assert_eq!(manager.active_connection_count(), 0);
    assert_eq!(manager.server_usage(&other), Some((1, 1)));
    let err = timeout(deadline, manager.connect(&other))
        .await?
        .err()
        .unwrap();
    assert!(
        err.to_string()
            .contains("Server connection limit reached (1)")
    );
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );

    timeout(deadline, manager.disconnect(profile.id)).await??;
    assert!(pending.await?.is_err());
    assert_eq!(manager.server_usage(&other), Some((0, 1)));

    let aborted = tokio::spawn(manager.load_catalog(other.clone(), None));
    let (_socket, _) = timeout(deadline, listener.accept()).await??;
    aborted.abort();
    assert!(aborted.await.unwrap_err().is_cancelled());
    assert_eq!(manager.server_usage(&other), Some((0, 1)));

    let rejected = tokio::spawn(manager.load_catalog(other.clone(), None));
    let (socket, _) = timeout(deadline, listener.accept()).await??;
    drop(socket);
    assert!(timeout(deadline, rejected).await??.is_err());
    assert_eq!(manager.server_usage(&other), Some((0, 1)));
    Ok(())
}

#[cfg(feature = "driver-sqlite")]
#[tokio::test]
async fn stale_tabs_cannot_keep_a_transaction_or_reopen_after_disconnect() -> anyhow::Result<()> {
    let manager = ConnectionManager::new()?;
    let mut profile = ConnectionProfile::new("tabs", EngineKind::Sqlite);
    let file = std::env::temp_dir().join(format!("{}.sqlite", profile.id));
    profile.file_path = Some(file.to_string_lossy().into_owned());
    let first = manager.connect(&profile).await?;
    let tab = manager.connect(&profile).await?;
    assert!(Arc::ptr_eq(&first, &tab));
    first.execute("CREATE TABLE test (id INT)", 1).await?;
    first.execute("BEGIN IMMEDIATE", 1).await?;
    tab.execute("INSERT INTO test VALUES (1)", 1).await?;
    let close = manager.disconnect(profile.id);
    // A queued action may still hold a handle while the close task is waiting to run.
    let stale = tab.execute("INSERT INTO test VALUES (2)", 1).await;
    close.await?;
    let observer = rusqlite::Connection::open(&file)?;
    observer.busy_timeout(std::time::Duration::ZERO)?;
    let unlocked = observer.execute_batch("BEGIN IMMEDIATE; ROLLBACK");
    let count: i64 = observer.query_row("SELECT COUNT(*) FROM test", [], |r| r.get(0))?;
    drop(observer);
    let fresh = manager.connect(&profile).await?;
    fresh.ping().await?;
    manager.close_all().await;
    let closed = fresh.ping().await.is_err() && first.ping().await.is_err();
    drop((first, tab, fresh));
    std::fs::remove_file(file)?;
    unlocked?;
    assert_eq!(count, 0);
    assert!(stale.is_err() && closed);
    Ok(())
}

#[cfg(feature = "driver-sqlite")]
#[tokio::test]
async fn session_owns_package_locks_through_close_and_worker_exit() -> anyhow::Result<()> {
    use std::fs::File;
    let manager = Arc::new(ConnectionManager::new()?);
    let profile = ConnectionProfile::new("locks", EngineKind::Sqlite);
    let path = std::env::temp_dir().join(format!("kosh-{}.lock", profile.id));
    let writer = File::create_new(&path)?;
    let request = |cached| -> anyhow::Result<_> {
        let lock = File::open(&path)?;
        lock.try_lock_shared()?;
        Ok(manager.load_catalog_with_locks(profile.clone(), cached, vec![lock]))
    };
    let pending = request(None)?;
    assert!(writer.try_lock().is_err());
    drop(pending);
    writer.try_lock()?;
    writer.unlock()?;
    let catalog = request(None)?.await?;
    let stale = manager.get_session(profile.id).unwrap();
    let close = manager.disconnect(profile.id);
    assert!(writer.try_lock().is_err());
    close.await?;
    writer.try_lock()?;
    writer.unlock()?;
    assert!(stale.ping().await.is_err());
    request(Some(catalog))?.await?;
    let stopped = manager.get_session(profile.id).unwrap();
    assert!(writer.try_lock().is_err());
    stopped.close().await?;
    assert!(!manager.is_connected(profile.id));
    writer.try_lock()?;
    drop(writer);
    std::fs::remove_file(path)?;
    Ok(())
}

#[cfg(feature = "driver-sqlite")]
#[tokio::test]
async fn abandoned_close_and_manager_drop_revoke_handles() -> anyhow::Result<()> {
    let manager = ConnectionManager::new()?;
    let profile = ConnectionProfile::new("window", EngineKind::Sqlite);
    let handle = manager.connect(&profile).await?;
    drop(manager.disconnect(profile.id));
    assert!(handle.ping().await.is_err());
    let fresh = manager.connect(&profile).await?;
    fresh.close().await?;
    assert!(!manager.is_connected(profile.id));
    let last = manager.connect(&profile).await?;
    last.ping().await?;
    drop(manager);
    assert!(last.ping().await.is_err());
    Ok(())
}

#[cfg(feature = "driver-mysql")]
#[tokio::test]
async fn mysql_capacity_refusals_pause_only_the_affected_logins() -> anyhow::Result<()> {
    use std::time::Duration;
    use tokio::{io::AsyncWriteExt, net::TcpListener, time::timeout};

    // Protocol error before authentication. No credentials or live server required.
    async fn refuse(listener: &TcpListener, code: u16) -> anyhow::Result<()> {
        let (mut socket, _) = listener.accept().await?;
        let text = b"#08004Too many connections";
        let [low, high] = code.to_le_bytes();
        socket
            .write_all(&[(text.len() + 3) as u8, 0, 0, 0, 0xff, low, high])
            .await?;
        socket.write_all(text).await?;
        Ok(())
    }

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut p = ConnectionProfile::new("test", EngineKind::MySql);
    p.host = "127.0.0.1".into();
    p.port = Some(listener.local_addr()?.port());
    p.username = "first".into();
    let manager = ConnectionManager::new()?;
    let deadline = Duration::from_secs(4);
    for (user, code) in [("first", 1203u16), ("second", 1040)] {
        p.username = user.into();
        let (login, reply) = timeout(deadline, async {
            tokio::join!(manager.connect(&p), refuse(&listener, code))
        })
        .await?;
        reply?;
        assert!(login.err().unwrap().to_string().contains(&code.to_string()));
        if code == 1040 {
            p.username = "third".into();
        }
        p.id = uuid::Uuid::new_v4();
        for _ in 0..10 {
            let err = timeout(deadline, manager.connect(&p)).await?.err().unwrap();
            assert!(err.to_string().contains("New logins paused"));
        }
        assert_eq!(manager.server_usage(&p), Some((0, 1)));
        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}
