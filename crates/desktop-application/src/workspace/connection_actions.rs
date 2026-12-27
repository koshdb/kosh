use gpui::{App, Context, Window};
use database_domain::EngineKind;
use uuid::Uuid;

use crate::crash_diagnostics::{
    record_diag_error, record_diag_info, set_diag_active_engine,
};
use crate::dialog_states::ConnectionModalState;
use crate::toast_notifications::{ActionToast, ToastLevel, push_action_toast, push_simple_toast};
use crate::theme_and_preferences_bridge::GlobalKeymap;


use super::persistence_helpers::*;

use super::KoshWorkspace;

impl KoshWorkspace {
    pub(super) fn ensure_catalog_loaded(&mut self, cid: Uuid) {
        if self.catalogs.contains_key(&cid) {
            return;
        }
        if let Some(cat) = load_single_cached_catalog(self.extensions.config_dir(), cid) {
            self.catalogs.insert(cid, cat);
        }
    }

    pub(super) fn sync_keymap(&mut self, cx: &mut Context<Self>) {
        cx.set_global(GlobalKeymap(self.keymap.clone()));
        let _ = self.extensions.save_keymap(&self.keymap);
        cx.notify();
    }

    pub(super) fn sync_completion_context(&self) {
        let mut snap = self.completion_snapshot.write();
        if let Some(conn_id) = self.active_connection_id {
            if let Some(p) = self.profiles.iter().find(|p| p.id == conn_id) {
                snap.engine = p.engine.clone();
            }
            snap.catalog = self.catalogs.get(&conn_id).cloned();
        }
        snap.extra_snippets = self.extensions.snippets_for_autocomplete();
    }

    pub(super) fn connect_profile(
        &mut self,
        profile_id: Uuid,
        run_active_tab_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.connect_with_consent(profile_id, run_active_tab_after, false, window, cx);
    }

    pub(super) fn connect_with_consent(
        &mut self, profile_id: Uuid, run_active_tab_after: bool, consent: bool,
        window: &mut Window, cx: &mut Context<Self>,
    ) {
        if !self.require_profile_driver(Some(profile_id), window, cx) {
            self.pending_operations.remove(&profile_id);
            return;
        }
        if self.closing_ids.contains(&profile_id) {
            self.pending_operations.remove(&profile_id);
            self.status_notice = "Disconnecting. Wait for the session to close, then try again.".into();
            cx.notify();
            return;
        }
        if self.connecting_ids.contains_key(&profile_id) {
            return;
        }
        let Some(mut profile) = self.profiles.iter().find(|p| p.id == profile_id).cloned() else {
            return;
        };
        let engine = database_drivers::external_driver_process::package_engine(&profile).clone();
        let package = crate::driver_store::package(&engine);
        let root = self.extensions.config_dir().to_owned();
        let missing = package.is_some_and(|pkg| !pkg.path(&root).exists());
        if !consent && missing {
            self.open_sheet(super::Page::Install(profile_id, run_active_tab_after), window, cx);
            return;
        }
        let needs_client = match &profile.engine {
            EngineKind::External(driver) => self.extensions.driver_packages(driver)
                .is_some_and(|(_, host)| host == extension_runtime::DB_CLIENT),
            _ => true,
        };
        let client = if needs_client {
            match self.extensions.acquire_database_client() {
                Ok(file) => Some(file),
                Err(error) => {
                    self.pending_operations.remove(&profile_id);
                    self.status_notice = format!("{error:#}");
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        if profile.query_timeout_secs == 0 {
            profile.query_timeout_secs = self.prefs.query_timeout_secs.max(5);
        }
        self.active_connection_id = Some(profile_id);
        let attempt = Uuid::new_v4();
        self.connecting_ids.insert(profile_id, attempt);
        let run_tab = run_active_tab_after.then(|| self.tabs.get(self.active_tab_idx).map(|t| t.id)).flatten();
        self.expanded_nodes.insert(format!("conn:{profile_id}"));
        self.status_notice = format!("Connecting to {}...", profile.name);
        set_diag_active_engine(Some(profile.engine.display_name()));
        record_diag_info("connect", format!("Connecting to {} ({})", profile.name, profile.engine.display_name()));
        cx.notify();

        let manager = self.manager.clone();
        let cached = if run_active_tab_after || self.pending_operations.contains_key(&profile_id) {
            self.catalogs.get(&profile_id).cloned()
        } else {
            None
        };
        let refresh = cached.is_none();
        let catalog = manager.load_catalog(profile.clone(), cached);
        cx.spawn_in(window, async move |this, cx| {
            let register = manager.clone();
            let installed = missing.then(|| (engine.clone(), root.clone()));
            let outcome = run_on_tokio(manager.runtime(), async move {
                if let Some(pkg) = package {
                    let driver = pkg.prepare(&root, &engine, consent).await?;
                    register.register_packaged_driver(engine, driver);
                }
                catalog.await
            }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some((engine, dir)) = installed
                    && package.is_some_and(|pkg| pkg.path(&dir).is_file()) {
                    this.note_driver_install(&engine, cx);
                }
                if this.connecting_ids.get(&profile_id) != Some(&attempt) {
                    return;
                }
                this.connecting_ids.remove(&profile_id);
                // Catalog loading can fail after a connection has opened.
                // Keep the lock for that session even if the catalog failed.
                if this.manager.is_connected(profile_id) {
                    if let Some(file) = client {
                        this.database_client_users.insert(profile_id, file);
                    }
                } else {
                    this.database_client_users.remove(&profile_id);
                }
                let pending = this.pending_operations.remove(&profile_id);
                match outcome {
                    Ok(catalog) => {
                        let summary_product = catalog.server_product.clone();
                        let summary_version = catalog.server_version.clone();
                        let arc_cat = catalog;
                        if refresh {
                            this.catalogs.insert(profile_id, arc_cat.clone());
                            save_single_cached_catalog(this.extensions.config_dir(), profile_id, &arc_cat);
                        }
                        this.prune_idle_catalogs();
                        if let Some(db) = arc_cat.databases.first() {
                            this.expanded_nodes.insert(format!("db:{profile_id}:{}", db.name));
                            if let Some(sc) = db.schemas.first() {
                                this.expanded_nodes
                                    .insert(format!("schema:{profile_id}:{}:{}", db.name, sc.name));
                            }
                        }
                        if this.prefs.explorer_detailed {
                            this.expand_default_detailed_nodes(profile_id);
                        }
                        this.sync_completion_context();
                        trim_allocator_caches();
                        this.sample_memory();
                        this.status_notice = format!(
                            "Connected: {} ({} {})",
                            profile.name, summary_product, summary_version
                        );
                        push_simple_toast(
                            "conn-ok",
                            ToastLevel::Success,
                            profile.name.clone(),
                            format!("Connected ({summary_product} {summary_version})"),
                            window,
                            cx,
                        );
                        if let Some(tab_id) = run_tab
                            && this.tabs.get(this.active_tab_idx).is_some_and(|t| t.id == tab_id && t.connection_id.or(this.active_connection_id) == Some(profile_id))
                        {
                            this.run_active_query(window, cx);
                        } else if let Some(read) = pending {
                            match read {
                                super::PendingOperation::Query(tab_id, sql, entire_script) => {
                                    if this.tabs.get(this.active_tab_idx).is_some_and(|t| {
                                        t.id == tab_id && t.connection_id.or(this.active_connection_id) == Some(profile_id)
                                    }) {
                                        this.execute_sql_confirmed(tab_id, profile_id, sql, entire_script, window, cx);
                                    } else {
                                        this.status_notice = "Connected. Tab changed, so the query was cancelled.".into();
                                    }
                                }
                                super::PendingOperation::Filter(tab, clause, view) => {
                                    this.apply_table_request(tab, clause, view, window, cx);
                                }
                                super::PendingOperation::Table(schema, name) => {
                                    if let Some(table) = arc_cat.find_table(schema.as_deref(), &name) {
                                        this.open_table_data(profile_id, table, window, cx);
                                    }
                                }
                            }
                        } else if profile.engine == EngineKind::S3 && this.active_connection_id == Some(profile_id)
                            && !this.has_modal_open() {
                            this.open_files(profile_id,window,cx);
                        }
                    }
                    Err(err) => {
                        let summary = format!("Connection failed ({}): {err:#}", profile.name);
                        record_diag_error("connect", &summary, Some(&format!("{err:?}")));
                        this.status_notice = summary.clone();
                        let at_limit = format!("{err:#}").contains("New logins paused")
                            || (!this.manager.is_connected(profile_id)
                                && this.manager.server_usage(&profile).is_some_and(|(used, cap)| used >= cap));
                        let ws_weak = cx.weak_entity();
                        push_action_toast(
                            ActionToast {
                                id: "conn-err",
                                level: ToastLevel::Error,
                                title: &format!("Connection Failed: {}", profile.name),
                                message: format!("{err:#}"),
                                action_label: if at_limit { "Manage sessions" } else { "Edit connection" },
                            },
                            move |window, cx| {
                                let _ = ws_weak.update(cx, |this, cx| {
                                    if at_limit {
                                        this.open_sheet(super::Page::Sessions, window, cx);
                                    } else {
                                        this.open_edit_connection_modal(profile_id, window, cx);
                                    }
                                });
                            },
                            window,
                            cx,
                        );
                    }
                }
                this.refresh_sessions(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn switch_active_database(
        &mut self,
        conn_id: Uuid,
        db_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.profiles.iter().any(|p| p.id == conn_id && p.engine == database_domain::EngineKind::S3) {
            return;
        }
        let trimmed = db_name.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let selected_tab = self.tabs.get(self.active_tab_idx).map(|tab| tab.id);
        let Some(session) = self.manager.get_session(conn_id) else {
            if let Some(p) = self.profiles.iter_mut().find(|p| p.id == conn_id)
                && !matches!(p.engine, database_domain::EngineKind::PostgreSql)
            {
                p.database = trimmed.clone();
            }
            self.status_notice = format!("Selected {trimmed} (connect to apply)");
            cx.notify();
            return;
        };
        self.status_notice = format!("Switching database -> {trimmed}...");
        cx.notify();

        let mgr = self.manager.clone();
        let target_db = trimmed.clone();
        cx.spawn_in(window, async move |this, cx| {
            let sess = session.clone();
            let db_for_task = target_db.clone();
            let res = run_on_tokio(mgr.runtime(), async move {
                sess.set_active_database(&db_for_task).await
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                if !this.manager.get_session(conn_id).is_some_and(|live| std::sync::Arc::ptr_eq(&session, &live)) {
                    return;
                }
                match res {
                    Ok(()) => {
                        let target_db = session.active_database().filter(|db| !db.is_empty()).unwrap_or(target_db);
                        if let Some(p) = this.profiles.iter_mut().find(|p| p.id == conn_id)
                            && !matches!(p.engine, database_domain::EngineKind::PostgreSql)
                        {
                            p.database = target_db.clone();
                        }
                        if let Some(tab) = this.tabs.iter_mut().find(|tab| Some(tab.id) == selected_tab)
                            && tab.connection_id == Some(conn_id)
                        {
                            tab.database_name = Some(target_db.clone());
                            this.schedule_console_save(window, cx);
                        }
                        this.status_notice = format!("Active database: {target_db}");
                        push_simple_toast(
                            "db-switch",
                            ToastLevel::Success,
                            "Database Selected",
                            format!("Active context switched to `{target_db}`"),
                            window,
                            cx,
                        );
                    }
                    Err(err) => {
                        this.status_notice = format!("Database switch failed: {err:#}");
                        push_simple_toast(
                            "db-switch-err",
                            ToastLevel::Error,
                            "Switch Database Failed",
                            format!("{err:#}"),
                            window,
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn has_modal_open(&self) -> bool {
        self.sheet.is_some()
            || self.show_search_everywhere
            || self.show_shortcuts_modal
            || self.show_updates_modal
            || self.post_update_notes_modal.is_some()
            || self.crash_report_modal.is_some()
            || self.connection_modal.is_some()
            || self.save_query_modal.is_some()
            || self.table_designer_modal.is_some()
            || self.commit_diff_modal.is_some()
            || self.destructive_sql_modal.is_some()
    }

    fn disconnect_profile(&mut self, id: Uuid, cx: &mut App) -> tokio::task::JoinHandle<anyhow::Result<()>> {
        self.connecting_ids.remove(&id);
        self.table_cache.retain(|(cid, _, _), _| *cid != id);
        self.pending_operations.remove(&id);
        if self.files.as_ref().is_some_and(|f| f.id == id) { self.clear_files(cx); }
        let close = self.manager.disconnect(id);
        let client = self.database_client_users.remove(&id);
        let task = self.manager.runtime().spawn(async move {
            let result = close.await;
            drop(client);
            if let Err(err) = &result {
                tracing::warn!("Error closing database session: {err}");
            }
            result
        });
        self.catalogs.remove(&id);
        self.sample_memory();
        self.sync_completion_context();
        task
    }

    pub(super) fn end_session(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_session(id, false, window, cx);
    }

    pub(super) fn reconnect_session(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        // An edited grid belongs to its exact session. A new connection must never
        // silently inherit those edits or start a query that was waiting to run.
        let busy = self.connecting_ids.contains_key(&id) || self.pending_operations.contains_key(&id)
            || self.tabs.iter().any(|tab| {
                let matches = tab.connection_id == Some(id)
                    || tab.origin.as_ref().is_some_and(|origin| origin.profile == id)
                    || tab.table_context.as_ref().is_some_and(|t| t.0 == id);
                matches && (self.loading_tabs.contains(&tab.id) || self.paging_tabs.contains(&tab.id)
                    || tab.grid.as_ref().is_some_and(|g| {
                        let grid = g.read(cx);
                        grid.applying_changes() || grid.staged_change_count() > 0
                    }))
            });
        if busy || !self.manager.is_connected(id) {
            let message = if busy {
                "Finish active work and resolve pending grid edits before reconnecting."
            } else {
                "This session has already closed. Connect again from Sessions."
            };
            self.status_notice = message.into();
            push_simple_toast("session-busy", ToastLevel::Warning, "Reconnect", message, window, cx);
            cx.notify();
            return;
        }
        self.finish_session(id, true, window, cx);
    }

    fn finish_session(&mut self, id: Uuid, reconnect: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.closing_ids.insert(id) {
            return;
        }
        let name = self.profiles.iter().find(|p| p.id == id)
            .map_or_else(|| "session".to_string(), |p| p.name.clone());
        let task = self.disconnect_profile(id, cx);
        self.expanded_nodes.remove(&format!("conn:{id}"));
        let notice = if reconnect { format!("Reconnecting {name}…") } else { format!("Disconnecting {name}…") };
        self.status_notice = notice.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update_in(cx, |this, window, cx| {
                this.closing_ids.remove(&id);
                if reconnect && result.is_ok() && this.profiles.iter().any(|p| p.id == id) {
                    this.connect_profile(id, false, window, cx);
                    this.refresh_sessions(window, cx);
                    cx.notify();
                    return;
                }
                this.refresh_sessions(window, cx);
                this.sample_memory();
                let (level, message) = match result {
                    Ok(()) => (ToastLevel::Success, format!("{name} disconnected")),
                    Err(_) => {
                        (ToastLevel::Warning, format!("Could not confirm disconnect for {name}. Verify any writes before retrying."))
                    }
                };
                if this.status_notice == notice {
                    this.status_notice = message.clone();
                }
                push_simple_toast("session-end", level, "Connection sessions", message, window, cx);
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn persist_profiles(&mut self, profiles: Vec<database_domain::ConnectionProfile>, cx: &mut Context<Self>) -> bool {
        let result = if self.profile_load_failed {
            Err(PROFILE_LOAD_ERROR.to_string())
        } else {
            save_profiles(self.extensions.config_dir(), &profiles)
        };
        if let Err(message) = result {
            if let Some(modal) = &mut self.connection_modal {
                modal.status = Some((true, message.clone()));
            }
            self.status_notice = message;
            cx.notify();
            return false;
        }
        self.profiles = profiles;
        true
    }

    pub(super) fn save_connection_modal(&mut self, connect: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = &self.connection_modal else { return };
        let profile = modal.build_profile(cx);
        if let Some(error) = modal.validation_error(&profile, cx) {
            if let Some(modal) = &mut self.connection_modal {
                modal.status = Some((true, error.into()));
            }
            cx.notify();
            return;
        }
        let id = profile.id;
        let mut profiles = self.profiles.clone();
        let existing = profiles.iter_mut().find(|p| p.id == id);
        let editing = existing.is_some();
        if let Some(previous) = existing {
            *previous = profile;
        } else {
            profiles.push(profile);
        }
        if !self.persist_profiles(profiles, cx) {
            return;
        }
        self.connection_modal = None;
        if editing {
            drop(self.disconnect_profile(id, cx));
            remove_single_cached_catalog(self.extensions.config_dir(), id);
        }
        self.close_all_modals(window, cx);
        self.status_notice = "Profile saved offline".into();
        if connect {
            self.connect_profile(id, false, window, cx);
        }
    }

    pub(super) fn open_edit_connection_modal(
        &mut self,
        profile_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prof) = self.profiles.iter().find(|p| p.id == profile_id).cloned() else {
            return;
        };
        self.context_menu = None;
        self.capture_previous_focus(window, cx);
        let modal = ConnectionModalState::from_profile(&prof, window, cx);
        let name_inp = modal.name_input.clone();
        self.connection_modal = Some(modal);
        name_inp.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub(super) fn toggle_connection_hidden(&mut self, profile_id: Uuid, cx: &mut Context<Self>) {
        self.context_menu = None;
        let mut profiles = self.profiles.clone();
        let Some(profile) = profiles.iter_mut().find(|p| p.id == profile_id) else { return };
        profile.hidden = !profile.hidden;
        let next_hidden = profile.hidden;
        let name = profile.name.clone();
        if !self.persist_profiles(profiles, cx) {
            return;
        }
        if next_hidden && !self.show_hidden_connections {
            self.expanded_nodes.remove(&format!("conn:{profile_id}"));
            if self.active_connection_id == Some(profile_id) {
                self.active_connection_id = self
                    .profiles
                    .iter()
                    .find(|p| !p.hidden)
                    .map(|p| p.id);
                self.sync_completion_context();
            }
        }
        self.status_notice = if next_hidden {
            format!("Hidden connection \"{name}\" from Explorer.")
        } else {
            format!("Restored connection \"{name}\" to Explorer.")
        };
        cx.notify();
    }

    pub(super) fn duplicate_connection(&mut self, profile_id: Uuid, cx: &mut Context<Self>) {
        self.context_menu = None;
        let Some(mut clone) = self.profiles.iter().find(|p| p.id == profile_id).cloned() else {
            return;
        };
        clone.id = Uuid::new_v4();
        clone.name = format!("{} (Copy)", clone.name);
        clone.hidden = false;
        let cloned_name = clone.name.clone();
        let mut profiles = self.profiles.clone();
        profiles.push(clone);
        if !self.persist_profiles(profiles, cx) {
            return;
        }
        self.status_notice = format!("Duplicated connection \"{cloned_name}\".");
        cx.notify();
    }

    pub(super) fn remove_connection(&mut self, profile_id: Uuid, cx: &mut Context<Self>) {
        self.context_menu = None;
        let Some(idx) = self.profiles.iter().position(|p| p.id == profile_id) else {
            return;
        };
        let mut profiles = self.profiles.clone();
        let removed = profiles.remove(idx);
        if !self.persist_profiles(profiles, cx) {
            return;
        }
        drop(self.disconnect_profile(profile_id, cx));
        self.expanded_nodes.remove(&format!("conn:{profile_id}"));
        remove_single_cached_catalog(self.extensions.config_dir(), profile_id);
        if self.active_connection_id == Some(profile_id) {
            self.active_connection_id = self
                .profiles
                .iter()
                .find(|p| !p.hidden)
                .or_else(|| self.profiles.first())
                .map(|p| p.id);
            self.sync_completion_context();
        }
        self.status_notice = format!("Removed connection \"{}\" and purged credentials.", removed.name);
        cx.notify();
    }

    /// Evict disconnected/unexpanded catalog snapshots when more than 4 idle catalogs
    /// are loaded in memory, keeping active, connected, and tab-referenced catalogs hot.
    pub(super) fn prune_idle_catalogs(&mut self) {
        const MAX_IDLE_CATALOGS: usize = 4;
        if self.catalogs.len() <= MAX_IDLE_CATALOGS {
            return;
        }
        let tab_conns: std::collections::HashSet<Uuid> =
            self.tabs.iter().filter_map(|t| t.connection_id).collect();
        let evictable: Vec<Uuid> = self
            .catalogs
            .keys()
            .copied()
            .filter(|cid| {
                Some(*cid) != self.active_connection_id
                    && !self.manager.is_connected(*cid)
                    && !tab_conns.contains(cid)
                    && !self.expanded_nodes.contains(&format!("conn:{cid}"))
            })
            .collect();
        let mut excess = self.catalogs.len().saturating_sub(MAX_IDLE_CATALOGS);
        for cid in evictable {
            if excess == 0 {
                break;
            }
            self.catalogs.remove(&cid);
            excess -= 1;
        }
    }

}
