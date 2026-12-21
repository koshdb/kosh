//! Opt-in release check. The shipped app has no switch to run queries at startup.
use super::{KoshWorkspace, memory::resident_bytes};
use database_domain::EngineKind;
use extension_runtime::ExtensionHost;
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

fn fixture(isolated: bool) -> (tempfile::TempDir, Arc<ExtensionHost>) {
    let home = tempfile::tempdir().expect("temporary session directory");
    let root = home.path();
    let package = crate::driver_store::package(&EngineKind::Sqlite).expect("packaged SQLite");
    let dest = package.path(root);
    let source = PathBuf::from(std::env::var_os("KOSH_DRIVER_DIR").expect("KOSH_DRIVER_DIR"))
        .join(dest.file_name().unwrap());
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    fs::copy(source, dest).unwrap();

    let ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    let mut options = json!({"seed_sample": "true"});
    if isolated {
        options["sqlite_isolated"] = json!("true");
    }
    let profiles: Vec<_> = ids.iter().enumerate().map(|(i, id)| json!({
        "id": id, "engine": {"kind": "Sqlite"}, "name": format!("fixture-{i}"),
        "host": "127.0.0.1", "database": ":memory:", "username": "",
        "tls_mode": "Disable", "environment": "Local", "read_only": false,
        "max_rows_per_page": 150, "query_timeout_secs": 20, "options": options
    })).collect();
    let tabs: Vec<_> = (0..12)
        .map(|i| {
            let sql = format!("SELECT {} AS result;", i + 1);
            json!({
                "id": Uuid::new_v4(), "connection_id": ids[i % 3],
                "title": format!("Sales {i}.sql"), "engine": {"kind": "Sqlite"},
                "sql": sql, "saved_snapshot": sql
            })
        })
        .collect();
    for (file, data) in [
        ("preferences", json!({"auto_check_updates": false})),
        ("connections", json!(profiles)),
        ("console_tabs", json!({"tabs": tabs, "active_idx": 0})),
        (
            "workspace_layout",
            json!({"version":1,"window_bounds":{"width":1240,"height":760,"x":30,"y":35}}),
        ),
    ] {
        fs::write(root.join(format!("{file}.json")), data.to_string()).unwrap();
    }
    let host = ExtensionHost::with_dirs(root.to_owned(), root.join("extensions")).unwrap();
    (home, Arc::new(host))
}

/// Run on the main thread so the normal desktop renderer and event loop are used.
pub fn measure_session() {
    let manager = crate::runtime();
    let isolated = std::env::args().any(|arg| arg == "--isolated");
    let (home, extensions) = fixture(isolated);
    let monitor = manager.clone();
    let (stop, end) = std::sync::mpsc::channel::<()>();
    let sampler = std::thread::spawn(move || {
        let mut peak = 0;
        let mut offline = 0;
        let mut samples = 0;
        loop {
            let ids = monitor.driver_pids();
            let desktop = resident_bytes(std::process::id()).expect("desktop memory");
            let total = ids.iter().fold(desktop, |sum, pid| {
                sum + resident_bytes(*pid).expect("driver memory")
            });
            if ids.is_empty() {
                offline = offline.max(desktop);
            }
            peak = peak.max(total);
            samples += 1;
            if !matches!(
                end.recv_timeout(Duration::from_millis(5)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ) {
                return (offline, peak, samples);
            }
        }
    });

    crate::launch(manager, extensions, move |_, window, cx| {
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let mut drivers = Vec::new();
            for i in 0..4 {
                this.update_in(cx, |ws: &mut KoshWorkspace, window, cx| {
                    assert_eq!(ws.tabs.len(), 12);
                    assert_eq!(ws.profiles.len(), 3);
                    assert!(ws.connecting_ids.is_empty());
                    assert_eq!(ws.manager.driver_pids(), drivers);
                    assert_eq!(ws.history.len(), i);
                    ws.activate_console_tab(i, true, window, cx);
                    ws.run_active_query(window, cx);
                })
                .unwrap();
                let start = Instant::now();
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let ready = this
                        .update_in(cx, |ws, _, _| {
                            if ws.history.len() == i {
                                return false;
                            }
                            let entry = &ws.history[0];
                            assert!(entry.ok && entry.rows == 1, "fixture query failed");
                            assert_eq!(entry.connection_id, ws.tabs[i].connection_id);
                            assert_eq!(
                                entry.sql.trim_end_matches(';'),
                                format!("SELECT {} AS result", i + 1)
                            );
                            let pids = ws.manager.driver_pids();
                            let connections = (i + 1).min(3);
                            assert_eq!(ws.manager.active_connection_count(), connections);
                            assert_eq!(pids.len(), if isolated { connections } else { 1 });
                            assert!(drivers.iter().all(|id| pids.contains(id)));
                            drivers = pids;
                            true
                        })
                        .unwrap();
                    if ready {
                        break;
                    }
                    assert!(
                        start.elapsed() < Duration::from_secs(20),
                        "fixture query timed out"
                    );
                }
            }
            // These must be separate database handles, including in shared mode.
            let (manager, profiles) = this.update_in(cx, |ws, _, _| {
                (ws.manager.clone(), ws.profiles.iter().map(|p| p.id).collect::<Vec<_>>())
            }).unwrap();
            let connected = manager.clone();
            super::persistence_helpers::run_on_tokio(manager.runtime(), async move {
                for (index, id) in profiles.iter().enumerate() {
                    let session = connected.get_session(*id).unwrap();
                    session.execute(&format!("CREATE TEMP TABLE local_id AS SELECT {index} AS n"), 1).await?;
                }
                for (index, id) in profiles.iter().enumerate() {
                    let session = connected.get_session(*id).unwrap();
                    let value = session.execute("SELECT n FROM local_id", 1).await?;
                    assert_eq!(value.grid.get(0, 0).unwrap().display_full(), index.to_string());
                }
                Ok(())
            }).await.unwrap();
            // Verify the grid on an actual packaged SQLite session. The first
            // write violates a unique key. The corrected write runs once even
            // when the user presses Apply twice and immediately changes tabs.
            let sql = "SELECT id, email FROM main.customers ORDER BY id LIMIT 2";
            let profile = this.update_in(cx, |ws, window, cx| {
                let id = ws.tabs[3].connection_id.unwrap();
                ws.execute_sql_confirmed(ws.tabs[3].id, id, sql.into(), false, window, cx);
                id
            }).unwrap();
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                if this.update_in(cx, |ws, _, _| ws.history.len() == 5).unwrap() {
                    break;
                }
                assert!(Instant::now() < deadline, "Grid fixture did not load");
            }
            for success in [false, true] {
                this.update_in(cx, |ws, window, cx| {
                    assert_eq!(ws.history[0].rows, 2);
                    let grid = ws.tabs[3].grid.clone().unwrap();
                    grid.update(cx, |g, cx| {
                        let email = if success {
                            "changed@example.test".to_string()
                        } else {
                            g.result().grid.get(1, 1).unwrap().display_full()
                        };
                        g.set_cell_value_from_inspector(database_domain::CellCoord::new(0, 1), &email, false, cx);
                        assert_eq!(g.staged_change_count(), 1);
                    });
                    let changes = grid.read(cx).preview_staged_sql().unwrap();
                    let commit = super::state::GridCommit::new(&ws.tabs[3], changes);
                    assert!(!commit.matches(&ws.tabs[2]));
                    ws.execute_commit_statements(commit.clone(), window, cx);
                    assert!(grid.read(cx).applying_changes());
                    ws.execute_commit_statements(commit, window, cx);
                    grid.update(cx, |g, cx| g.discard_staged(cx));
                    assert_eq!(grid.read(cx).staged_change_count(), 1);
                    if success {
                        ws.activate_console_tab(2, true, window, cx);
                    }
                }).unwrap();
                let deadline = Instant::now() + Duration::from_secs(15);
                loop {
                    cx.background_executor().timer(Duration::from_millis(50)).await;
                    let complete = this.update_in(cx, |ws, _, cx| {
                        let grid = ws.tabs[3].grid.as_ref().unwrap().read(cx);
                        if grid.applying_changes() {
                            return false;
                        }
                        assert_eq!(grid.staged_change_count(), usize::from(!success));
                        assert_eq!(ws.history.len(), 5);
                        true
                    }).unwrap();
                    if complete {
                        break;
                    }
                    assert!(Instant::now() < deadline, "Grid write did not finish");
                }
            }
            let manager = this.update_in(cx, |ws, _, _| ws.manager.clone()).unwrap();
            let session = manager.get_session(profile).unwrap();
            let saved = super::persistence_helpers::run_on_tokio(manager.runtime(), async move {
                session.execute(sql, 2).await
            }).await.unwrap();
            assert_eq!(saved.grid.get(0, 1).unwrap().display_full(), "changed@example.test");
            println!("Grid failure, duplicate submission and tab switch verified.");
            cx.background_executor().timer(Duration::from_secs(2)).await;
            this.update_in(cx, |ws, window, cx| {
                // Exercise an edit without interrupting a live session or
                // allowing a failed save to trigger a connection attempt.
                let id = ws.profiles[0].id;
                let config = ws.extensions.config_dir().to_path_buf();
                let metadata = config.join("connections.json");
                let before = fs::read(&metadata).unwrap();
                let lock = fs::OpenOptions::new().create(true).truncate(false)
                    .write(true).open(config.join("connections.lock")).unwrap();
                lock.try_lock().unwrap();
                ws.open_edit_connection_modal(id, window, cx);
                let modal = ws.connection_modal.as_mut().unwrap();
                assert!(modal.has_process_control(cx) && !modal.has_idle_control());
                assert_eq!(modal.sqlite_isolated(), isolated);
                modal.set_sqlite_isolated(true);
                assert_eq!(modal.build_profile(cx).options["sqlite_isolated"], "true");
                modal.set_sqlite_isolated(false);
                assert!(!modal.build_profile(cx).options.contains_key("sqlite_isolated"));
                modal.uri_input.update(cx, |input, cx| {
                    input.set_value("rediss://test:example@localhost:6379/1", window, cx)
                });
                modal.apply_uri(window, cx);
                assert_eq!(modal.engine, EngineKind::Redis);
                assert!(modal.has_idle_control() && !modal.has_process_control(cx));
                modal.cycle_idle(1);
                assert_eq!(modal.build_profile(cx).options["browser_idle_secs"], "300");
                assert_eq!(modal.tls_mode, database_domain::TlsMode::Require);
                modal.cycle_tls(1);
                assert_eq!(modal.tls_mode, database_domain::TlsMode::VerifyFull);
                modal.preserved_options.insert("auth_token".into(), "fixture".into());
                modal.select_engine(EngineKind::PostgreSql, window, cx);
                let changed = modal.build_profile(cx);
                assert!(changed.uri.is_none() && changed.password.is_empty());
                assert!(changed.options.is_empty() && changed.file_path.is_none());
                assert!(modal.has_idle_control());
                assert_eq!(modal.idle_seconds(), 120);
                modal.cycle_idle(-1);
                assert_eq!(modal.build_profile(cx).options["browser_idle_secs"], "30");
                modal.cycle_idle(-1);
                assert_eq!(modal.idle_seconds(), 0);
                modal.set_idle_seconds(120);
                assert!(modal.build_profile(cx).options.is_empty());
                ws.save_connection_modal(window, cx);
                assert!(matches!(ws.connection_modal.as_ref().unwrap().status, Some((true, _))));
                assert_eq!(ws.profiles[0].engine, EngineKind::Sqlite);
                assert_eq!(before, fs::read(metadata).unwrap());
                ws.connection_modal = None;
                drop(lock);
                assert_eq!(ws.manager.driver_pids(), drivers);
                assert_eq!(ws.history.len(), 5);
                stop.send(()).unwrap();
                let (offline, peak, samples) = sampler.join().unwrap();
                assert!(offline > 0 && samples > 50);
                println!("KOSH_SESSION offline={offline} combined={peak} samples={samples}");
                cx.quit();
            })
            .unwrap();
        })
        .detach();
    });
    drop(home);
}
