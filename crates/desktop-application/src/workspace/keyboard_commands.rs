use gpui::{
    App, Context, Entity, FocusHandle, Focusable, KeyDownEvent, Point, Window,
};
use database_domain::{
    EngineKind, TableKind,
};
use extension_runtime::canonical_from_event_with_ctrl;
use ui_components::{
    command_palette::{PaletteEntry, score_palette_match},
    Placement,
    dock::DockPlacement,
    input::InputState,
};

use crate::dialog_states::{
    ConnectionModalState, TableDesignerModalState,
};
use crate::dock_panel_host::WorkspaceSection;
use crate::theme_and_preferences_bridge::{
    primary_mod_held,
    shortcut_matches,
};


use super::state::*;

use super::{KoshWorkspace,Page};

fn adjacent_tab(current: usize, count: usize, reverse: bool, visible: impl Fn(usize) -> bool) -> Option<usize> {
    (1..count)
        .map(|step| (current + if reverse { count - step } else { step }) % count)
        .find(|&ix| visible(ix))
}

#[test]
fn cycle_only_visible_documents() {
    let visible = |index| index != 1;
    assert_eq!(adjacent_tab(0, 3, false, visible), Some(2));
    assert_eq!(adjacent_tab(0, 3, true, visible), Some(2));
    assert_eq!(adjacent_tab(2, 3, false, visible), Some(0));
    assert_eq!(adjacent_tab(2, 3, true, visible), Some(0));
    assert_eq!(adjacent_tab(0, 2, false, visible), None);
    assert_eq!(adjacent_tab(0, 1, false, visible), None);
    assert_eq!(adjacent_tab(0, 0, false, visible), None);
}

// Score each candidate as it arrives. Large catalogs never retain a full copy
// of all formatted table, routine and profile labels during a keystroke.
struct SearchResults<'a> {
    query: &'a str,
    matches: Vec<(i32, usize, SearchCandidate)>,
    order: usize,
}

impl SearchResults<'_> {
    fn push(&mut self, candidate: SearchCandidate) {
        if let Some(score) = score_palette_match(self.query, &candidate.entry) {
            self.matches.push((score, self.order, candidate));
            self.order += 1;
            if self.matches.len() == 256 {
                self.retain_best();
            }
        }
    }

    fn extend(&mut self, candidates: impl IntoIterator<Item = SearchCandidate>) {
        for candidate in candidates {
            self.push(candidate);
        }
    }

    fn retain_best(&mut self) {
        self.matches.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        self.matches.truncate(100);
    }
}

impl KoshWorkspace {
    pub(super) fn search_placeholder_for_mode(mode: SearchMode) -> &'static str {
        match mode {
            SearchMode::Everything => "Search commands, tables, console tabs, themes, dock panels...",
            SearchMode::QuickOpen => "Filter database tables, collections, views, routines, files...",
            SearchMode::ConsoleTabs => "Filter open query & table console tabs...",
            SearchMode::PanelTabs => "Filter dock panels (Explorer, Console, Data Grid, Inspector, DDL, Themes, Tools)...",
        }
    }

    pub(super) fn capture_previous_focus(&mut self, window: &Window, cx: &App) {
        let search_fh = self.search_input.read(cx).focus_handle(cx);
        if !self.has_modal_open()
            && self.context_menu.is_none()
            && self.color_picker.is_none()
            && let Some(cur) = window.focused(cx)
            && cur != search_fh
        {
            self.previous_focus = Some(cur);
        }
    }

    pub(super) fn is_focus_handle_mounted_and_active(&self, fh: &FocusHandle, window: &Window, cx: &App) -> bool {
        if let Some(p) = self.panel_windows.iter().find(|p| p.handle == window.window_handle()) {
            let root = self.dock_panels[p.section.panel_id_name()].focus_handle(cx);
            return root.contains(fh, window) || (p.section == WorkspaceSection::Files && self.is_file_focus(fh, cx));
        }
        if *fh == self.focus_handle {
            return true;
        }
        let dock = self.dock_area.read(cx);
        if dock.is_panel_active_and_open(WorkspaceSection::Files.panel_id_name(), cx)
            && self.is_file_focus(fh,cx) { return true; }
        let editor_open = (!self.catalog_visible() && dock.is_panel_active_and_open(WorkspaceSection::QueryEditor.panel_id_name(), cx))
            || (self.worksheet() && dock.is_panel_active_and_open(WorkspaceSection::DataGrid.panel_id_name(),cx));
        let grid_open = dock.is_panel_active_and_open(WorkspaceSection::DataGrid.panel_id_name(), cx);
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            if editor_open
                && tab
                    .editor
                    .as_ref()
                    .is_some_and(|e| e.read(cx).focus_handle(cx) == *fh)
            {
                return true;
            }
            if grid_open
                && tab
                    .grid
                    .as_ref()
                    .is_some_and(|g| {
                        let g_ref = g.read(cx);
                        g_ref.focus_handle(cx) == *fh
                            || g_ref.is_internal_input_focus(fh, cx)
                    })
            {
                return true;
            }
        }
        if dock.is_panel_active_and_open(WorkspaceSection::Explorer.panel_id_name(), cx)
            && self.section_focus_handle(WorkspaceSection::Explorer, cx).as_ref() == Some(fh)
        {
            return true;
        }
        if *fh == self.inspector_input.read(cx).focus_handle(cx)
            && dock.is_panel_active_and_open(WorkspaceSection::Inspector.panel_id_name(), cx)
        {
            return true;
        }
        if *fh == self.ddl_editor.read(cx).focus_handle(cx)
            && dock.is_panel_active_and_open(WorkspaceSection::Ddl.panel_id_name(), cx)
        {
            return true;
        }
        false
    }

    pub(super) fn ensure_valid_workspace_focus(
        &mut self,
        preferred: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(prev) = preferred
            && self.is_focus_handle_mounted_and_active(&prev, window, cx)
        {
            prev.focus(window);
            return;
        }
        if let Some(p) = self.panel_windows.iter().find(|p| p.handle == window.window_handle()) {
            if let Some(handle) = self.section_focus_handle(p.section, cx) {
                handle.focus(window);
            }
            return;
        }
        let dock = self.dock_area.read(cx);
        if dock.is_panel_active_and_open(WorkspaceSection::Files.panel_id_name(), cx) {
            self.file_focus.focus(window);
            return;
        }
        if self.catalog_visible()
            && dock.is_panel_active_and_open(WorkspaceSection::QueryEditor.panel_id_name(), cx)
        {
            self.focus_handle.focus(window);
            return;
        }
        if dock.is_panel_active_and_open(WorkspaceSection::QueryEditor.panel_id_name(), cx)
            && let Some(tab) = self.tabs.get(self.active_tab_idx)
            && let Some(ed) = &tab.editor
        {
            ed.update(cx, |e, cx| e.focus(window, cx));
            return;
        }
        if dock.is_panel_active_and_open(WorkspaceSection::DataGrid.panel_id_name(), cx)
            && let Some(tab) = self.tabs.get(self.active_tab_idx)
            && let Some(grid) = &tab.grid
        {
            grid.focus_handle(cx).focus(window);
            return;
        }
        self.focus_handle.focus(window);
    }

    pub(super) fn open_search_with_mode(
        &mut self,
        mode: SearchMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.capture_previous_focus(window, cx);
        self.context_menu = None;
        self.color_picker = None;
        self.show_console_info_popover = false;
        let was_open = self.show_search_everywhere;
        self.show_search_everywhere = true;
        self.search_window = window.window_handle();
        self.search_mode = mode;
        self.search_selected_idx = 0;
        self.search_scroll.set_offset(Point::default());

        let placeholder = Self::search_placeholder_for_mode(mode);
        self.search_input.update(cx, |inp, cx| {
            inp.set_placeholder(placeholder, window, cx);
            if !was_open {
                inp.set_value("", window, cx);
            }
            inp.focus(window, cx);
        });
        self.refresh_search_results(window, cx);
        cx.notify();
    }

    pub(super) fn refresh_search_results(&mut self, window: &Window, cx: &mut Context<Self>) {
        // Dropping the task cancels superseded searches before the next catalog scan.
        self.search_task = None;
        self.search_enter_pending = false;
        self.cached_search_results.clear();
        if !self.show_search_everywhere { return; }
        let query = self.search_input.read(cx).value().to_string();
        let mode = self.search_mode;
        let catalogs = if matches!(mode, SearchMode::Everything | SearchMode::QuickOpen) {
            self.profiles.iter().filter(|p| (!p.hidden || self.show_hidden_connections) && (self.prefs.active_project.is_none() || p.folder == self.prefs.active_project)).filter_map(|p| {
                Some((p.id, p.name.clone(), self.catalogs.get(&p.id)?.clone()))
            }).collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let executor = cx.background_executor().clone();
        self.search_task = Some(self.spawn_workspace_task(window, cx, async move |this, cx| {
            if !query.is_empty() {
                executor.timer(std::time::Duration::from_millis(24)).await;
            }
            let Ok(mut matches) = this.update_in(cx, |ws, _, cx| ws.local_candidates(&query, cx)) else { return };
            let ranked = executor.spawn(async move {
                let mut all = SearchResults { query: &query, order: matches.len(), matches: std::mem::take(&mut matches) };
                for (id, name, cat) in catalogs {
                    for (schema, t) in cat.all_tables() {
                        let cat_label = match t.kind {
                            TableKind::Collection => "Collection",
                            TableKind::MaterializedView => "MatView",
                            TableKind::View => "View",
                            TableKind::ExternalTable => "Foreign",
                            TableKind::Table => "Table",
                        };
                        let item_noun = if t.kind == TableKind::Collection { "fields" } else { "cols" };
                        all.push(SearchCandidate {
                            entry: PaletteEntry::new(
                                format!("tbl-{}-{schema}-{}", id, t.name),
                                cat_label,
                                t.name.clone(),
                                format!("{} · {schema} · {} {item_noun}", name, t.columns.len()),
                            ),
                            action: SearchAction::OpenTable(id, schema.into(), t.name.clone()),
                        });
                    }
                    for (schema, r) in cat.all_routines() {
                        all.push(SearchCandidate {
                            entry: PaletteEntry::new(
                                format!("rtn-{}-{schema}-{}-{}", id, r.kind.label(), r.name),
                                "Routine",
                                r.name.clone(),
                                format!("{} · {schema} · {}", name, r.kind.label()),
                            ),
                            action: SearchAction::OpenRoutine(id, schema.into(), r.name.clone(), r.kind),
                        });
                    }
                }
                all.retain_best();
                all.matches.into_iter().map(|(_, _, c)| c).collect::<Vec<_>>()
            }).await;
            let _ = this.update_in(cx, |ws, window, cx| {
                ws.search_task = None;
                if !ws.show_search_everywhere || mode != ws.search_mode { return; }
                ws.cached_search_results = ranked;
                if std::mem::take(&mut ws.search_enter_pending)
                    && let Some(item) = ws.cached_search_results.get(ws.search_selected_idx).cloned()
                {
                    // Ranking survives the source window closing. Dispatch in
                    // the window that actually owns the search field.
                    if ws.search_window == window.window_handle() {
                        ws.execute_search_action(item.action, window, cx);
                    } else {
                        let owner = ws.search_window;
                        let target = cx.weak_entity();
                        cx.defer(move |cx| {
                            let _ = owner.update(cx, |_, window, cx| {
                                let _ = target.update(cx, |ws, cx| {
                                    if ws.show_search_everywhere && ws.search_window == owner {
                                        ws.execute_search_action(item.action, window, cx);
                                    }
                                });
                            });
                        });
                    }
                }
                cx.notify();
            });
        }));
    }

    fn local_candidates(&self, query: &str, cx: &App) -> Vec<(i32, usize, SearchCandidate)> {
        let mut all = SearchResults {query, matches: Vec::new(), order: 0};

        // Quick Open offers restore actions without duplicating the full tab list.
        if matches!(self.search_mode, SearchMode::ConsoleTabs | SearchMode::Everything | SearchMode::QuickOpen) {
            for (ix, tab) in self.tabs.iter().enumerate().rev() {
                if self.search_mode == SearchMode::QuickOpen && !tab.minimized {
                    continue;
                }
                let conn_label = tab
                    .connection_id
                    .and_then(|cid| self.profiles.iter().find(|p| p.id == cid))
                    .map(|p| p.name.as_str())
                    .unwrap_or("Detached");
                let active_tag = if tab.minimized {
                    " · Minimized"
                } else if ix == self.active_tab_idx {
                    " · Active"
                } else {
                    ""
                };
                let sub = match &tab.table_context {
                    Some((_, Some(sc), tn)) => format!(
                        "Tab #{idx} · {conn_label} · {sc}.{tn} ({badge}){active_tag}",
                        idx = ix + 1,
                        badge = tab.engine.short_badge(),
                    ),
                    Some((_, None, tn)) => format!(
                        "Tab #{idx} · {conn_label} · {tn} ({badge}){active_tag}",
                        idx = ix + 1,
                        badge = tab.engine.short_badge(),
                    ),
                    None => format!(
                        "Tab #{idx} · {conn_label} · {badge}{active_tag}",
                        idx = ix + 1,
                        badge = tab.engine.short_badge(),
                    ),
                };
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(
                        format!("sqltab-{}-{}", ix, tab.id),
                        "Console Tab",
                        if tab.minimized { format!("Restore {}", tab.title) } else { tab.title.clone() },
                        sub,
                    ),
                    action: SearchAction::ActivateConsoleTab(tab.id),
                });
            }
        }

        // 2. Dock Panel Tabs (PanelTabs & Everything ONLY — strictly Dock Panels, never SQL Console tabs)
        if matches!(self.search_mode, SearchMode::PanelTabs | SearchMode::Everything) {
            let panel_tabs = self.dock_area.read(cx).all_panel_tab_locations(cx);
            for (pid, dock_label, group_ix, tab_ix, pname, is_active) in panel_tabs.into_iter().rev() {
                let label = crate::dock_panel_host::WorkspaceSection::from_panel_id_name(&pname)
                    .map(|sec| self.panel_dynamic_title(sec, cx))
                    .unwrap_or_else(|| pname.clone());
                let status_str = if is_active { " · Active" } else { "" };
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(
                        format!("pan-{group_ix}-{tab_ix}-{pname}"),
                        "Dock Panel",
                        label,
                        format!(
                            "{dock_label} · Tab #{pos}{status_str} ({pname})",
                            pos = tab_ix + 1
                        ),
                    ),
                    action: SearchAction::ActivatePanelTab(pid, tab_ix, pname),
                });
            }
        }

        // Minimized panels no longer appear in the dock tree.
        if matches!(self.search_mode, SearchMode::PanelTabs | SearchMode::Everything | SearchMode::QuickOpen) {
            for floating in &self.panel_windows {
                let section = floating.section;
                let title = self.panel_dynamic_title(section, cx);
                let id = section.panel_id_name();
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(format!("focus-{id}"), "Panel", title.clone(), "Separate window"),
                    action: SearchAction::RevealSection(section),
                });
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(format!("dock-{id}"), "Panel", format!("Dock {title} back"), "Original group"),
                    action: SearchAction::DockBack(section),
                });
            }
            for (name, _) in &self.minimized_dock_panels {
                let Some(section) = WorkspaceSection::from_panel_id_name(name) else { continue };
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(
                        format!("restore-{name}"),
                        "Panel",
                        format!("Restore {}", self.panel_dynamic_title(section, cx)),
                        "Minimized",
                    ),
                    action: SearchAction::RevealSection(section),
                });
            }
        }

        // 3. Tables, Collections, Views & Routines (QuickOpen & Everything)
        if matches!(self.search_mode, SearchMode::QuickOpen | SearchMode::Everything) {
            let projects = self.project_names();
            let profile = self.active_connection_id.and_then(|id| self.profiles.iter().find(|p| p.id == id && !p.hidden));
            if !projects.is_empty() || self.prefs.active_project.is_some() {
                all.push(SearchCandidate {
                    entry: PaletteEntry::new("projects-all", "Project", "Show all connections", "Explorer"),
                    action: SearchAction::Project(None),
                });
            }
            for (i, project) in projects.into_iter().enumerate() {
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(format!("project-{i}"), "Project", format!("Switch to {project}"), "Explorer"),
                    action: SearchAction::Project(Some(project.clone())),
                });
                if let Some(p) = profile {
                    let assigned = p.folder.as_ref() == Some(&project);
                    let label = if assigned { format!("Remove {} from {project}", p.name) } else { format!("Move {} to {project}", p.name) };
                    all.push(SearchCandidate {
                        entry: PaletteEntry::new(format!("assign-{}-{i}",p.id), "Project", label, "Change connection folder"),
                        action: SearchAction::AssignProject(p.id, (!assigned).then_some(project)),
                    });
                }
            }
            for prof in &self.profiles {
                if prof.hidden && !self.show_hidden_connections { continue; }
                if self.visible_bucket(prof) {
                    all.push(SearchCandidate {
                        entry: PaletteEntry::new(format!("bucket-{}",prof.id), "Files", format!("Browse {}", prof.name), prof.database.clone()),
                        action: SearchAction::OpenBucket(prof.id),
                    });
                }
                if self.prefs.active_project.is_some() && prof.folder != self.prefs.active_project { continue; }
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(
                        format!("conn-{}", prof.id),
                        "Connection",
                        prof.name.clone(),
                        format!("{} · {}", prof.engine.display_name(), prof.environment.label()),
                    ),
                    action: SearchAction::ConnectProfile(prof.id),
                });
            }
        }

        // 4. Saved Queries & Cached Workspace Files (QuickOpen & Everything)
        if matches!(self.search_mode, SearchMode::QuickOpen | SearchMode::Everything) {
            for q in self.saved_queries.iter() {
                let conn_hint = q
                    .connection_id
                    .and_then(|cid| self.profiles.iter().find(|p| p.id == cid))
                    .map(|p| p.name.as_str())
                    .unwrap_or("Unbound");
                let sub = format!(
                    "{} · {} · {}",
                    q.folder,
                    q.engine.short_badge(),
                    conn_hint
                );
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(
                        format!("sq-{}", q.id),
                        "Saved Query",
                        q.name.clone(),
                        sub,
                    ),
                    action: SearchAction::OpenSavedQuery(q.id),
                });
            }
        }

        // 5. Cached Workspace Files (QuickOpen)
        if self.search_mode == SearchMode::QuickOpen {
            for path in self.tabs.iter().filter_map(|tab| tab.file_path.as_ref()) {
                let title = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file")
                    .to_string();
                let sub = path.display().to_string();
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(format!("file-{}", sub), "File", title, sub),
                    action: SearchAction::OpenFile(path.clone()),
                });
            }
        }

        // Full Commands / Layouts / Themes / Extension Commands (Cmd+K)
        if self.search_mode == SearchMode::Everything {
            for (id, label, page) in [
                ("connection_sessions", "Manage connection sessions", Page::Sessions),
                ("marketplace", "Marketplace · Drivers", Page::Drivers),
                ("extensions", "Marketplace · Extensions", Page::Extensions),
                ("themes", "Marketplace · Themes", Page::Themes),
                ("registry", "Marketplace · Registry sources", Page::Sources),
                ("schema_diagram", "Schema diagram", Page::Diagram),
                ("keyboard_layout", "Choose keyboard layout", Page::Keys),
            ] {
                all.push(SearchCandidate { entry: PaletteEntry::new(id, "Command", label, self.keymap.display_for(id)),
                    action: SearchAction::Workbench(page) });
            }
            all.extend([
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-run", "Command", "Run Query", "Execute SQL / query in active console").shortcut(self.keymap.display_for("run_query")),
                    action: SearchAction::RunQuery,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-save", "Command", "Save Active Query", "Save current console query cleanly to Explorer").shortcut(self.keymap.display_for("save_query")),
                    action: SearchAction::SaveQuery,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-save-as", "Command", "Save Query As...", "Save a copy under a new name or folder").shortcut(self.keymap.display_for("save_query_as")),
                    action: SearchAction::SaveQueryAs,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-fmt", "Command", "Format SQL / JSON", "Prettify current query editor text").shortcut(self.keymap.display_for("format_sql")),
                    action: SearchAction::FormatSql,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-tab", "Command", "New Query Console", "Open a new query editor tab").shortcut(self.keymap.display_for("new_query_tab")),
                    action: SearchAction::NewConsole,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-conn", "Command", "New Database Connection", "Connect PostgreSQL, MySQL, MongoDB, DuckDB, etc."),
                    action: SearchAction::NewConnection,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-design", "Command", "Open Visual Table Designer", "Create DDL table visually"),
                    action: SearchAction::OpenDesigner,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-uuid", "Tool", "Generate UUID v4", "Generate UUID and copy to clipboard"),
                    action: SearchAction::GenerateUuid,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-exp", "Panel", "Focus Database Explorer", "Reveal & focus Database Explorer").shortcut(self.keymap.display_for("focus_explorer")),
                    action: SearchAction::Sidebar(super::navigation::Sidebar::Explorer),
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-bot", "Panel", "Focus Results Data Grid", "Reveal & focus Data Grid").shortcut(self.keymap.display_for("focus_data_grid")),
                    action: SearchAction::RevealSection(WorkspaceSection::DataGrid),
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-right", "Panel", "Focus Inspector & FK Relations", "Reveal & focus Inspector").shortcut(self.keymap.display_for("focus_inspector")),
                    action: SearchAction::RevealSection(WorkspaceSection::Inspector),
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-keys", "Help", "Keyboard Shortcuts", "View all IDE shortcuts").shortcut(self.keymap.display_for("shortcuts_help")),
                    action: SearchAction::ToggleShortcuts,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("pan-insp", "Panel", "Open Cell Inspector & Relations", "Inspect cell values & jump FKs"),
                    action: SearchAction::RevealSection(WorkspaceSection::Inspector),
                },
                SearchCandidate {
                    entry: PaletteEntry::new("pan-cust", "Panel", "Open Theme Studio & Font Settings", "Customize colors, fonts, rounding, gaps"),
                    action: SearchAction::RevealSection(WorkspaceSection::Customize),
                },
                SearchCandidate {
                    entry: PaletteEntry::new("pan-tool", "Panel", "Open Micro-Tools & Rhai Console", "JSON/SQL formatter, timestamp, Rhai scripting"),
                    action: SearchAction::RevealSection(WorkspaceSection::Tools),
                },
                SearchCandidate {
                    entry: PaletteEntry::new("app-upd", "Application", "Check for Updates...", "Check GitHub Releases & install updates with live progress"),
                    action: SearchAction::CheckUpdates,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("app-relnotes", "Application", "What's New / Release Notes", "View latest changelog and release highlights"),
                    action: SearchAction::OpenReleaseNotesModal,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("app-diag", "Diagnostics", "Diagnostics, Crash Logs & Bug Report", "Inspect driver errors, stack traces, and report GitHub issues"),
                    action: SearchAction::OpenDiagnosticsPanel,
                },
            ]);

            for (id,label,action) in [
                ("projects","Switch project",SearchAction::Sidebar(super::Sidebar::Projects)),
                ("packages","Browse installed and available extensions",SearchAction::Sidebar(super::Sidebar::Marketplace)),
                ("files","Browse S3 files and folders",SearchAction::Files),
                ("worksheet","Open SQL and grid together",SearchAction::Worksheet),
                ("table","Open table view",SearchAction::TableView(true)),
                ("split","Show docked panels, SQL and results",SearchAction::TableView(false)),
            ] {
                all.push(SearchCandidate {entry: PaletteEntry::new(id,"View",label,"Workspace"),action});
            }
            for (pid, pname, pdesc) in [
                ("table-workspace", "Layout: Table workspace", "Left sidebar and docked tables, SQL and tools"),
                ("datagrip-studio", "Layout: DataGrip Studio", "Explorer Left + Editor/Grid Split + Right Studio"),
                ("vscode-minimal", "Layout: VS Code Minimal", "Explorer Left + Full Editor + Bottom Results"),
                ("side-by-side", "Layout: Side-by-Side Split", "SQL Editor beside Data Grid horizontally"),
                ("dba-split", "Layout: DBA Split", "Top Editor + Bottom Grid & Inspector Split"),
            ] {
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(format!("lay-{pid}"), "Layout", pname, pdesc),
                    action: SearchAction::ApplyLayout(pid.to_string()),
                });
            }

            for t in self.extensions.themes() {
                let desc = format!(
                    "{} · {}",
                    t.situation_hint(),
                    if t.is_dark { "Dark" } else { "Light" }
                );
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(
                        format!("thm-{}", t.id),
                        "Theme",
                        format!("Theme: {}", t.name),
                        desc,
                    ),
                    action: SearchAction::SwitchTheme(t.id),
                });
            }

            for cmd in self.extensions.commands() {
                if let Some(tpl) = cmd.sql_template {
                    all.push(SearchCandidate {
                        entry: PaletteEntry::new(cmd.id, cmd.category, cmd.title, "Extension SQL template"),
                        action: SearchAction::InsertSql(tpl),
                    });
                }
            }
        }

        all.retain_best();
        all.matches
    }

    pub(super) fn execute_search_action(&mut self, action: SearchAction, window: &mut Window, cx: &mut Context<Self>) {
        self.search_task = None;
        self.search_enter_pending = false;
        self.show_search_everywhere = false;
        self.cached_search_results.clear();
        match action {
            SearchAction::Project(name) => self.select_project(name, window, cx),
            SearchAction::AssignProject(id, name) => self.assign_project(id, name, cx),
            SearchAction::OpenBucket(id) => self.open_files(id, window, cx),
            SearchAction::Sidebar(side) => self.show_sidebar(side,window,cx),
            SearchAction::Files => self.show_files(window,cx),
            SearchAction::Worksheet => self.show_worksheet(window,cx),
            SearchAction::TableView(enabled) => self.show_table(enabled,window,cx),
            SearchAction::ActivateConsoleTab(tab_id) => {
                if let Some(ix) = self.tabs.iter().position(|tab| tab.id == tab_id) {
                    self.restore_or_focus_console_tab(ix, window, cx);
                } else {
                    self.status_notice = "That tab has closed.".into();
                }
            }
            SearchAction::ActivatePanelTab(pid, tab_ix, pname) => {
                if self.main_window.window_handle() != window.window_handle()
                    && let Some(section) = WorkspaceSection::from_panel_id_name(&pname)
                {
                    self.reveal_section(section, window, cx);
                    return;
                }
                let switched = self.dock_area.update(cx, |area, cx| {
                    area.focus_tab_panel_item(pid, tab_ix, window, cx)
                        || area.focus_panel_by_name(&pname, window, cx)
                });
                if !switched {
                    self.dock_area
                        .update(cx, |area, cx| area.focus_panel_by_name(&pname, window, cx));
                }
            }
            SearchAction::OpenFile(path) => self.open_file_in_tab(path, window, cx),
            SearchAction::OpenTable(cid, schema, name) => {
                if let Some(cat) = self.catalogs.get(&cid).cloned()
                    && let Some(t) = cat.all_tables().into_iter().find(|(s,t)| *s == schema && t.name == name) {
                    self.open_table_data(cid, t.1, window, cx);
                }
            }
            SearchAction::OpenRoutine(cid, schema, name, kind) => {
                if let Some(cat) = self.catalogs.get(&cid).cloned()
                    && let Some(r) = cat.all_routines().into_iter().find(|(s,r)| *s == schema && r.name == name && r.kind == kind) {
                    self.open_routine_ddl(cid, r.1, window, cx);
                }
            }
            SearchAction::ConnectProfile(cid) => self.connect_profile(cid, false, window, cx),
            SearchAction::SwitchTheme(tid) => self.select_theme(&tid, window, cx),
            SearchAction::ApplyLayout(pid) => self.switch_layout_preset(&pid, window, cx),
            SearchAction::InsertSql(sql) => self.insert_snippet_into_active(&sql, window, cx),
            SearchAction::DockBack(sec) => self.dock_section(sec, None, window, cx),
            SearchAction::RevealSection(sec) => self.reveal_section(sec, window, cx),
            SearchAction::OpenSavedQuery(qid) => self.open_saved_query_in_tab(qid, window, cx),
            SearchAction::SaveQuery => {
                self.save_active_query(false, window, cx);
                return;
            }
            SearchAction::SaveQueryAs => {
                self.save_active_query(true, window, cx);
                return;
            }
            SearchAction::FormatSql => self.format_active_sql(window, cx),
            SearchAction::Workbench(page) => self.open_sheet(page, window, cx),
            SearchAction::RunQuery => self.run_active_query(window, cx),
            SearchAction::NewConsole => self.new_console_tab(window, cx),
            SearchAction::NewConnection => {
                self.open_connection_modal_focused(window, cx);
                return;
            }
            SearchAction::OpenDesigner => {
                self.open_table_designer_modal_focused(window, cx);
                return;
            }
            SearchAction::GenerateUuid => self.generate_uuid_tool(cx),
            SearchAction::ToggleShortcuts => {
                self.show_shortcuts_modal = !self.show_shortcuts_modal;
                if self.show_shortcuts_modal {
                    self.focus_handle.focus(window);
                } else {
                    let prev = self.previous_focus.take();
                    self.ensure_valid_workspace_focus(prev, window, cx);
                }
            }
            SearchAction::CheckUpdates => {
                self.show_updates_modal = true;
                self.focus_handle.focus(window);
                self.trigger_update_check(false, window, cx);
            }
            SearchAction::OpenReleaseNotesModal => {
                self.open_release_notes_modal(window, cx);
            }
            SearchAction::OpenDiagnosticsPanel => {
                self.tools_subtab = ToolsSubTab::Diagnostics;
                self.reveal_section(WorkspaceSection::Tools, window, cx);
            }
        }
        if !self.has_modal_open() {
            let prev = self.previous_focus.take();
            let cur_focused = window.focused(cx);
            let search_fh = self.search_input.read(cx).focus_handle(cx);
            if cur_focused.as_ref() == Some(&search_fh)
                || cur_focused
                    .as_ref()
                    .is_none_or(|fh| !self.is_focus_handle_mounted_and_active(fh, window, cx))
            {
                self.ensure_valid_workspace_focus(prev, window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn tab_in_overlay(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_close.is_some() {
            self.close_prompt_key("tab", window, cx);
        } else if self.sheet.is_some() {
            self.sheet_key(if reverse { "backtab" } else { "tab" }, window, cx);
        } else if self.connection_modal.is_some() {
            self.cycle_modal_focus(reverse, window, cx);
        }
    }

    pub(super) fn cycle_modal_focus(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        enum Target {
            Input(Entity<InputState>),
            Handle(FocusHandle),
        }
        impl Target {
            fn is_focused(&self, window: &Window, cx: &App) -> bool {
                match self {
                    Target::Input(inp) => inp.read(cx).focus_handle(cx).is_focused(window),
                    Target::Handle(h) => h.is_focused(window),
                }
            }
            fn focus(&self, window: &mut Window, cx: &mut App) {
                match self {
                    Target::Input(inp) => inp.update(cx, |s, cx| s.focus(window, cx)),
                    Target::Handle(h) => h.focus(window),
                }
            }
        }

        let targets: Vec<Target> = if self.show_search_everywhere {
            vec![Target::Input(self.search_input.clone())]
        } else if let Some(m) = &self.connection_modal {
            let input_handles: Vec<(FocusHandle, Entity<InputState>)> = vec![
                (m.uri_input.read(cx).focus_handle(cx), m.uri_input.clone()),
                (m.name_input.read(cx).focus_handle(cx), m.name_input.clone()),
                (m.db_input.read(cx).focus_handle(cx), m.db_input.clone()),
                (m.region_input.read(cx).focus_handle(cx), m.region_input.clone()),
                (m.prefix_input.read(cx).focus_handle(cx), m.prefix_input.clone()),
                (m.host_input.read(cx).focus_handle(cx), m.host_input.clone()),
                (m.port_input.read(cx).focus_handle(cx), m.port_input.clone()),
                (m.user_input.read(cx).focus_handle(cx), m.user_input.clone()),
                (m.pass_input.read(cx).focus_handle(cx), m.pass_input.clone()),
                (m.file_input.read(cx).focus_handle(cx), m.file_input.clone()),
            ];
            m.visible_focus_handles(cx)
                .into_iter()
                .map(|h| {
                    if let Some((_, inp)) = input_handles.iter().find(|(ih, _)| *ih == h) {
                        Target::Input(inp.clone())
                    } else {
                        Target::Handle(h)
                    }
                })
                .collect()
        } else if let Some(m) = &self.table_designer_modal {
            vec![
                Target::Input(m.table_name_input.clone()),
                Target::Input(m.new_col_name_input.clone()),
                Target::Input(m.new_col_type_input.clone()),
            ]
        } else {
            self.focus_handle.focus(window);
            return;
        };

        if targets.is_empty() {
            return;
        }
        let cur = targets.iter().position(|t| t.is_focused(window, cx));
        let next = match cur {
            Some(i) => {
                if reverse {
                    if i == 0 { targets.len() - 1 } else { i - 1 }
                } else {
                    (i + 1) % targets.len()
                }
            }
            None => 0,
        };
        ui_components::request_tab_autoscroll(cx);
        targets[next].focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_all_modals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_task = None;
        self.search_enter_pending = false;
        self.show_search_everywhere = false;
        self.dismiss_sheet();
        self.show_shortcuts_modal = false;
        self.show_updates_modal = false;
        self.post_update_notes_modal = None;
        self.crash_report_modal = None;
        self.connection_modal = None;
        self.save_query_modal = None;
        self.pending_close = None;
        self.table_designer_modal = None;
        self.commit_diff_modal = None;
        self.destructive_sql_modal = None;
        self.context_menu = None;
        self.show_console_info_popover = false;
        self.color_picker = None;
        self.recording_shortcut_id = None;
        self.cached_search_results = Vec::new();
        self.prune_idle_catalogs();
        self.prune_idle_tabs(cx);
        super::persistence_helpers::trim_allocator_caches();
        let prev = self.previous_focus.take();
        self.ensure_valid_workspace_focus(prev, window, cx);
        cx.notify();
    }

    pub(super) fn any_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        if self.explorer_filter.read(cx).focus_handle(cx).is_focused(window)
            || self.market_input.focus_handle(cx).is_focused(window)
            || self.project_input.focus_handle(cx).is_focused(window)
            || self.inspector_input.read(cx).focus_handle(cx).is_focused(window)
            || self.ddl_editor.read(cx).focus_handle(cx).is_focused(window)
            || self.font_filter_input.read(cx).focus_handle(cx).is_focused(window)
            || self.history_filter_input.read(cx).focus_handle(cx).is_focused(window)
            || self.plan_filter_input.read(cx).focus_handle(cx).is_focused(window)
            || self.diff_filter_input.read(cx).focus_handle(cx).is_focused(window)
            || self.ddl_filter_input.read(cx).focus_handle(cx).is_focused(window)
            || self.inspector_filter_input.read(cx).focus_handle(cx).is_focused(window)
            || self.tools_filter_input.read(cx).focus_handle(cx).is_focused(window)
            || self.customize_filter_input.read(cx).focus_handle(cx).is_focused(window)
            || self.tool_input.read(cx).focus_handle(cx).is_focused(window)
            || self.script_console_input.read(cx).focus_handle(cx).is_focused(window)
            || self.search_input.read(cx).focus_handle(cx).is_focused(window)
            || self.save_query_modal.as_ref().is_some_and(|m| {
                m.name_input.read(cx).focus_handle(cx).is_focused(window)
                    || m.folder_input.read(cx).focus_handle(cx).is_focused(window)
            })
        {
            return true;
        }
        if let Some(tab) = self.tabs.get(self.active_tab_idx)
            && tab
                .editor
                .as_ref()
                .is_some_and(|e| e.read(cx).focus_handle(cx).is_focused(window))
        {
            return true;
        }
        false
    }

    pub(super) fn trigger_find_in_focused_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tool_input.read(cx).focus_handle(cx).is_focused(window) {
            self.tool_input.update(cx, |ed, cx| ed.open_search(window, cx));
            return;
        }
        if self.script_console_input.read(cx).focus_handle(cx).is_focused(window) {
            self.script_console_input.update(cx, |ed, cx| ed.open_search(window, cx));
            return;
        }
        if self.ddl_editor.read(cx).focus_handle(cx).is_focused(window) {
            self.ddl_editor.update(cx, |ed, cx| ed.open_search(window, cx));
            return;
        }
        if self.inspector_input.read(cx).focus_handle(cx).is_focused(window) {
            self.inspector_input.update(cx, |ed, cx| ed.open_search(window, cx));
            return;
        }
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            if let Some(ed_ent) = &tab.editor
                && ed_ent.read(cx).focus_handle(cx).is_focused(window)
            {
                ed_ent.update(cx, |ed, cx| ed.open_search(window, cx));
                return;
            }
            if let Some(grid_ent) = &tab.grid
                && grid_ent.read(cx).focus_handle(cx).contains_focused(window, cx)
            {
                grid_ent.update(cx, |g, cx| g.focus_find(window, cx));
                return;
            }
        }

        let section = self.active_section(window, cx)
            .unwrap_or(WorkspaceSection::QueryEditor);
        match section {
            WorkspaceSection::Explorer => {
                if let Some(input) = self.section_focus_handle(WorkspaceSection::Explorer, cx) {
                    input.focus(window);
                }
            }
            WorkspaceSection::QueryEditor if self.catalog_visible() => {
                self.show_sidebar(super::navigation::Sidebar::Marketplace, window, cx);
            }
            WorkspaceSection::QueryEditor => {
                self.ensure_tab_hydrated(self.active_tab_idx, window, cx);
                if let Some(tab) = self.tabs.get(self.active_tab_idx)
                    && let Some(ed_ent) = &tab.editor
                {
                    ed_ent.update(cx, |ed, cx| ed.open_search(window, cx));
                }
            }
            WorkspaceSection::DataGrid => {
                self.ensure_tab_hydrated(self.active_tab_idx, window, cx);
                if let Some(tab) = self.tabs.get(self.active_tab_idx)
                    && let Some(grid_ent) = &tab.grid
                {
                    grid_ent.update(cx, |g, cx| g.focus_find(window, cx));
                }
            }
            WorkspaceSection::Plan => {
                self.plan_filter_input.update(cx, |inp, cx| inp.focus(window, cx));
            }
            WorkspaceSection::SqlDiff => {
                self.diff_filter_input.update(cx, |inp, cx| inp.focus(window, cx));
            }
            WorkspaceSection::History => {
                self.history_filter_input.update(cx, |inp, cx| inp.focus(window, cx));
            }
            WorkspaceSection::Inspector => {
                if self.inspector_json_mode {
                    self.inspector_filter_input.update(cx, |inp, cx| inp.focus(window, cx));
                } else {
                    self.inspector_input.update(cx, |ed, cx| ed.open_search(window, cx));
                }
            }
            WorkspaceSection::Ddl => {
                if self.ddl_fold_mode {
                    self.ddl_filter_input.update(cx, |inp, cx| inp.focus(window, cx));
                } else {
                    self.ddl_editor.update(cx, |ed, cx| ed.open_search(window, cx));
                }
            }
            WorkspaceSection::Files => self.find_file_text(window, cx),
            WorkspaceSection::Tools => {
                self.tools_filter_input.update(cx, |inp, cx| inp.focus(window, cx));
            }
            WorkspaceSection::Customize => {
                self.customize_filter_input.update(cx, |inp, cx| inp.focus(window, cx));
            }
        }
    }

    pub(super) fn open_connection_modal_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.capture_previous_focus(window, cx);
        let mut modal = ConnectionModalState::new(window, cx);
        modal.preserved_folder = self.prefs.active_project.clone();
        let uri_inp = modal.uri_input.clone();
        self.connection_modal = Some(modal);
        uri_inp.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub(super) fn open_table_designer_modal_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.capture_previous_focus(window, cx);
        let eng = self
            .tabs
            .get(self.active_tab_idx)
            .map(|t| t.engine.clone())
            .unwrap_or(EngineKind::PostgreSql);
        let modal = TableDesignerModalState::new(eng, window, cx);
        let tbl_inp = modal.table_name_input.clone();
        self.table_designer_modal = Some(modal);
        tbl_inp.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub(super) fn handle_workspace_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.as_str();
        let mods = ev.keystroke.modifiers;
        let cmd_or_ctrl = primary_mod_held(mods);

        if self.pending_close.is_some() {
            self.close_prompt_key(key, window, cx);
            cx.stop_propagation();
            return;
        }

        // Live shortcut recorder when user clicked a shortcut binding button
        if let Some(target_id) = self.recording_shortcut_id.clone() {
            if key == "escape" {
                self.recording_shortcut_id = None;
                self.status_notice = "Cancelled shortcut edit.".to_string();
            } else if let Some(binding) =
                canonical_from_event_with_ctrl(key, cmd_or_ctrl, mods.control, mods.shift, mods.alt)
            {
                self.keymap.set_binding(&target_id, binding.clone());
                self.recording_shortcut_id = None;
                self.sync_keymap(cx);
                self.status_notice = format!("Bound {target_id} -> {}", self.keymap.display_for(&target_id));
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }

        if shortcut_matches(cx, "select_label", &ev.keystroke) && window.select_next_label(false) {
            cx.stop_propagation();
            return;
        }

        if self.sheet.is_some() {
            // Keep text and IME input flowing through GPUI's focused editor.
            if self.active_chart().is_some_and(|(chart, _)| chart.search_focused(window, cx))
                && !matches!(key, "tab" | "up" | "down" | "escape")
            {
                return;
            }
            self.sheet_key(if key == "tab" && mods.shift { "backtab" } else { key }, window, cx);
            cx.stop_propagation();
            return;
        }
        if !self.has_modal_open() && self.activity_key(ev, window, cx) {
            cx.stop_propagation();
            return;
        }
        if !self.has_modal_open() && shortcut_matches(cx, "focus_activities", &ev.keystroke) {
            let side = match self.sidebar {
                super::Sidebar::Activity(i) if i < self.activities.len() => self.sidebar,
                _ if self.activities.is_empty() => super::Sidebar::Marketplace,
                _ => super::Sidebar::Activity(0),
            };
            self.show_sidebar(side,window,cx);
            cx.stop_propagation();
            return;
        }
        if !self.has_modal_open() && self.files_key(ev, window, cx) {
            cx.stop_propagation();
            return;
        }
        if !self.has_modal_open() && self.catalog_key(ev, window, cx) {
            cx.stop_propagation();
            return;
        }
        if !self.has_modal_open() {
            for id in ["open_projects", "open_files", "open_worksheet", "open_table_view", "focus_packages"] {
                if shortcut_matches(cx, id, &ev.keystroke) {
                    match id {
                        "open_projects" => self.show_sidebar(super::Sidebar::Projects,window,cx),
                        "open_files" => self.show_files(window,cx),
                        "open_worksheet" => self.show_worksheet(window,cx),
                        "open_table_view" => self.show_table(true,window,cx),
                        _ => self.show_sidebar(super::Sidebar::Marketplace,window,cx),
                    }
                    cx.stop_propagation();
                    return;
                }
            }
            for (id, page) in [("connection_sessions", Page::Sessions), ("marketplace", Page::Drivers), ("schema_diagram", Page::Diagram), ("keyboard_layout", Page::Keys)] {
                if shortcut_matches(cx, id, &ev.keystroke) {
                    self.open_sheet(page, window, cx);
                    cx.stop_propagation();
                    return;
                }
            }
        }
        // Strict modal focus trap & overlay keyboard containment
        if self.has_modal_open() {
            if key == "tab" {
                self.cycle_modal_focus(mods.shift, window, cx);
                cx.stop_propagation();
                return;
            }
            if shortcut_matches(cx, "cancel_or_close", &ev.keystroke) || key == "escape" {
                self.close_all_modals(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.save_query_modal.is_some() && key == "enter" {
                self.confirm_save_query_modal(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.connection_modal.is_some() {
                if mods.shift && key == "enter" {
                    self.save_connection_modal(false, window, cx);
                    cx.stop_propagation();
                    return;
                }
                let ext = self.manager.list_external_drivers();
                let mut submit_conn = false;
                let mut handled_conn = false;
                if let Some(m) = &mut self.connection_modal {
                    if cmd_or_ctrl && key == "enter" {
                        submit_conn = true;
                        handled_conn = true;
                    } else if m.engine_focus.is_focused(window) {
                        match key {
                            "left" | "up" => {
                                m.cycle_engine(-1, &ext, window, cx);
                                handled_conn = true;
                            }
                            "right" | "down" => {
                                m.cycle_engine(1, &ext, window, cx);
                                handled_conn = true;
                            }
                            _ => {}
                        }
                    } else if m.env_focus.is_focused(window) {
                        match key {
                            "left" | "up" => {
                                m.cycle_environment(-1);
                                handled_conn = true;
                            }
                            "right" | "down" => {
                                m.cycle_environment(1);
                                handled_conn = true;
                            }
                            _ => {}
                        }
                    } else if m.tls_focus.is_focused(window) {
                        match key {
                            "left" | "up" => {
                                m.cycle_tls(-1);
                                handled_conn = true;
                            }
                            "right" | "down" => {
                                m.cycle_tls(1);
                                handled_conn = true;
                            }
                            _ => {}
                        }
                    } else if m.engine != EngineKind::S3 && !m.engine.is_service() && m.ro_focus.is_focused(window) && matches!(key, "space" | " " | "enter") {
                        m.read_only = !m.read_only;
                        handled_conn = true;
                    } else if m.offline_focus.is_focused(window) && matches!(key, "enter" | "space" | " ") {
                        self.save_connection_modal(false, window, cx);
                        cx.stop_propagation();
                        return;
                    } else if m.has_process_control(cx) && m.resource_focus.is_focused(window)
                        && matches!(key, "space" | " " | "enter" | "left" | "right")
                    {
                        m.set_sqlite_isolated(match key {
                            "left" => false,
                            "right" => true,
                            _ => !m.sqlite_isolated(),
                        });
                        handled_conn = true;
                    } else if m.has_idle_control(cx) && m.resource_focus.is_focused(window)
                        && matches!(key, "left" | "up" | "right" | "down" | "space" | " ")
                    {
                        m.cycle_idle(if matches!(key, "left" | "up") { -1 } else { 1 });
                        handled_conn = true;
                    } else if key == "enter" {
                        if m.uri_input.read(cx).focus_handle(cx).is_focused(window) {
                            m.apply_uri(window, cx);
                            handled_conn = true;
                        } else {
                            submit_conn = true;
                            handled_conn = true;
                        }
                    }
                }
                if submit_conn {
                    self.save_connection_modal(true, window, cx);
                    cx.stop_propagation();
                    return;
                }
                if handled_conn {
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
            }
            if let Some(m) = &mut self.table_designer_modal {
                if cmd_or_ctrl && key == "enter" {
                    let ddl = m.preview_ddl(cx);
                    self.table_designer_modal = None;
                    self.insert_snippet_into_active(&ddl, window, cx);
                    cx.stop_propagation();
                    return;
                }
                if key == "enter"
                    && (m.new_col_name_input.read(cx).focus_handle(cx).is_focused(window)
                        || m.new_col_type_input.read(cx).focus_handle(cx).is_focused(window))
                {
                    m.add_column(window, cx);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
            }
            if let Some(stmts) = self.commit_diff_modal.clone() && key == "enter" {
                self.execute_commit_statements(stmts, window, cx);
                cx.stop_propagation();
                return;
            }
            if self.show_search_everywhere {
                match key {
                    "down" => {
                        let count = self.cached_search_results.len();
                        if count > 0 {
                            self.search_selected_idx = (self.search_selected_idx + 1).min(count - 1);
                            self.search_scroll.scroll_to_item(self.search_selected_idx);
                            cx.notify();
                        }
                        cx.stop_propagation();
                        return;
                    }
                    "up" => {
                        self.search_selected_idx = self.search_selected_idx.saturating_sub(1);
                        self.search_scroll.scroll_to_item(self.search_selected_idx);
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                    "tab" => {
                        let reverse = ev.keystroke.modifiers.shift;
                        let next_mode = match (self.search_mode, reverse) {
                            (SearchMode::Everything, false) => SearchMode::QuickOpen,
                            (SearchMode::QuickOpen, false) => SearchMode::ConsoleTabs,
                            (SearchMode::ConsoleTabs, false) => SearchMode::PanelTabs,
                            (SearchMode::PanelTabs, false) => SearchMode::Everything,
                            (SearchMode::Everything, true) => SearchMode::PanelTabs,
                            (SearchMode::PanelTabs, true) => SearchMode::ConsoleTabs,
                            (SearchMode::ConsoleTabs, true) => SearchMode::QuickOpen,
                            (SearchMode::QuickOpen, true) => SearchMode::Everything,
                        };
                        self.open_search_with_mode(next_mode, window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    "enter" => {
                        if self.search_task.is_some() {
                            self.search_enter_pending = true;
                        } else if let Some(item) = self.cached_search_results.get(self.search_selected_idx).cloned() {
                            self.execute_search_action(item.action, window, cx);
                        }
                        cx.stop_propagation();
                        return;
                    }
                    _ => {}
                }
                let toggled_mode = if shortcut_matches(cx, "quick_open", &ev.keystroke) {
                    Some(SearchMode::QuickOpen)
                } else if shortcut_matches(cx, "search_panel_tabs", &ev.keystroke) {
                    Some(SearchMode::PanelTabs)
                } else if shortcut_matches(cx, "search_everywhere", &ev.keystroke) {
                    Some(SearchMode::Everything)
                } else {
                    None
                };
                if let Some(mode) = toggled_mode {
                    if self.search_mode == mode {
                        self.close_all_modals(window, cx);
                    } else {
                        self.open_search_with_mode(mode, window, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
            }
            // Swallow non-input workspace shortcuts while a modal is active.
            return;
        }

        if shortcut_matches(cx, "cancel_or_close", &ev.keystroke) || key == "escape" {
            if self.color_picker.is_some() {
                self.color_picker = None;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.context_menu.is_some() {
                self.context_menu = None;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if let Some(tab) = self.tabs.get(self.active_tab_idx)
                && !self.any_text_input_focused(window, cx)
                && let Some(grid) = &tab.grid
            {
                grid.update(cx, |g, cx| g.cancel_inline_edit(window, cx));
                cx.notify();
                cx.stop_propagation();
                return;
            }
        }

        if shortcut_matches(cx, "grid_undo", &ev.keystroke)
            && !self.any_text_input_focused(window, cx)
            && let Some(tab) = self.tabs.get(self.active_tab_idx)
            && let Some(grid) = &tab.grid
        {
            grid.update(cx, |g, cx| g.undo_staged(cx));
            cx.stop_propagation();
            return;
        }

        let opt_arrow_panel = !cmd_or_ctrl && !mods.shift && !mods.control && mods.alt
            && !self.any_text_input_focused(window, cx);
        if shortcut_matches(cx, "focus_panel_left", &ev.keystroke) {
            self.focus_main_dock(window, cx, |d, w, cx| d.focus_panel_in_direction(Placement::Left, w, cx));
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_panel_right", &ev.keystroke) {
            self.focus_main_dock(window, cx, |d, w, cx| d.focus_panel_in_direction(Placement::Right, w, cx));
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_panel_up", &ev.keystroke) {
            self.focus_main_dock(window, cx, |d, w, cx| d.focus_panel_in_direction(Placement::Top, w, cx));
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_panel_down", &ev.keystroke) {
            self.focus_main_dock(window, cx, |d, w, cx| d.focus_panel_in_direction(Placement::Bottom, w, cx));
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "toggle_panel_window", &ev.keystroke) {
            self.toggle_panel_window(window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_next_panel", &ev.keystroke)
            || (key == "f6" && !mods.shift && !cmd_or_ctrl && !mods.alt)
            || (opt_arrow_panel && key == "down")
        {
            self.focus_main_dock(window, cx, |d, w, cx| d.focus_next_panel(false, w, cx));
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_prev_panel", &ev.keystroke)
            || (key == "f6" && mods.shift && !cmd_or_ctrl && !mods.alt)
            || (opt_arrow_panel && key == "up")
        {
            self.focus_main_dock(window, cx, |d, w, cx| d.focus_next_panel(true, w, cx));
            cx.stop_propagation();
            return;
        }

        if shortcut_matches(cx, "find_in_tab", &ev.keystroke) {
            self.trigger_find_in_focused_panel(window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "quick_open", &ev.keystroke) {
            self.open_search_with_mode(SearchMode::QuickOpen, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "search_panel_tabs", &ev.keystroke) {
            self.open_search_with_mode(SearchMode::PanelTabs, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "save_query_as", &ev.keystroke) {
            self.save_active_query(true, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "save_query", &ev.keystroke) {
            self.save_active_query(false, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "search_everywhere", &ev.keystroke) {
            self.open_search_with_mode(SearchMode::Everything, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "run_all_query", &ev.keystroke) {
            self.run_active_query_mode(true, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "run_query", &ev.keystroke) {
            self.run_active_query(window, cx);
            cx.stop_propagation();
            return;
        }
        if !self.has_modal_open()
            && let Some(action) = ["toggle_comment", "duplicate_line", "move_line_up", "move_line_down"]
                .into_iter().find(|action| shortcut_matches(cx, action, &ev.keystroke))
        {
            self.edit_active_lines(action, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "refresh_catalog", &ev.keystroke) && !self.has_modal_open() {
            self.refresh_active_catalog(window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "explain_query", &ev.keystroke) {
            self.explain_active_query(window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "format_sql", &ev.keystroke) {
            self.format_active_sql(window, cx);
            cx.stop_propagation();
            return;
        }
        for (binding, edge, section) in [
            ("toggle_left_dock", DockPlacement::Left, WorkspaceSection::Explorer),
            ("toggle_bottom_dock", DockPlacement::Bottom, WorkspaceSection::DataGrid),
            ("toggle_right_dock", DockPlacement::Right, WorkspaceSection::Inspector),
        ] {
            if shortcut_matches(cx, binding, &ev.keystroke) {
                self.toggle_tool_window(edge, section, window, cx);
                cx.stop_propagation();
                return;
            }
        }
        if shortcut_matches(cx, "focus_sql_editor", &ev.keystroke) {
            self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
            self.ensure_tab_hydrated(self.active_tab_idx, window, cx);
            if let Some(tab) = self.tabs.get(self.active_tab_idx)
                && let Some(ed) = &tab.editor
            {
                ed.update(cx, |ed, cx| ed.focus(window, cx));
            }
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_data_grid", &ev.keystroke) {
            self.reveal_section(WorkspaceSection::DataGrid, window, cx);
            self.ensure_tab_hydrated(self.active_tab_idx, window, cx);
            if let Some(tab) = self.tabs.get(self.active_tab_idx)
                && let Some(grid) = &tab.grid
            {
                grid.update(cx, |g, inner_cx| g.focus_handle(inner_cx).focus(window));
            }
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_explorer", &ev.keystroke) {
            self.show_sidebar(super::navigation::Sidebar::Explorer, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "open_theme_studio", &ev.keystroke) {
            self.reveal_section(WorkspaceSection::Customize, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "open_connection_modal", &ev.keystroke) {
            self.open_connection_modal_focused(window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "open_tools_drawer", &ev.keystroke) {
            self.reveal_section(WorkspaceSection::Tools, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "new_query_tab", &ev.keystroke) {
            self.new_console_tab(window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "close_active_tab", &ev.keystroke) {
            self.close_active_view(window, cx);
            cx.stop_propagation();
            return;
        }
        // Standard Ctrl+Tab, Mod+Alt+Left/Right, & Option+Left/Right tab switching in focused panel
        let ctrl_tab = mods.control && !mods.platform && !mods.alt && key == "tab";
        let opt_tab = !cmd_or_ctrl && !mods.shift && !mods.control && mods.alt && (key == "left" || key == "right")
            && !self.any_text_input_focused(window, cx);
        if ctrl_tab
            || opt_tab
            || shortcut_matches(cx, "next_tab", &ev.keystroke)
            || shortcut_matches(cx, "prev_tab", &ev.keystroke)
        {
            let reverse = (ctrl_tab && mods.shift)
                || (opt_tab && key == "left")
                || shortcut_matches(cx, "prev_tab", &ev.keystroke);
            // The document bar is the visible tab list inside SQL and Table.
            // Cycling their hidden dock siblings would leave the previous SQL active.
            let documents = matches!(
                self.active_section(window, cx),
                Some(WorkspaceSection::QueryEditor | WorkspaceSection::DataGrid)
            );
            let dock_switched = !documents && self.main_window.window_handle() == window.window_handle() && self.dock_area
                .update(cx, |dock, cx| dock.switch_tab_in_focused_panel(reverse, window, cx))
                .is_some_and(|count| count > 1);
            if !dock_switched
                && let Some(ix) = adjacent_tab(self.active_tab_idx, self.tabs.len(), reverse, |i| !self.tabs[i].minimized)
            {
                self.restore_or_focus_console_tab(ix, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if cmd_or_ctrl
            && !mods.shift
            && !mods.alt
            && let Ok(digit) = key.parse::<usize>()
            && (1..=9).contains(&digit)
        {
            let ix = digit - 1;
            let switched = self.main_window.window_handle() == window.window_handle() && self
                .dock_area
                .update(cx, |d, cx| d.select_tab_in_focused_panel(ix, window, cx));
            if !switched && ix < self.tabs.len() {
                self.restore_or_focus_console_tab(ix, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "shortcuts_help", &ev.keystroke) || shortcut_matches(cx,"focus_inspector",&ev.keystroke) {
            if shortcut_matches(cx,"focus_inspector",&ev.keystroke) {
                self.reveal_section(WorkspaceSection::Inspector, window, cx);
            } else {
                self.show_shortcuts_modal = !self.show_shortcuts_modal;
                if self.show_shortcuts_modal {
                    self.capture_previous_focus(window, cx);
                    self.focus_handle.focus(window);
                } else {
                    let prev = self.previous_focus.take();
                    self.ensure_valid_workspace_focus(prev, window, cx);
                }
                cx.notify();
            }
            cx.stop_propagation();
        }
    }

}
