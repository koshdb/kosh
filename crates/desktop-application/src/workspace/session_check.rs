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

fn fixture() -> (tempfile::TempDir, Arc<ExtensionHost>) {
    let home = tempfile::tempdir().expect("temporary session directory");
    let root = home.path();
    let package = crate::driver_store::package(&EngineKind::Sqlite).expect("packaged SQLite");
    let dest = package.path(root);
    let source = PathBuf::from(std::env::var_os("KOSH_DRIVER_DIR").expect("KOSH_DRIVER_DIR"))
        .join(dest.file_name().unwrap());
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    fs::copy(source, dest).unwrap();

    let ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    let profiles: Vec<_> = ids.iter().enumerate().map(|(i, id)| json!({
        "id": id, "engine": {"kind": "Sqlite"}, "name": format!("fixture-{i}"),
        "host": "127.0.0.1", "database": ":memory:", "username": "",
        "tls_mode": "Disable", "environment": "Local", "read_only": false,
        "max_rows_per_page": 150, "query_timeout_secs": 20, "options": {"seed_sample": "true"}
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
    let (home, extensions) = fixture();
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
                            assert_eq!(pids.len(), (i + 1).min(3));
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
                modal.uri_input.update(cx, |input, cx| {
                    input.set_value("rediss://test:example@localhost:6379/1", window, cx)
                });
                modal.apply_uri(window, cx);
                assert_eq!(modal.engine, EngineKind::Redis);
                assert!(!modal.has_idle_control());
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
                assert_eq!(ws.history.len(), 4);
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
