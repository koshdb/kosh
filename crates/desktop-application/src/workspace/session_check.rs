//! Opt-in release check. The shipped app has no switch to run queries at startup.
use super::{KoshWorkspace, memory::resident_bytes};
use database_domain::EngineKind;
use extension_runtime::ExtensionHost;
use serde_json::json;
use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

mod editing;

fn fixture(isolated: bool) -> (tempfile::TempDir, Arc<ExtensionHost>) {
    let home = tempfile::tempdir().expect("temporary session directory");
    let root = home.path();
    assert!(crate::driver_store::package(&EngineKind::Sqlite).is_none());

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
    if crate::dispatch_sqlite_worker() {
        return;
    }
    let manager = crate::runtime();
    let isolated = std::env::args().any(|arg| arg == "--isolated");
    let panels = std::env::args().any(|arg| arg == "--panels");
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
            if monitor.active_connection_count() == 0 {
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
                            assert_eq!(pids.len(), if isolated { connections } else { 0 });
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
            // Verify the grid on an actual SQLite session. The first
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
                if panels && success {
                    verify_panel_windows(&this, cx).await;
                    editing::verify(cx).await;
                }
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
            this.update_in(cx, |ws, window, cx| {
                ws.open_sheet(super::Page::Sessions, window, cx);
                ws.sheet_key("down", window, cx);
                ws.sheet_key("r", window, cx);
            }).unwrap();
            cx.background_executor().timer(Duration::from_millis(250)).await;
            this.update_in(cx, |ws, window, cx| {
                let config = ws.extensions.config_dir().to_owned();
                let other = ExtensionHost::with_dirs(config.clone(), config.join("extensions")).unwrap();
                assert!(other.set_extension_enabled(extension_runtime::DB_CLIENT, false).is_err());
                let id = ws.profiles[1].id;
                ws.sheet_key("enter", window, cx);
                assert!(ws.sheet.as_ref().unwrap().page == super::Page::Session(id));
                ws.sheet_key("enter", window, cx);
                assert!(ws.sheet.as_ref().unwrap().page == super::Page::Disconnect(id));
                ws.sheet_key("enter", window, cx);
                assert!(ws.sheet.is_none() && ws.manager.is_connected(id));
                assert_eq!(ws.manager.driver_pids(), drivers);
                ws.customize_tab = super::state::CustomizeTab::Fonts;
                ws.expanded_settings_branches.extend(["branch:fonts".into(), "leaf:font_families".into()]);
                ws.reveal_section(super::WorkspaceSection::Customize, window, cx);
            }).unwrap();
            cx.background_executor().timer(Duration::from_millis(250)).await;
            this.update_in(cx, |ws, _, cx| {
                let before = ws.prefs.mono_font_family.clone();
                let i = ws.available_fonts.iter().position(|f| f == "Fira Code").unwrap();
                ws.choose_font(i, super::appearance_studio_panel::FontAction::Preview, cx);
                assert_eq!(ws.font_preview, Some(i));
                assert_eq!(ws.prefs.mono_font_family, before);
            }).unwrap();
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
                assert!(modal.has_process_control(cx) && !modal.has_idle_control(cx));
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
                assert!(modal.has_idle_control(cx) && !modal.has_process_control(cx));
                modal.preserved_options.insert("server_connection_limit".into(), "2".into());
                let legacy = modal.build_profile(cx);
                assert!(!legacy.options.contains_key("server_connection_limit"));
                let limit = database_drivers::session_manager::server_connection_limit;
                assert_eq!(limit(&legacy), Some(1));
                modal.cycle_idle(1);
                assert_eq!(modal.build_profile(cx).options["browser_idle_secs"], "300");
                assert_eq!(modal.tls_mode, database_domain::TlsMode::Require);
                modal.cycle_tls(1);
                assert_eq!(modal.tls_mode, database_domain::TlsMode::VerifyFull);
                modal.preserved_options.insert("auth_token".into(), "fixture".into());
                modal.select_engine(EngineKind::S3, window, cx);
                let s3 = modal.build_profile(cx);
                assert!(s3.read_only && s3.username.is_empty() && s3.password.is_empty());
                assert!(s3.uri.is_none() && !s3.options.contains_key("auth_token"));
                assert_eq!(s3.tls_mode, database_domain::TlsMode::VerifyFull);
                assert_eq!(s3.host, "s3.us-east-1.amazonaws.com");
                assert_eq!(s3.port, Some(443));
                assert!(modal.validation_error(&s3, cx).is_some());
                modal.db_input.update(cx, |i, cx| i.set_value("sample-bucket", window, cx));
                modal.region_input.update(cx, |i, cx| i.set_value("eu-west-1", window, cx));
                modal.prefix_input.update(cx, |i, cx| i.set_value("Archive data/", window, cx));
                let s3 = modal.build_profile(cx);
                assert_eq!(modal.validation_error(&s3, cx), None);
                assert_eq!(s3.host, "s3.eu-west-1.amazonaws.com");
                assert_eq!(s3.options["prefix"], "Archive data/");
                let edit = crate::dialog_states::ConnectionModalState::from_profile(&s3, window, cx);
                assert_eq!(edit.build_profile(cx).options, s3.options);
                assert_eq!(edit.build_profile(cx).host, s3.host);
                modal.cycle_tls(1);
                assert!(modal.validation_error(&modal.build_profile(cx), cx).is_some());
                modal.host_input.update(cx, |i, cx| i.set_value("127.0.0.1", window, cx));
                assert_eq!(modal.validation_error(&modal.build_profile(cx), cx), None);
                modal.pass_input.update(cx, |i, cx| i.set_value("fixture", window, cx));
                assert!(modal.validation_error(&modal.build_profile(cx), cx).is_some());
                modal.select_engine(EngineKind::PostgreSql, window, cx);
                let changed = modal.build_profile(cx);
                assert!(changed.uri.is_none() && changed.password.is_empty());
                assert!(changed.options.is_empty() && changed.file_path.is_none());
                assert!(modal.has_idle_control(cx));
                assert_eq!(limit(&changed), Some(1));
                assert_eq!(modal.idle_seconds(), 120);
                modal.cycle_idle(-1);
                assert_eq!(modal.build_profile(cx).options["browser_idle_secs"], "30");
                modal.cycle_idle(-1);
                assert_eq!(modal.idle_seconds(), 0);
                modal.set_idle_seconds(120);
                assert!(modal.build_profile(cx).options.is_empty());
                ws.save_connection_modal(true, window, cx);
                assert!(matches!(ws.connection_modal.as_ref().unwrap().status, Some((true, _))));
                assert_eq!(ws.profiles[0].engine, EngineKind::Sqlite);
                assert_eq!(before, fs::read(metadata).unwrap());
                ws.connection_modal = None;
                drop(lock);
                // An S3 grid must never stage a SQL mutation, even via a keyboard
                // action or the Inspector with the editing buttons hidden.
                let objects = KoshWorkspace::build_tab(
                    "Objects", None, EngineKind::S3, "LIST", &ws.theme, &ws.prefs,
                    &ws.completion_provider, window, cx,
                );
                let grid = objects.grid.as_ref().unwrap();
                grid.update(cx, |g, cx| {
                    use database_domain::{CellCoord, ColumnMeta, GridData, QueryResult, Value};
                    let mut data = GridData::new(2);
                    data.push_row(vec![Value::Text("Archive data/a.txt".into()), Value::I64(1)]);
                    g.set_result_with_fks(EngineKind::S3, QueryResult {
                        columns: vec![ColumnMeta::simple("key", "TEXT"), ColumnMeta::simple("size", "BIGINT")],
                        grid: data,
                        ..QueryResult::empty()
                    }, Vec::new(), cx);
                    g.stage_add_row(cx);
                    g.set_cell_value_from_inspector(CellCoord::new(0, 0), "changed", false, cx);
                    g.set_selected_cells_null(cx);
                    g.stage_delete_selected_rows(cx);
                    assert_eq!(g.staged_change_count(), 0);
                    assert!(g.preview_staged_sql().is_err());
                });
                ws.open_connection_modal_focused(window, cx);
                let modal = ws.connection_modal.as_mut().unwrap();
                modal.select_engine(EngineKind::MySql, window, cx);
                modal.name_input.update(cx, |input, cx| input.focus(window, cx));
            }).unwrap();
            // Use the full action dispatcher. Direct calls to cycle_modal_focus
            // cannot catch a global Tab binding stealing focus from the form.
            let keys = ["shift-tab", "tab", "tab", "tab", "tab", "tab", "tab", "tab", "tab", "tab", "tab", "right", "left", "shift-enter"];
            for key in keys {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                if matches!(key, "right" | "left") {
                    this.update_in(cx, |ws, window, cx| {
                        let modal = ws.connection_modal.as_ref().unwrap();
                        assert!(modal.resource_focus.is_focused(window));
                        assert_eq!(modal.idle_seconds(), if key == "right" { 120 } else { 300 });
                        let limit = database_drivers::session_manager::server_connection_limit;
                        assert_eq!(limit(&modal.build_profile(cx)), Some(1));
                    }).unwrap();
                }
                cx.update(|window, cx| {
                    assert!(window.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx), "Unhandled {key}");
                }).unwrap();
            }
            this.update_in(cx, |ws, _, _| {
                let saved = ws.profiles.last().unwrap();
                assert_eq!(ws.profiles.len(), 4);
                assert_eq!(ws.manager.server_usage(saved), Some((0, 1)));
                assert!(ws.connecting_ids.is_empty() && !ws.manager.is_connected(saved.id));
                assert!(ws.sheet.is_none() && ws.connection_modal.is_none());
                assert_eq!(ws.manager.driver_pids(), drivers);
                assert_eq!(ws.history.len(), 5);
                stop.send(()).unwrap();
                let (offline, peak, samples) = sampler.join().unwrap();
                assert!(offline > 0 && samples > 50);
                println!("KOSH_SESSION offline={offline} combined={peak} samples={samples}");
            }).unwrap();
            let stale = this.update_in(cx, |ws, window, cx| {
                let id = ws.profiles[1].id;
                let handle = ws.manager.get_session(id).unwrap();
                ws.open_sheet(super::Page::Sessions, window, cx);
                for key in ["down", "enter", "enter", "down", "enter"] {
                    ws.sheet_key(key, window, cx);
                }
                assert!(ws.closing_ids.contains(&id) && !ws.manager.is_connected(id));
                assert!(ws.status_notice.starts_with("Disconnecting"));
                handle
            }).unwrap();
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                cx.background_executor().timer(Duration::from_millis(40)).await;
                if this.update_in(cx, |ws, _, _| ws.closing_ids.is_empty()).unwrap() {
                    break;
                }
                assert!(Instant::now() < deadline, "Disconnect did not finish");
            }
            let peer = this.update_in(cx, |ws, _, _| {
                assert!(ws.status_notice.ends_with("disconnected"));
                assert_eq!(ws.tabs.len(), 12);
                assert_eq!(ws.manager.active_connection_count(), 2);
                assert_eq!(ws.manager.driver_pids().len(), if isolated { 2 } else { 0 });
                ws.manager.get_session(ws.profiles[0].id).unwrap()
            }).unwrap();
            super::persistence_helpers::run_on_tokio(manager.runtime(), async move {
                assert!(stale.ping().await.is_err());
                peer.ping().await
            }).await.unwrap();
            this.update_in(cx, |ws, window, cx| {
                for id in [ws.profiles[0].id, ws.profiles[2].id] {
                    ws.end_session(id, window, cx);
                }
            }).unwrap();
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                cx.background_executor().timer(Duration::from_millis(40)).await;
                if this.update_in(cx, |ws, _, _| ws.closing_ids.is_empty()).unwrap() {
                    break;
                }
                assert!(Instant::now() < deadline, "Last sessions did not close");
            }
            this.update_in(cx, |ws, _, cx| {
                let config = ws.extensions.config_dir().to_owned();
                let other = ExtensionHost::with_dirs(config.clone(), config.join("extensions")).unwrap();
                other.set_extension_enabled(extension_runtime::DB_CLIENT, false).unwrap();
                assert!(ws.extensions.acquire_database_client().is_err());
                cx.quit();
            }).unwrap();
        })
        .detach();
    });
    drop(home);
}

async fn verify_panel_windows(
    this: &gpui::WeakEntity<KoshWorkspace>,
    cx: &mut gpui::AsyncWindowContext,
) {
    use super::{DockPlacement, WorkspaceSection as Section};
    let section = Section::DataGrid;
    let name = section.panel_id_name();
    let (grid, workers, group, popup) = this.update_in(cx, |ws, main, cx| {
        ws.reveal_section(section, main, cx);
        let grid = ws.tabs[3].grid.clone().unwrap();
        let group = ws.dock_area.read(cx).all_panel_tab_ids(cx).into_iter()
            .find(|tab| tab.3 == name).unwrap();
        ws.pop_panel(section, main, cx);
        ws.reveal_section(section, main, cx);
        assert!(ws.floating(section));
        assert_eq!(ws.panel_windows.len(), 1);
        assert_eq!(ws.dock_area.read(cx).find_panel_placement(name, cx), None);
        assert!(ws.capture_layout_snapshot(Some(main), cx).minimized_panels.iter().any(|p| p.0 == name));
        (grid, ws.manager.driver_pids(), group, ws.panel_windows[0].handle)
    }).unwrap();
    let pause = Duration::from_millis(240);
    cx.background_executor().timer(pause).await;
    popup.update(cx, |_, popup, cx| {
        // Only the macOS backend exposes get_title. On other platforms
        // check the mounted focus path and dispatch the same real shortcut.
        #[cfg(target_os = "macos")]
        assert!(popup.window_title().contains("Kosh"));
        assert!(popup.focused(cx).is_some());
        let key = if cfg!(target_os = "macos") { "cmd-alt-o" } else { "ctrl-alt-o" };
        assert!(popup.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx));
    }).unwrap();
    cx.background_executor().timer(pause).await;
    let popup = this.update_in(cx, |ws, main, cx| {
        assert!(!ws.floating(section));
        assert!(ws.dock_area.read(cx).all_panel_tab_ids(cx).contains(&group));
        ws.pop_panel(Section::Explorer, main, cx);
        assert!(!ws.dock_area.read(cx).is_dock_open(DockPlacement::Left, cx));
        ws.pop_panel(section, main, cx);
        assert_eq!(ws.panel_windows.len(), 2);
        ws.panel_windows[0].handle
    }).unwrap();
    cx.background_executor().timer(pause).await;
    popup.update(cx, |_, w, _| w.remove_window()).unwrap();
    cx.background_executor().timer(pause).await;
    this.update_in(cx, |ws, main, cx| {
        assert_eq!(ws.panel_windows.len(), 1);
        assert!(ws.visible_section(Section::Explorer, cx));
        for edge in [DockPlacement::Right, DockPlacement::Bottom, DockPlacement::Left, DockPlacement::Center] {
            ws.dock_section(section, Some(edge), main, cx);
            let area = ws.dock_area.read(cx);
            assert_eq!(area.find_panel_placement(name, cx), Some(edge));
            assert_eq!(area.all_panel_tab_ids(cx).iter().filter(|p| p.3 == name).count(), 1);
        }
        assert!(ws.panel_windows.is_empty());
        assert_eq!(ws.tabs[3].grid.as_ref(), Some(&grid));
        assert_eq!(grid.read(cx).staged_change_count(), 1);
        assert_eq!(ws.manager.active_connection_count(), 3);
        assert_eq!(ws.manager.driver_pids(), workers);
    }).unwrap();
    let popup = this.update_in(cx, |ws, main, cx| {
        ws.pop_panel(section, main, cx);
        ws.panel_windows[0].handle
    }).unwrap();
    cx.background_executor().timer(pause).await;
    // The view can disappear before the next event-loop tick. The commit
    // callback must still reach the shared grid after the failure.
    popup.update(cx, |_, w, cx| {
        this.update(cx, |ws, cx| {
            let statements = grid.read(cx).preview_staged_sql().unwrap();
            let commit = super::state::GridCommit::new(&ws.tabs[3], statements);
            ws.execute_commit_statements(commit, w, cx);
            assert!(grid.read(cx).applying_changes());
        }).unwrap();
        w.remove_window();
    }).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        cx.background_executor().timer(Duration::from_millis(40)).await;
        if this.update_in(cx, |ws, _, cx| {
            !ws.floating(section) && !grid.read(cx).applying_changes()
        }).unwrap() {break}
        assert!(Instant::now() < deadline, "Commit lost its completion when the window closed");
    }
    this.update_in(cx, |ws, main, cx| {
        assert_eq!(grid.read(cx).staged_change_count(), 1);
        let order = ws.dock_area.read(cx).all_panel_tab_ids(cx);
        let pair = [Section::QueryEditor, Section::History];
        for item in pair { ws.pop_panel(item, main, cx); }
        assert_eq!(ws.panel_windows.len(), 2);
        assert!(ws.panel_windows[0].handle != ws.panel_windows[1].handle);
        for item in pair {
            assert!(ws.floating(item));
            assert!(ws.dock_area.read(cx).find_panel_placement(item.panel_id_name(), cx).is_none());
        }
        for item in pair { ws.dock_section(item, None, main, cx); }
        assert!(ws.panel_windows.is_empty());
        assert_eq!(ws.dock_area.read(cx).all_panel_tab_ids(cx), order);
        // The right dock is hidden by default. A hidden, surviving group
        // must retain the original order when a panel is docked back.
        ws.reveal_section(Section::Ddl, main, cx);
        let right = ws.dock_area.read(cx).all_panel_tab_ids(cx);
        ws.pop_panel(Section::Ddl, main, cx);
        assert!(ws.floating(Section::Ddl));
        ws.toggle_tool_window(DockPlacement::Right, Section::Inspector, main, cx);
        assert!(!ws.dock_area.read(cx).is_dock_open(DockPlacement::Right, cx));
        ws.dock_section(Section::Ddl, None, main, cx);
        assert!(ws.dock_area.read(cx).is_dock_open(DockPlacement::Right, cx));
        assert_eq!(ws.dock_area.read(cx).all_panel_tab_ids(cx), right);
        ws.toggle_tool_window(DockPlacement::Right, Section::Inspector, main, cx);
        // Moving a neighboring tab while this one floats changes its slot.
        let first = order.iter().find(|(_, _, i, _)| *i == 2).expect("three tabs in one group").0;
        let names = |ws: &KoshWorkspace, cx: &gpui::App| ws.dock_area.read(cx)
            .all_panel_tab_ids(cx).into_iter()
            .filter(|(id, _, _, _)| *id == first)
            .map(|(_, _, _, name)| Section::from_panel_id_name(&name).unwrap()).collect::<Vec<_>>();
        let before = names(ws, cx);
        ws.pop_panel(before[1], main, cx);
        assert!(ws.floating(before[1]));
        ws.dock_section(before[0], Some(DockPlacement::Bottom), main, cx);
        ws.dock_section(before[1], None, main, cx);
        assert_eq!(names(ws, cx), before[1..]);
        assert_eq!(ws.manager.driver_pids(), workers);
        assert_eq!(ws.manager.active_connection_count(), 3);
        ws.reveal_section(section, main, cx);
    }).unwrap();
    println!("Panel window, shortcut, native close, four dock positions and staged edit verified.");
}
