use gpui::{App, AppContext, Context, Entity, Focusable, Window};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use uuid::Uuid;
use database_domain::{
    EngineKind, EnvironmentTag,
    ForeignKeyInfo, RoutineInfo, TableInfo, TableRef, Value, format_sql_pretty, routine_template, synthesize_table_ddl,
    validate_query_syntax,
};
use database_drivers::{ObjectKind, extract_first_statement, extract_statement_at_cursor, split_sql_statements};
use extension_runtime::UiPreferences;
use ui_components::input::{InputEvent, InputState, TabSize};

use crate::code_completion_provider::KoshCompletionProvider;
use crate::data_grid::relation_navigation::{
    build_mongodb_relation_query, infer_logical_foreign_keys,
};
use crate::data_grid::{DataGridEvent, DataGridView, GridMetricsConfig, TableView};
use crate::crash_diagnostics::record_diag_error;
use crate::toast_notifications::{
    ActionToast, ToastLevel, push_action_toast, push_simple_toast,
};
use crate::dock_panel_host::WorkspaceSection;
use crate::saved_query_library::{
    AutoFormatMode, SavedQuery, auto_format_text,
    suggest_query_name,
};
use crate::theme_and_preferences_bridge::{
    ResolvedKoshTheme, adaptive_control_size, scaled_px,
};


use super::persistence_helpers::*;
use super::state::*;

use super::KoshWorkspace;

fn table_definition(engine: &EngineKind, table: &TableInfo) -> String {
    if *engine == EngineKind::S3 {
        return "-- S3 objects have no SQL definition. Use LIST [prefix] or GET <full key>.".into();
    }
    if engine.is_service() {
        return format!("Read-only resource. Run LIST {} to view its items.", table.name);
    }
    synthesize_table_ddl(engine, table)
}

// The editor opens with an executable first page. Unlike the grid it needs no
// extra row to detect the next page.
pub(super) fn table_editor_query(
    engine: &EngineKind,
    schema: Option<&str>,
    table: &str,
    rows: usize,
) -> String {
    match engine {
        EngineKind::MongoDb => {
            let name = serde_json::json!(table);
            format!("{{\n  \"find\": {name},\n  \"filter\": {{}},\n  \"limit\": {rows}\n}}")
        }
        EngineKind::S3 => "LIST".into(),
        e if e.is_service() => format!("LIST {table}"),
        EngineKind::Redis | EngineKind::Valkey => format!("SCAN 0 MATCH {table} COUNT {rows}"),
        _ => bounded_table_sql(engine, schema, table, None, rows),
    }
}

fn bounded_table_sql(
    engine: &EngineKind,
    schema: Option<&str>,
    table: &str,
    predicate: Option<String>,
    rows: usize,
) -> String {
    let target = engine.quote_table_ref(schema, table);
    let filter = predicate.map(|p| format!(" WHERE {p}")).unwrap_or_default();
    if *engine == EngineKind::SqlServer {
        format!("SELECT TOP ({rows}) * FROM {target}{filter};")
    } else {
        format!("SELECT * FROM {target}{filter} LIMIT {rows};")
    }
}

// Manual queries can contain joins, expressions, filters or an explicit order.
// An inferred table name is never enough to reconstruct their next page.
fn finish_console_preview(result: &mut database_domain::QueryResult) {
    if std::mem::take(&mut result.has_more) {
        result.warnings.push(format!(
            "Showing the first {} rows. Narrow the query or adjust the row limit.",
            result.grid.row_count
        ));
    }
}

impl KoshWorkspace {
    pub(super) fn grid_metrics_from(
        theme: &ResolvedKoshTheme,
        prefs: &UiPreferences,
    ) -> GridMetricsConfig {
        GridMetricsConfig {
            theme: theme.clone(),
            row_height: prefs.grid_row_height,
            header_height: f32::from(scaled_px(38.0, prefs)),
            show_null_badges: prefs.show_null_badges,
            pin_serial_column: prefs.pin_serial_column,
            show_column_types: prefs.show_column_types,
            control_size: adaptive_control_size(prefs),
            type_styles: prefs.grid_type_styles.clone(),
            default_view_mode: prefs.default_grid_view_mode.clone(),
            default_transposed: prefs.default_grid_transposed,
            show_where_bar: prefs.show_where_bar,
            progressive_page_size: prefs.progressive_page_size,
            toolbar_label_mode: prefs.toolbar_label_mode.clone(),
            table_preset: prefs.grid_table_preset.clone(),
            grid_lines_mode: prefs.grid_lines_mode.clone(),
            zebra_striping: prefs.grid_zebra_striping,
            null_display: prefs.grid_null_display.clone(),
            bool_style: prefs.grid_bool_style.clone(),
            active_cell_outline: prefs.grid_active_cell_outline,
            pinned_data_cols: prefs.pinned_data_cols.min(6),
            transposed_field_width: prefs.transposed_field_width.clamp(120.0, 520.0),
            transposed_record_width: prefs.transposed_record_width.clamp(100.0, 640.0),
            transposed_row_height: prefs.transposed_row_height.clamp(22.0, 96.0),
        }
    }

    pub(super) fn format_context_label(
        &self,
        conn_id: Option<Uuid>,
        db_name: Option<&str>,
        table: Option<(&Option<String>, &str)>,
    ) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        if let Some(cid) = conn_id
            && let Some(p) = self.profiles.iter().find(|p| p.id == cid)
        {
            parts.push(p.name.clone());
        }
        if let Some(db) = db_name
            && !db.trim().is_empty()
        {
            parts.push(db.to_string());
        }
        if let Some((schema, name)) = table {
            let tbl = match schema {
                Some(s) if !s.trim().is_empty() && Some(s.as_str()) != db_name => {
                    format!("{s}.{name}")
                }
                _ => name.to_string(),
            };
            parts.push(tbl);
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" · "))
        }
    }

    pub(super) fn sync_active_tab_grid_context(&mut self, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            return;
        }
        for ix in 0..self.tabs.len() {
            let cid = self.tabs[ix].connection_id;
            let db = self.tabs[ix].database_name.clone().or_else(|| {
                cid.and_then(|id| {
                    self.manager
                        .get_session(id)
                        .and_then(|s| s.active_database())
                        .or_else(|| {
                            self.profiles
                                .iter()
                                .find(|p| p.id == id)
                                .map(|p| p.database.clone())
                        })
                })
            });
            let tbl = self.tabs[ix]
                .table_context
                .as_ref()
                .map(|(_, sc, tn)| (sc.clone(), tn.clone()));
            let label = self.format_context_label(
                cid,
                db.as_deref(),
                tbl.as_ref().map(|(sc, tn)| (sc, tn.as_str())),
            );
            if let Some(grid) = &self.tabs[ix].grid {
                grid.update(cx, |g, cx| g.set_context_label(label, cx));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_tab(
        title: impl Into<String>,
        connection_id: Option<Uuid>,
        engine: EngineKind,
        initial_sql: &str,
        theme: &ResolvedKoshTheme,
        prefs: &UiPreferences,
        completion_provider: &Rc<KoshCompletionProvider>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> QueryTab {
        let mut tab = QueryTab::unloaded(
            Uuid::new_v4(), title.into(), connection_id, engine, initial_sql.to_owned(),
        );
        Self::hydrate_tab(&mut tab, theme, prefs, completion_provider, window, cx);
        tab
    }

    #[allow(clippy::too_many_arguments)]
    fn create_tab_entities(
        tab_id: Uuid,
        engine: &EngineKind,
        sql_text: &str,
        theme: &ResolvedKoshTheme,
        prefs: &UiPreferences,
        completion_provider: &Rc<KoshCompletionProvider>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Entity<DataGridView>, Vec<gpui::Subscription>) {
        let lang = match engine.query_language() {
            database_domain::QueryLanguage::Sql => "sql",
            database_domain::QueryLanguage::MongoJson => "json",
            database_domain::QueryLanguage::RedisCommand | database_domain::QueryLanguage::S3 | database_domain::QueryLanguage::Service => "plaintext",
        };
        let editor = cx.new(|cx| {
            let mut state = InputState::new(window, cx)
                .code_editor(lang)
                .line_number(prefs.show_line_numbers)
                .searchable(true)
                .tab_size(TabSize {
                    tab_size: 4,
                    hard_tabs: false,
                })
                .default_value(sql_text.to_string());
            state.lsp.completion_provider = Some(completion_provider.clone());
            state
        });

        let metrics = Self::grid_metrics_from(theme, prefs);
        let grid = cx.new(|cx| DataGridView::new(engine.clone(), metrics, window, cx));

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(&editor, window, move |this, ed, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::Change => {
                    let text = ed.read(cx).value();
                    let mut should_save = false;
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id)
                        && tab.lazy_sql.is_none()
                    {
                        let diag = validate_query_syntax(&tab.engine, text.as_str());
                        tab.diagnostic = diag.summary;
                        tab.diagnostic_ok = diag.valid;
                        tab.dirty = text.as_str() != tab.saved_snapshot.text();
                        should_save = true;
                    }
                    if should_save {
                        this.schedule_console_save(window, cx);
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { secondary: true } => {
                    this.run_active_query(window, cx);
                }
                _ => {}
            }
        }));

        subs.push(cx.subscribe_in(&grid, window, move |this, _, ev: &DataGridEvent, window, cx| {
            match ev {
                DataGridEvent::InspectCell {
                    coord,
                    column_name,
                    data_type,
                    value,
                    explicit,
                } => {
                    let inspector_active = this
                        .dock_area
                        .read(cx)
                        .is_panel_active_and_open(WorkspaceSection::Inspector.panel_id_name(), cx);
                    if *explicit || !this.prefs.link_active_panels_only || inspector_active {
                        this.apply_cell_to_inspector(
                            *coord,
                            column_name.clone(),
                            data_type.clone(),
                            value.clone(),
                            window,
                            cx,
                        );
                    }
                    if *explicit || this.prefs.auto_reveal_inspector_on_click {
                        this.reveal_section_preserving_focus(WorkspaceSection::Inspector, window, cx);
                    }
                    cx.notify();
                }
                DataGridEvent::CommitSql(stmts) => {
                    this.commit_diff_modal = this.tabs.get(this.active_tab_idx)
                        .filter(|tab| tab.id == tab_id)
                        .map(|tab| GridCommit::new(tab, stmts.clone()));
                    cx.notify();
                }
                DataGridEvent::StatusNotice(msg) => {
                    this.status_notice = msg.clone();
                    cx.notify();
                }
                DataGridEvent::NavigateForeignKey { fk, value } => {
                    this.navigate_foreign_key(fk.clone(), value.clone(), window, cx);
                }
                DataGridEvent::NavigateForeignKeyValues { fk, values } => {
                    let label = if values.len() == 1 {
                        format!("{}={}", fk.ref_table, values[0].display_inline(18))
                    } else {
                        format!("{} ({} matches)", fk.ref_table, values.len())
                    };
                    this.navigate_to_table_with_values(
                        None,
                        fk.ref_schema.clone(),
                        fk.ref_table.clone(),
                        fk.ref_column.clone(),
                        values.clone(),
                        Some(label),
                        window,
                        cx,
                    );
                }
                DataGridEvent::PreviewS3Object(key) => {
                    let Some(conn_id) = this.tabs.get(this.active_tab_idx)
                        .filter(|tab| tab.id == tab_id && tab.engine == EngineKind::S3)
                        .and_then(|tab| tab.connection_id)
                        .filter(|id| this.profiles.iter().any(|p| p.id == *id && p.engine == EngineKind::S3))
                    else { return };
                    let query = format!("GET {}", serde_json::json!(key));
                    let title = key.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or("Object preview");
                    let tab = Self::build_tab(
                        title, Some(conn_id), EngineKind::S3, &query, &this.theme, &this.prefs,
                        &this.completion_provider, window, cx,
                    );
                    let id = tab.id;
                    this.tabs.push(tab);
                    this.activate_console_tab(this.tabs.len() - 1, true, window, cx);
                    this.execute_sql_confirmed(id, conn_id, query, false, window, cx);
                }
                DataGridEvent::OpenTableSql => {
                    if this.tabs.get(this.active_tab_idx).is_some_and(|tab| tab.id == tab_id) {
                        this.show_table(false, window, cx);
                    }
                }
                DataGridEvent::RefreshRequested => {
                    if let Some(tab) = this.tabs.iter().find(|t| t.id == tab_id)
                        && tab.table_context.is_some()
                    {
                        let clause = tab.active_table_where.clone().unwrap_or_default();
                        this.apply_table_request(tab_id, clause, tab.view.clone(), window, cx);
                    } else {
                        this.run_active_query(window, cx);
                    }
                }
                DataGridEvent::TableMode(pages) => {
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.view.pages = *pages;
                        this.schedule_console_save(window,cx);
                    }
                }
                DataGridEvent::TableRequested(view) => {
                    if let Some(tab) = this.tabs.iter().find(|t| t.id == tab_id) {
                        let clause = tab.active_table_where.clone().unwrap_or_default();
                        this.apply_table_request(tab_id, clause, view.clone(), window, cx);
                    }
                }
                DataGridEvent::PageRequested(delta) => {
                    let Some(tab) = this.tabs.iter().find(|t| t.id == tab_id && t.table_context.is_some()) else { return };
                    let Some(grid) = tab.grid.as_ref() else { return };
                    let result = grid.read(cx).result();
                    let mut view = tab.view.clone();
                    if !view.navigate(&tab.engine, *delta, result, this.prefs.progressive_page_size) {
                        return;
                    }
                    let clause = tab.active_table_where.clone().unwrap_or_default();
                    this.apply_table_request(tab_id, clause, view, window, cx);
                }
                DataGridEvent::WhereSubmitted(clause) => {
                    this.apply_table_where_filter(tab_id, clause.clone(), window, cx);
                }
                DataGridEvent::LoadMoreRequested => {
                    this.load_next_table_page(tab_id, window, cx);
                }
                DataGridEvent::TransposedChanged(tr) => {
                    this.status_notice = if *tr {
                        "Transposed grid: columns vertical, records horizontal.".to_string()
                    } else {
                        "Restored standard table grid view.".to_string()
                    };
                    cx.notify();
                }
                DataGridEvent::PinSerialChanged(pinned) => {
                    this.prefs.pin_serial_column = *pinned;
                    this.status_notice = if *pinned {
                        "Pinned Sl. No. (#) column to left edge.".to_string()
                    } else {
                        "Unpinned Sl. No. (#) column (scrolls with grid).".to_string()
                    };
                    this.apply_preferences(cx);
                }
                DataGridEvent::ShowColumnTypesChanged(show) => {
                    this.prefs.show_column_types = *show;
                    this.status_notice = if *show {
                        "Showing column data types in Data Grid headers.".to_string()
                    } else {
                        "Hid column data types from Data Grid headers.".to_string()
                    };
                    this.apply_preferences(cx);
                }
                DataGridEvent::OpenTypeStyleConfig => {
                    this.customize_tab = CustomizeTab::DataGrid;
                    this.reveal_section(WorkspaceSection::Customize, window, cx);
                    cx.notify();
                }
                DataGridEvent::TransposedMetricsChanged {
                    field_width,
                    record_width,
                    row_height,
                } => {
                    let fw = field_width.clamp(120.0, 520.0);
                    let rw = record_width.clamp(100.0, 640.0);
                    let rh = row_height.clamp(22.0, 96.0);
                    this.prefs.transposed_field_width = fw;
                    this.prefs.transposed_record_width = rw;
                    this.prefs.transposed_row_height = rh;
                    this.transposed_field_width_slider
                        .update(cx, |s, cx| s.set_value(fw, window, cx));
                    this.transposed_record_width_slider
                        .update(cx, |s, cx| s.set_value(rw, window, cx));
                    this.transposed_row_height_slider
                        .update(cx, |s, cx| s.set_value(rh, window, cx));
                    this.status_notice = format!(
                        "Transposed grid size: field {} px · record {} px · row {} px",
                        fw.round() as i32,
                        rw.round() as i32,
                        rh.round() as i32
                    );
                    this.apply_preferences(cx);
                }
                DataGridEvent::PinColumnsChanged(n) => {
                    this.prefs.pinned_data_cols = (*n).min(6);
                    this.status_notice = if *n == 0 {
                        "Unpinned data columns.".to_string()
                    } else {
                        format!("Frozen first {} data column(s).", n)
                    };
                    this.apply_preferences(cx);
                }
                DataGridEvent::TablePresetChanged(preset) => {
                    this.prefs.apply_table_preset(preset);
                    this.status_notice = format!("Applied grid preset: {preset}");
                    this.apply_preferences(cx);
                }
            }
        }));

        (editor, grid, subs)
    }

    pub(super) fn hydrate_tab(
        tab: &mut QueryTab,
        theme: &ResolvedKoshTheme,
        prefs: &UiPreferences,
        completion_provider: &Rc<KoshCompletionProvider>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tab.editor.is_some() && tab.grid.is_some() {
            return;
        }
        tab.saved_snapshot.expand();
        let saved = tab.saved_snapshot.text();
        let draft = tab.lazy_sql.as_ref().map(|text| text.text());
        let sql = draft.as_deref().unwrap_or(&saved);
        let (editor, grid, subs) = Self::create_tab_entities(
            tab.id, &tab.engine, sql, theme, prefs, completion_provider, window, cx,
        );
        if tab.table_context.is_some() {
            grid.update(cx, |g,cx| g.set_table_view(Some(tab.view.clone()),cx));
        }
        if let Some(filter) = tab.active_table_where.as_deref() {
            grid.update(cx, |g, cx| g.set_where_clause(filter, window, cx));
        }
        let diag = validate_query_syntax(&tab.engine, sql);
        tab.diagnostic = diag.summary;
        tab.diagnostic_ok = diag.valid;
        tab.dirty = sql != saved;
        tab.editor = Some(editor);
        tab.grid = Some(grid);
        tab._subs = subs;
        tab.lazy_sql = None;
    }

    pub(super) fn ensure_tab_hydrated(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.tabs.get_mut(ix) {
            Self::hydrate_tab(
                tab, &self.theme, &self.prefs, &self.completion_provider, window, cx,
            );
        }
    }

    pub(super) fn prune_idle_tabs(&mut self, cx: &mut App) {
        const MAX_HYDRATED_BG_TABS: usize = 2;
        let mut hydrated_bg: Vec<(usize, u64)> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|&(ix, t)| {
                ix != self.active_tab_idx
                    && (t.editor.is_some() || t.grid.is_some())
                    && !t.dirty
                    && !self.loading_tabs.contains(&t.id)
                    && !self.paging_tabs.contains(&t.id)
                    && t.grid
                        .as_ref()
                        .is_none_or(|g| g.read(cx).staged_change_count() == 0)
            })
            .map(|(ix, t)| (ix, t.last_used_seq))
            .collect();
        if hydrated_bg.len() <= MAX_HYDRATED_BG_TABS {
            return;
        }
        hydrated_bg.sort_by_key(|&(_, seq)| seq);
        let to_evict = hydrated_bg.len() - MAX_HYDRATED_BG_TABS;
        let mut compacted = false;
        for (ix, _) in hydrated_bg.into_iter().take(to_evict) {
            if let Some(tab) = self.tabs.get_mut(ix) {
                // Keep a changed editor alive even if its change event is still queued.
                if let Some(editor) = &tab.editor
                    && editor.read(cx).value().as_str() != tab.saved_snapshot.text()
                {
                    tab.dirty = true;
                    continue;
                }
                tab.editor = None;
                tab.saved_snapshot.compact();
                tab.grid = None;
                tab._subs.clear();
                tab.diagnostic = "Open the tab to resume".to_string();
                compacted = true;
            }
        }
        if compacted {
            trim_allocator_caches();
        }
    }

    pub(super) fn fks_for_result(&self, conn_id: Uuid, res: &database_domain::QueryResult) -> Vec<ForeignKeyInfo> {
        let Some(cat) = self.catalogs.get(&conn_id) else {
            return Vec::new();
        };
        let engine = self
            .manager
            .get_session(conn_id)
            .map(|s| s.engine().clone())
            .or_else(|| {
                self.profiles
                    .iter()
                    .find(|p| p.id == conn_id)
                    .map(|p| p.engine.clone())
            })
            .unwrap_or(EngineKind::Sqlite);
        let fallback_src = self
            .active_table_context
            .as_ref()
            .filter(|(cid, _, _)| *cid == conn_id)
            .map(|(_, schema, name)| TableRef {
                schema: schema.clone(),
                name: name.clone(),
            });
        let src = res.source_table.as_ref().or(fallback_src.as_ref());
        infer_logical_foreign_keys(cat, &engine, src, &res.columns)
    }

    pub(super) fn navigate_foreign_key(
        &mut self,
        fk: ForeignKeyInfo,
        value: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = format!("{}={}", fk.ref_table, value.display_inline(18));
        self.navigate_to_table_with_values(
            None,
            fk.ref_schema,
            fk.ref_table,
            fk.ref_column,
            vec![value],
            Some(label),
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn navigate_to_table_with_values(
        &mut self,
        explicit_conn_id: Option<Uuid>,
        target_schema: Option<String>,
        target_table: String,
        filter_col: String,
        values: Vec<Value>,
        custom_title: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conn_id) = explicit_conn_id
            .or_else(|| self.tabs.get(self.active_tab_idx).and_then(|t| t.connection_id))
            .or(self.active_connection_id)
        else {
            return;
        };
        let Some(session) = self.manager.get_session(conn_id) else {
            return;
        };

        let engine = session.engine().clone();
        let limit = self.prefs.page_size;
        let sql = if engine == EngineKind::MongoDb {
            build_mongodb_relation_query(&target_table, &filter_col, &values, limit)
        } else {
            let ref_col = engine.quote_identifier(&filter_col);
            bounded_table_sql(
                &engine,
                target_schema.as_deref(),
                &target_table,
                build_fk_where_clause(&ref_col, &values),
                limit,
            )
        };

        let title = custom_title.unwrap_or_else(|| {
            if values.len() == 1 {
                format!("{target_table}={}", values[0].display_inline(16))
            } else if values.len() > 1 {
                format!("{target_table} ({} matches)", values.len())
            } else {
                target_table.clone()
            }
        });

        let mut new_tab = Self::build_tab(
            title,
            Some(conn_id),
            engine.clone(),
            &sql,
            &self.theme,
            &self.prefs,
            &self.completion_provider,
            window,
            cx,
        );
        new_tab.table_context = Some((conn_id, target_schema, target_table.clone()));
        self.tabs.push(new_tab);
        let ix = self.tabs.len() - 1;
        self.activate_console_tab(ix, true, window, cx);
        self.status_notice = format!("Navigating relation -> {target_table}.{filter_col}");
        self.run_active_query(window, cx);
    }

    // A global shortcut on a package or file must never run the last SQL document.
    fn query_target_available(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let active = self.dock_area.read(cx).active_panel_name(window, cx);
        let files = active.as_deref() == Some(WorkspaceSection::Files.panel_id_name());
        let worksheet_focused = self.worksheet() && self.tabs.get(self.active_tab_idx)
            .and_then(|t| t.editor.as_ref())
            .is_some_and(|ed| ed.focus_handle(cx).is_focused(window));
        if files || (self.catalog_visible() && !worksheet_focused) || self.market_input.focus_handle(cx).is_focused(window) {
            self.status_notice = "Focus a SQL document before running this command.".into();
            cx.notify();
            return false;
        }
        true
    }

    pub(super) fn run_active_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_active_query_mode(false, window, cx);
    }

    pub(super) fn run_active_query_mode(
        &mut self,
        run_entire_script: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A focused, visible grid can refresh its own table even when the
        // catalog occupies the SQL panel. Never execute a hidden editor.
        if self.browsing() && self.catalog_visible()
            && self.dock_area.read(cx).is_panel_active_and_open(WorkspaceSection::DataGrid.panel_id_name(), cx)
            && self.tabs.get(self.active_tab_idx).and_then(|t| t.grid.as_ref())
                .is_some_and(|g| g.read(cx).focus_handle(cx).is_focused(window))
        {
            self.refresh_table_view(window, cx);
            return;
        }
        if !self.query_target_available(window, cx) {
            return;
        }
        if self.browsing()
            && self.dock_area.read(cx).is_panel_active_and_open(WorkspaceSection::DataGrid.panel_id_name(), cx)
            && !self.tabs[self.active_tab_idx].editor.as_ref().is_some_and(|e| e.focus_handle(cx).is_focused(window))
        {
            self.refresh_table_view(window, cx);
        } else {
            self.run_editor_query(run_entire_script, window, cx);
        }
    }

    pub(super) fn refresh_table_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            let filter = tab.active_table_where.clone().unwrap_or_default();
            self.apply_table_request(tab.id, filter, tab.view.clone(), window, cx);
        }
    }

    // A sample without an explicit target must not inherit a different
    // command language from the previously active connection.
    fn editor_connection(&self) -> Option<Uuid> {
        let tab = self.tabs.get(self.active_tab_idx)?;
        tab.connection_id.or_else(|| {
            self.active_connection_id.filter(|id| self.profiles.iter().any(|p|
                p.id == *id && p.engine.query_language() == tab.engine.query_language()))
        })
    }

    pub(super) fn run_editor_query(&mut self, run_entire_script: bool, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.editor_connection();
        if target.is_some() && !self.require_profile_driver(target, window, cx) { return; }
        self.ensure_tab_hydrated(self.active_tab_idx, window, cx);
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tab_id = tab.id;
        let Some(conn_id) = target else {
            self.status_notice = "Select a connection that matches this editor first.".to_string();
            cx.notify();
            return;
        };
        let Some(profile) = self.profiles.iter().find(|p| p.id == conn_id) else {
            self.status_notice = "Choose a saved connection for this tab.".into();
            cx.notify();
            return;
        };

        let (full_sql, selected_sql, cursor_bytes) = {
            if let Some(ed) = tab.editor.as_ref().map(|e| e.read(cx)) {
                (
                    ed.value().to_string(),
                    ed.selected_text_string(),
                    ed.cursor(),
                )
            } else {
                (tab.current_sql(cx), None, 0)
            }
        };
        let engine = profile.engine.clone();
        let sql = if let Some(sel) = selected_sql.filter(|s| !s.trim().is_empty()) {
            sel
        } else if !run_entire_script && engine.query_language() == database_domain::QueryLanguage::Sql {
            extract_statement_at_cursor(&full_sql, cursor_bytes).unwrap_or_else(|| full_sql.clone())
        } else {
            full_sql
        };
        if sql.trim().is_empty() {
            return;
        }
        let is_prod = self
            .profiles
            .iter()
            .find(|p| p.id == conn_id)
            .is_some_and(|p| p.environment == EnvironmentTag::Production);
        if (self.prefs.confirm_destructive_sql || is_prod)
            && let Some(reason) = detect_destructive_sql(&engine, &sql)
        {
            self.capture_previous_focus(window, cx);
            self.destructive_sql_modal = Some(DestructiveSqlModalState {
                connection_id: conn_id,
                tab_idx: self.active_tab_idx,
                sql,
                run_entire_script,
                reason: reason.to_string(),
            });
            self.focus_handle.focus(window);
            cx.notify();
            return;
        }
        self.execute_sql_confirmed(tab_id, conn_id, sql, run_entire_script, window, cx);
    }

    pub(super) fn execute_sql_confirmed(
        &mut self,
        tab_id: Uuid,
        conn_id: Uuid,
        sql: String,
        run_entire_script: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_applying_changes(tab_id, cx) {
            return;
        }
        let Some(session) = self.manager.get_session(conn_id) else {
            self.close_all_modals(window, cx);
            self.pending_operations.insert(conn_id, super::PendingOperation::Query(tab_id, sql, run_entire_script));
            self.connect_profile(conn_id, false, window, cx);
            return;
        };
        let engine = session.engine().clone();
        self.close_all_modals(window, cx);
        let prof_info = self.profiles.iter().find(|p| p.id == conn_id);
        let hist_conn_name = prof_info.map(|p| p.name.clone());
        let profile_default_db = prof_info
            .map(|p| p.database.trim().to_string())
            .filter(|s| !s.is_empty());
        let tab_db = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.database_name.clone());
        let hist_db_name = tab_db
            .clone()
            .or_else(|| session.active_database())
            .or(profile_default_db);

        // Pre-flight engine mismatch guard so Mongo JSON is never sent to SQL servers (or vice versa)
        let trimmed_sql = sql.trim_start();
        let trimmed_low = trimmed_sql.to_ascii_lowercase();
        let mismatch_err = if engine.query_language() == database_domain::QueryLanguage::Sql
            && (trimmed_sql.starts_with('{') || trimmed_low.starts_with("db."))
        {
            Some(format!(
                "Query looks like MongoDB syntax, but this tab is targeting {} ({}). Switch connection or select a MongoDB profile.",
                engine.display_name(),
                hist_conn_name.as_deref().unwrap_or("active connection")
            ))
        } else if engine == EngineKind::MongoDb
            && ["select ", "show tables", "describe ", "explain ", "create table", "alter table", "insert into "]
                .iter()
                .any(|kw| trimmed_low.starts_with(kw))
        {
            Some(format!(
                "Query looks like SQL syntax, but this tab is targeting MongoDB ({}). Switch to a SQL connection or write a db.<collection>.find({{}}) / JSON command.",
                hist_conn_name.as_deref().unwrap_or("active connection")
            ))
        } else {
            None
        };
        if let Some(msg) = mismatch_err {
            let preview: String = sql.split_whitespace().collect::<Vec<_>>().join(" ");
            let short_preview: String = preview.chars().take(90).collect();
            let now = chrono::Local::now().format("%H:%M:%S").to_string();
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.last_error = Some(msg.clone());
            }
            self.record_history_entry(HistoryEntry {
                timestamp: now,
                engine: engine.short_badge().to_string(),
                connection_id: Some(conn_id),
                connection_name: hist_conn_name,
                database_name: hist_db_name,
                sql_preview: short_preview,
                sql,
                duration_ms: 0.0,
                rows: 0,
                ok: false,
                error: Some(msg.clone()),
            });
            self.status_notice = msg.clone();
            push_simple_toast("engine-mismatch", ToastLevel::Warning, "Engine Mismatch", msg, window, cx);
            cx.notify();
            return;
        }

        let max_rows = if engine == EngineKind::S3 {
            self.prefs.page_size.min(1000)
        } else if engine.is_service() {
            self.prefs.page_size.min(500)
        } else {
            self.prefs.page_size
        };
        self.loading_tabs.insert(tab_id);
        let ctx_lbl = self.format_context_label(Some(conn_id), hist_db_name.as_deref(), None);
        let next_gen = if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.active_table_where = None;
            let worksheet = tab.view.worksheet;
            tab.view = TableView::default();
            tab.view.worksheet = worksheet;
            tab.result_generation = tab.result_generation.wrapping_add(1);
            if let Some(grid) = &tab.grid {
                grid.update(cx, |g, cx| {
                    g.set_context_label(ctx_lbl, cx);
                    g.set_where_clause("", window, cx);
                    g.set_table_view(None, cx);
                    g.set_loading(
                        Some(if run_entire_script {
                            "Executing full script...".to_string()
                        } else {
                            "Executing query...".to_string()
                        }),
                        cx,
                    );
                });
            }
            tab.result_generation
        } else {
            0
        };
        self.status_notice = if run_entire_script {
            "Executing full script...".to_string()
        } else {
            "Executing query...".to_string()
        };
        cx.notify();

        let sess_hist_db = hist_db_name.clone();
        let manager = self.manager.clone();
        cx.spawn_in(window, async move |this, cx| {
            let sess = session.clone();
            let sql_clone = sql.clone();
            let res = run_on_tokio(manager.runtime(), async move {
                if sess.engine() == &EngineKind::SqlServer {
                    // The SQL Server driver runs an entire script under one lock,
                    // so a USE inside a script cannot race another tab.
                    return sess.execute_in_database(tab_db.as_deref(), &sql_clone, max_rows).await;
                }
                if run_entire_script
                    && sess.engine().query_language() == database_domain::QueryLanguage::Sql
                {
                    let stmts = split_sql_statements(&sql_clone);
                    if stmts.len() > 1 {
                        let mut last_res = None;
                        for stmt in stmts {
                            last_res = Some(sess.execute(&stmt, max_rows).await?);
                        }
                        if let Some(res) = last_res {
                            return Ok((res, None));
                        }
                    }
                }
                sess.execute(&sql_clone, max_rows).await.map(|r| (r, None))
            })
            .await;
            let live_db = if engine == EngineKind::SqlServer {
                res.as_ref().ok().and_then(|(_, database)| database.clone())
                    .or_else(|| session.active_database()).or(sess_hist_db)
            } else {
                sess_hist_db.or_else(|| session.active_database())
            };

            let _ = this.update_in(cx, |this, window, cx| {
                this.loading_tabs.remove(&tab_id);
                trim_allocator_caches();
                this.sample_memory();
                let preview: String = sql.split_whitespace().collect::<Vec<_>>().join(" ");
                let short_preview: String = preview.chars().take(90).collect();
                let now = chrono::Local::now().format("%H:%M:%S").to_string();

                match res {
                    Ok((mut query_result, _)) => {
                        finish_console_preview(&mut query_result);
                        if let Some(msg) = query_result.warnings.first() {
                            push_simple_toast("preview", ToastLevel::Warning, "Partial result", msg.clone(), window, cx);
                        }
                        if engine.query_language() == database_domain::QueryLanguage::Sql {
                            let source = infer_single_source_table(&engine, &sql);
                            query_result.source_table = source.filter(|table| {
                                this.catalogs.get(&conn_id).is_some_and(|catalog| {
                                    bind_grid_keys(catalog, table, &mut query_result.columns)
                                })
                            });
                        }
                        let elapsed = query_result.execution_time_ms;
                        let rows = query_result.grid.row_count;
                        let fks = this.fks_for_result(conn_id, &query_result);
                        let src_tbl = query_result.source_table.clone();
                        if engine == EngineKind::SqlServer
                            && let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id)
                            && tab.result_generation == next_gen
                        {
                            tab.database_name = live_db.clone();
                        }
                        let tab_db = this
                            .tabs
                            .iter()
                            .find(|t| t.id == tab_id)
                            .and_then(|t| t.database_name.clone());
                        let ctx_lbl = this.format_context_label(
                            Some(conn_id),
                            tab_db.as_deref(),
                            src_tbl.as_ref().map(|t| (&t.schema, t.name.as_str())),
                        );
                        if let Some(tab_ix) = this.tabs.iter().position(|t| t.id == tab_id)
                            && this.tabs[tab_ix].result_generation == next_gen
                        {
                            this.ensure_tab_hydrated(tab_ix, window, cx);
                            if let Some(tab) = this.tabs.get_mut(tab_ix) {
                                tab.last_error = None;
                                tab.table_context = src_tbl.map(|st| (conn_id, st.schema, st.name));
                                let mut origin = ResultOrigin::new(conn_id, &session, false);
                                if engine == EngineKind::SqlServer {
                                    origin.database = live_db.clone();
                                }
                                tab.origin = Some(origin);
                                if let Some(grid) = &tab.grid {
                                    grid.update(cx, |g, cx| {
                                        g.set_loading(None, cx);
                                        g.set_context_label(ctx_lbl, cx);
                                        g.set_result_with_fks(engine.clone(), query_result, fks, cx);
                                    });
                                }
                            }
                        }
                        this.record_history_entry(HistoryEntry {
                            timestamp: now,
                            engine: engine.short_badge().to_string(),
                            connection_id: Some(conn_id),
                            connection_name: hist_conn_name.clone(),
                            database_name: live_db.clone(),
                            sql_preview: short_preview,
                            sql: sql.clone(),
                            duration_ms: elapsed,
                            rows,
                            ok: true,
                            error: None,
                        });
                        this.reveal_grid_if_allowed(window, cx);
                        this.status_notice = format!("Executed in {elapsed:.2} ms ({rows} rows)");
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.last_error = Some(msg.clone());
                            if let Some(grid) = &tab.grid {
                                grid.update(cx, |g, cx| g.set_loading(None, cx));
                            }
                        }
                        this.record_history_entry(HistoryEntry {
                            timestamp: now,
                            engine: engine.short_badge().to_string(),
                            connection_id: Some(conn_id),
                            connection_name: hist_conn_name.clone(),
                            database_name: live_db.clone(),
                            sql_preview: short_preview,
                            sql: sql.clone(),
                            duration_ms: 0.0,
                            rows: 0,
                            ok: false,
                            error: Some(msg.clone()),
                        });
                        record_diag_error("query", format!("Query failed ({}): {msg}", engine.display_name()), None);
                        this.status_notice = format!("Query error: {msg}");
                        let ws_ent = cx.entity().clone();
                        let manage = matches!(engine, EngineKind::MySql | EngineKind::MariaDb)
                            && (msg.contains("New logins paused") || msg.contains("MySQL connection lost"));
                        let missing_db = msg.contains("1046")
                            || msg.to_ascii_lowercase().contains("no database selected");
                        push_action_toast(
                            ActionToast {
                                id: "query-err",
                                level: ToastLevel::Error,
                                title: if manage {
                                    "Session unavailable"
                                } else if missing_db {
                                    "No Database Selected"
                                } else {
                                    "Query Failed"
                                },
                                message: msg.chars().take(220).collect(),
                                action_label: if manage {
                                    "Manage sessions"
                                } else if missing_db {
                                    "Open Explorer"
                                } else {
                                    "View History"
                                },
                            },
                            move |window, cx| {
                                ws_ent.update(cx, |this, cx| {
                                    if manage {
                                        this.open_sheet(super::Page::Sessions, window, cx);
                                        return;
                                    }
                                    this.reveal_section(
                                        if missing_db {
                                            WorkspaceSection::Explorer
                                        } else {
                                            WorkspaceSection::History
                                        },
                                        window,
                                        cx,
                                    );
                                    cx.notify();
                                });
                            },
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

    pub(super) fn format_active_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.query_target_available(window, cx) {
            return;
        }
        self.ensure_tab_hydrated(self.active_tab_idx, window, cx);
        if let Some(tab) = self.tabs.get(self.active_tab_idx)
            && let Some(ed_ent) = &tab.editor
        {
            let engine = tab.engine.clone();
            if engine == EngineKind::S3 {
                self.status_notice = "Use LIST [prefix] or GET <full key>. Object keys are literal.".into();
                cx.notify();
                return;
            }
            if engine.is_service() {
                self.status_notice = format!("Use LIST followed by {}.", engine.service_collections().join(", "));
                cx.notify();
                return;
            }
            let raw = ed_ent.read(cx).value().to_string();
            let formatted = if engine.query_language() == database_domain::QueryLanguage::MongoJson {
                let res = auto_format_text(&raw, AutoFormatMode::Auto);
                if res.ok { res.formatted } else { format_sql_pretty(&raw) }
            } else {
                format_sql_pretty(&raw)
            };
            ed_ent.update(cx, |ed, cx| {
                ed.set_value(formatted, window, cx);
            });
            self.status_notice = "Formatted query SQL / JSON.".to_string();
            cx.notify();
        }
    }

    pub(super) fn save_active_query(&mut self, force_modal: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_tab_hydrated(self.active_tab_idx, window, cx);
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tab_idx = self.active_tab_idx;
        let sql = tab.current_sql(cx);
        let tab_id = tab.id;
        let tab_saved_id = tab.saved_query_id;
        let tab_title = tab.title.clone();
        let tab_engine = tab.engine.clone();
        let tab_conn_id = tab.connection_id;
        let existing_id = if force_modal { None } else { tab_saved_id };

        if let Some(qid) = existing_id
            && let Some(entry) = self.saved_queries.iter().find(|q| q.id == qid)
        {
            let name = entry.name.clone();
            let updated = SavedQuery {
                id: qid,
                name: name.clone(),
                folder: entry.folder.clone(),
                sql: sql.clone(),
                engine: tab_engine,
                connection_id: tab_conn_id,
                updated_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            };
            if let Err(error) = self.saved_queries.save(updated) {
                self.status_notice = format!("Query was not saved. {error:#}");
                cx.notify();
                return;
            }
            if let Some(tab) = self.tabs.get_mut(tab_idx) {
                tab.title = name.clone();
                tab.saved_snapshot = sql.into();
                tab.dirty = false;
            }
            self.status_notice = format!("Saved query \"{name}\".");
            cx.notify();
            return;
        }

        self.capture_previous_focus(window, cx);
        let existing_entry = tab_saved_id
            .and_then(|id| self.saved_queries.iter().find(|q| q.id == id));
        let default_name = existing_entry
            .map(|q| q.name.clone())
            .unwrap_or_else(|| suggest_query_name(&sql, &tab_title));
        let default_folder = existing_entry
            .map(|q| q.folder.clone())
            .unwrap_or_else(|| "General".to_string());

        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Query name (e.g. Active Users Last 7d)")
                .default_value(default_name)
        });
        let folder_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Folder / Group (e.g. Analytics, Billing)")
                .default_value(default_folder)
        });
        let focus_target = name_input.clone();
        self.save_query_modal = Some(SaveQueryModalState {
            existing_id,
            tab_id,
            name_input,
            folder_input,
        });
        focus_target.update(cx, |inp, cx| inp.focus(window, cx));
        cx.notify();
    }

    pub(super) fn confirm_save_query_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.save_query_modal.take() else {
            return;
        };
        let raw_name = modal.name_input.read(cx).value().trim().to_string();
        let raw_folder = modal.folder_input.read(cx).value().trim().to_string();
        let Some((tab_idx, tab)) = self.tabs.iter().enumerate().find(|(_, t)| t.id == modal.tab_id) else {
            self.close_all_modals(window, cx);
            self.status_notice = "Query was not saved. The original tab has closed.".into();
            cx.notify();
            return;
        };
        let sql = tab.current_sql(cx);
        let name = if raw_name.is_empty() {
            suggest_query_name(&sql, &tab.title)
        } else {
            raw_name
        };
        let folder = if raw_folder.is_empty() {
            "General".to_string()
        } else {
            raw_folder
        };
        let engine = tab.engine.clone();
        let connection_id = tab.connection_id;
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);

        let saved_id = modal.existing_id.unwrap_or_else(Uuid::new_v4);
        let entry = SavedQuery {
            id: saved_id,
            name: name.clone(),
            folder,
            engine,
            connection_id,
            sql: sql.clone(),
            updated_at: now,
        };
        if let Err(error) = self.saved_queries.save(entry) {
            self.status_notice = format!("Query was not saved. {error:#}");
            self.save_query_modal = Some(modal);
            cx.notify();
            return;
        }
        if let Some(tab) = self.tabs.get_mut(tab_idx) {
            tab.saved_query_id = Some(saved_id);
            tab.title = name.clone();
            tab.saved_snapshot = sql.into();
            tab.dirty = false;
        }
        self.expanded_nodes.insert("exp:saved-queries".to_string());
        self.status_notice = format!("Saved query \"{name}\".");
        cx.notify();
    }

    pub(super) fn open_saved_query_in_tab(&mut self, query_id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(q) = self.saved_queries.iter().find(|q| q.id == query_id).cloned() else {
            return;
        };
        if let Some(existing_ix) = self.tabs.iter().position(|t| t.saved_query_id == Some(q.id)) {
            self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
            self.activate_console_tab(existing_ix, true, window, cx);
            self.status_notice = format!("Focused saved query \"{}\".", q.name);
            cx.notify();
            return;
        }

        let conn_id = q
            .connection_id
            .filter(|cid| self.profiles.iter().any(|p| p.id == *cid))
            .or(self.active_connection_id);
        let mut tab = Self::build_tab(
            q.name.clone(),
            conn_id,
            q.engine.clone(),
            &q.sql,
            &self.theme,
            &self.prefs,
            &self.completion_provider,
            window,
            cx,
        );
        tab.saved_query_id = Some(q.id);
        tab.saved_snapshot = q.sql.clone().into();
        tab.dirty = false;
        self.tabs.push(tab);
        let ix = self.tabs.len() - 1;
        self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
        self.activate_console_tab(ix, true, window, cx);
        self.status_notice = format!("Opened saved query \"{}\".", q.name);
        cx.notify();
    }

    pub(super) fn delete_saved_query(&mut self, query_id: Uuid, cx: &mut Context<Self>) {
        let removed = match self.saved_queries.remove(query_id) {
            Ok(removed) => removed,
            Err(error) => {
                self.status_notice = format!("Query was not deleted. {error:#}");
                cx.notify();
                return;
            }
        };
        for tab in &mut self.tabs {
            if tab.saved_query_id == Some(query_id) {
                tab.saved_query_id = None;
                tab.dirty = true;
            }
        }
        self.status_notice = format!("Deleted saved query \"{}\".", removed.name);
        cx.notify();
    }

    pub(super) fn run_tool_formatter(&mut self, mode: AutoFormatMode, window: &mut Window, cx: &mut Context<Self>) {
        self.tool_format_mode = mode;
        let raw = self.tool_input.read(cx).value().to_string();
        let outcome = auto_format_text(&raw, mode);
        self.tool_format_badge = outcome.detected_label.to_string();
        self.tool_format_ok = outcome.ok;
        self.tool_output = outcome.summary.clone();
        if outcome.ok {
            self.tool_input.update(cx, |ed, cx| {
                ed.set_value(outcome.formatted, window, cx);
            });
        }
        self.status_notice = outcome.summary;
        cx.notify();
    }

    pub(super) fn explain_active_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.query_target_available(window, cx) {
            return;
        }
        self.ensure_tab_hydrated(self.active_tab_idx, window, cx);
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tab_id = tab.id;
        let conn_id = self.editor_connection();
        if !self.driver_available(conn_id) {
            self.status_notice = "Enable the selected driver and its host before running Explain.".into();
            cx.notify();
            return;
        }
        let Some(session) = conn_id.and_then(|id| self.manager.get_session(id)) else {
            self.status_notice = "Connect to a database first before running Explain.".to_string();
            cx.notify();
            return;
        };
        if session.engine() == &EngineKind::S3 || session.engine().is_service() {
            self.status_notice = format!("{} has no SQL execution plan.", session.engine().display_name());
            cx.notify();
            return;
        }
        let raw_sql = tab.current_sql(cx);
        let stmt = extract_first_statement(&raw_sql);
        if stmt.is_empty() {
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.explain_text =
                    "-- Empty SQL buffer. Write a query to inspect its execution plan."
                        .to_string();
            }
            self.status_notice = "Write a SQL query first to explain.".to_string();
            self.reveal_section(WorkspaceSection::Plan, window, cx);
            cx.notify();
            return;
        }
        self.status_notice = "Generating execution plan...".to_string();
        let manager = self.manager.clone();
        cx.spawn_in(window, async move |this, cx| {
            let sess = session.clone();
            let plan =
                run_on_tokio(manager.runtime(), async move { sess.explain(&stmt).await }).await;

            let _ = this.update_in(cx, |this, window, cx| {
                let ok = plan.is_ok();
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.explain_text = match plan {
                        Ok(txt) => txt,
                        Err(e) => format!("Explain failed: {e:#}"),
                    };
                }
                this.status_notice = if ok {
                    "Execution plan updated.".to_string()
                } else {
                    "Execution plan error (see Plan panel).".to_string()
                };
                this.reveal_section(WorkspaceSection::Plan, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn activate_console_tab(
        &mut self,
        ix: usize,
        sync_explorer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ix >= self.tabs.len() {
            return;
        }
        // A tab owns its editor and grid. Keep keyboard actions on the visible
        // tab without taking focus away from the explorer or an open dialog.
        let focused_section = [WorkspaceSection::QueryEditor, WorkspaceSection::DataGrid]
            .into_iter()
            .find(|section| {
                self.section_focus_handle(*section, cx)
                    .is_some_and(|handle| handle.is_focused(window))
            });
        self.hide_catalog();
        self.tab_use_seq = self.tab_use_seq.wrapping_add(1);
        let use_seq = self.tab_use_seq;
        self.ensure_tab_hydrated(ix, window, cx);
        self.active_tab_idx = ix;
        if std::mem::take(&mut self.tabs[ix].minimized) {
            self.status_notice = format!("Restored '{}'.", self.tabs[ix].title);
        }
        self.tabs[ix].last_used_seq = use_seq;
        self.prune_idle_tabs(cx);
        let conn_id = self.tabs[ix].connection_id;
        let db_name = self.tabs[ix].database_name.clone();
        let tbl_ctx = self.tabs[ix].table_context.clone();
        if let Some(cid) = conn_id {
            self.active_connection_id = Some(cid);
            if let Some(db) = db_name
                && let Some(sess) = self.manager.get_session(cid)
                && sess.active_database().as_deref() != Some(db.as_str())
            {
                self.switch_active_database(cid, db, window, cx);
            }
        }
        self.active_table_context = tbl_ctx.clone();
        self.sync_completion_context();
        self.sync_active_tab_grid_context(cx);
        let visible_index = self.tabs[..ix].iter().filter(|tab| !tab.minimized).count();
        self.animate_scroll_handle_to_child(true, visible_index, window, cx);
        if sync_explorer && self.prefs.link_explorer_to_active_tab {
            let ex_active = !self.prefs.link_active_panels_only
                || self
                    .dock_area
                    .read(cx)
                    .is_panel_active_and_open(WorkspaceSection::Explorer.panel_id_name(), cx);
            if ex_active {
                self.animate_explorer_to_context(conn_id, tbl_ctx.as_ref(), window, cx);
            }
        }
        self.sync_active_dock_panels_lazily(window, cx);
        if let Some(section) = focused_section
            && let Some(handle) = self.section_focus_handle(
                if self.browsing() || self.worksheet() { WorkspaceSection::DataGrid } else { section }, cx
            )
        {
            handle.focus(window);
        }
        self.schedule_console_save(window, cx);
        cx.notify();
    }

    pub(super) fn apply_cell_to_inspector(
        &mut self,
        coord: database_domain::CellCoord,
        column_name: String,
        data_type: String,
        value: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let edit_text = match &value {
            Value::Json(j) => serde_json::from_str::<serde_json::Value>(j.as_ref())
                .and_then(|v| serde_json::to_string_pretty(&v))
                .unwrap_or_else(|_| value.as_edit_string()),
            other => other.as_edit_string(),
        };
        let is_json = matches!(value, Value::Json(_))
            || ((edit_text.trim_start().starts_with('{')
                || edit_text.trim_start().starts_with('['))
                && serde_json::from_str::<serde_json::Value>(&edit_text).is_ok());
        self.inspector_cell = Some(CellInspectorState {
            coord,
            column_name,
            data_type,
            raw_value: value,
        });
        self.inspector_json_mode = is_json;
        self.inspector_collapsed_scopes.clear();
        self.syncing_inspector = true;
        self.inspector_input.update(cx, |ed, cx| {
            ed.set_value(edit_text, window, cx);
        });
        self.syncing_inspector = false;
    }

    pub(super) fn reveal_grid_if_allowed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.browsing() || self.worksheet() {
            self.reveal_section(WorkspaceSection::DataGrid, window, cx);
            cx.notify();
            return;
        }
        if !self.prefs.auto_reveal_grid_on_run {
            return;
        }
        let grid_open = self
            .dock_area
            .read(cx)
            .is_panel_open(WorkspaceSection::DataGrid.panel_id_name(), cx);
        if !self.prefs.link_active_panels_only || grid_open {
            self.reveal_section(WorkspaceSection::DataGrid, window, cx);
        }
    }

    pub(super) fn sync_active_dock_panels_lazily(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dock = self.dock_area.read(cx);
        let insp_active = dock.is_panel_active_and_open(WorkspaceSection::Inspector.panel_id_name(), cx);
        let ddl_active = dock.is_panel_active_and_open(WorkspaceSection::Ddl.panel_id_name(), cx);

        if insp_active
            && let Some(tab) = self.tabs.get(self.active_tab_idx)
            && let Some(grid) = &tab.grid
            && let Some((coord, cname, dtype, val)) = grid.read(cx).active_cell_info()
        {
            let needs_sync = !matches!(
                &self.inspector_cell,
                Some(cur) if cur.coord == coord && cur.column_name == cname && cur.raw_value == val
            );
            if needs_sync {
                self.apply_cell_to_inspector(coord, cname, dtype, val, window, cx);
            }
        }

        if ddl_active {
            let target_ctx = self
                .tabs
                .get(self.active_tab_idx)
                .and_then(|t| t.table_context.clone())
                .or_else(|| self.active_table_context.clone());
            if let Some((cid, sc, tn)) = target_ctx
                && self.last_synced_ddl_key.as_ref() != Some(&(cid, sc.clone(), tn.clone()))
                && let Some(cat) = self.catalogs.get(&cid)
                && let Some(tbl) = cat.find_table(sc.as_deref(), &tn)
            {
                let engine = self
                    .manager
                    .get_session(cid)
                    .map(|s| s.engine().clone())
                    .or_else(|| self.profiles.iter().find(|p| p.id == cid).map(|p| p.engine.clone()))
                    .unwrap_or(EngineKind::Sqlite);
                let ddl = table_definition(&engine, tbl);
                self.last_synced_ddl_key = Some((cid, sc, tn));
                self.ddl_editor.update(cx, |ed, cx| ed.set_value(ddl, window, cx));
            }
        }
    }

    pub(super) fn find_table_tab_ix(&self, conn_id: Uuid, schema: &Option<String>, tname: &str) -> Option<usize> {
        self.tabs.iter().rposition(|t| {
            matches!(
                &t.table_context,
                Some((cid, sc, tn))
                    if *cid == conn_id && tn == tname && (sc == schema || sc.is_none() || schema.is_none())
            )
        })
    }

    pub(super) fn open_table_data(
        &mut self,
        conn_id: Uuid,
        table: &TableInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let schema = table.schema.clone();
        let tname = table.name.clone();
        if let Some(ix) = self.find_table_tab_ix(conn_id, &schema, &tname)
            && (self.loading_tabs.contains(&self.tabs[ix].id)
                || self.paging_tabs.contains(&self.tabs[ix].id)
                || self.tabs[ix].grid.as_ref().is_some_and(|g| g.read(cx).staged_change_count() > 0))
        {
            self.activate_console_tab(ix, true, window, cx);
            return;
        }
        let fks = table.foreign_keys.clone();
        let cache_key = (conn_id, schema.clone(), tname.clone());
        let cached = self.table_cache.remove(&cache_key);

        let Some(session) = self.manager.get_session(conn_id) else {
            self.pending_operations.insert(conn_id, super::PendingOperation::Table(schema, tname));
            self.connect_profile(conn_id, false, window, cx);
            return;
        };
        let engine = session.engine().clone();
        let page_size = TableView::default().page_size_for(&engine, self.prefs.progressive_page_size);

        self.active_table_context = Some((conn_id, schema.clone(), tname.clone()));
        let ddl_active = !self.prefs.link_active_panels_only
            || self
                .dock_area
                .read(cx)
                .is_panel_active_and_open(WorkspaceSection::Ddl.panel_id_name(), cx);
        if ddl_active {
            let ddl = table_definition(&engine, table);
            self.last_synced_ddl_key = Some((conn_id, schema.clone(), tname.clone()));
            self.ddl_editor
                .update(cx, |ed, cx| ed.set_value(ddl, window, cx));
        } else {
            self.last_synced_ddl_key = None;
        }

        let existing_ix = self.find_table_tab_ix(conn_id, &schema, &tname);
        let target_ix = if let Some(ix) = existing_ix {
            if !self.prefs.link_active_panels_only {
                self.reveal_section_preserving_focus(WorkspaceSection::QueryEditor, window, cx);
            }
            self.activate_console_tab(ix, true, window, cx);
            ix
        } else {
            let sql_preview = table_editor_query(&engine, schema.as_deref(), &tname, page_size);
            let mut new_tab = Self::build_tab(
                format!("{} ({})", tname, engine.short_badge()),
                Some(conn_id),
                engine.clone(),
                &sql_preview,
                &self.theme,
                &self.prefs,
                &self.completion_provider,
                window,
                cx,
            );
            new_tab.table_context = Some((conn_id, schema.clone(), tname.clone()));
            new_tab.view.browser = self.prefs.open_tables_in_browser;
            new_tab.view.pages = engine == EngineKind::S3 || engine.is_service();
            if new_tab.view.pages {
                // Continuation tokens and page numbers belong to this listing.
                new_tab.view.size = Some(page_size);
            }
            new_tab.database_name = if engine == EngineKind::SqlServer {
                session.active_database()
            } else {
                schema.clone().or_else(|| session.active_database())
            };
            self.tabs.push(new_tab);
            let new_ix = self.tabs.len() - 1;
            if !self.prefs.link_active_panels_only {
                self.reveal_section_preserving_focus(WorkspaceSection::QueryEditor, window, cx);
            }
            self.activate_console_tab(new_ix, true, window, cx);
            new_ix
        };

        let tab_id = self.tabs[target_ix].id;
        self.ensure_tab_hydrated(target_ix, window, cx);
        if existing_ix.is_some() {
            let tab = &self.tabs[target_ix];
            let clause = tab.active_table_where.clone().unwrap_or_default();
            let view = tab.view.clone();
            self.apply_table_request(tab_id, clause, view, window, cx);
            return;
        }
        let view = self.tabs[target_ix].view.clone();
        self.tabs[target_ix].result_generation =
            self.tabs[target_ix].result_generation.wrapping_add(1);
        let expected_gen = self.tabs[target_ix].result_generation;
        let ctx_lbl = self.format_context_label(
            Some(conn_id),
            self.tabs[target_ix].database_name.as_deref(),
            Some((&schema, tname.as_str())),
        );
        if let Some(grid) = &self.tabs[target_ix].grid {
            grid.update(cx, |g, cx| {
                g.set_context_label(ctx_lbl, cx);
                g.set_where_clause("", window, cx);
                g.set_table_view(Some(view.clone()), cx);
            });
        }

        let cached = cached.filter(|page| page.page_size == page_size && page.origin.matches(&session));
        let is_fresh_cache = cached
            .as_ref()
            .is_some_and(|c| c.cached_at.elapsed() < Duration::from_secs(3));
        if let Some(entry) = cached {
            self.tabs[target_ix].origin = Some(entry.origin);
            if let Some(grid) = &self.tabs[target_ix].grid {
                grid.update(cx, |g, cx| {
                    g.set_result_with_fks(engine.clone(), entry.result, entry.fks, cx);
                    if !is_fresh_cache {
                        g.set_loading(Some(format!("Refreshing {tname}...")), cx);
                    }
                });
            }
            self.reveal_grid_if_allowed(window, cx);
            if is_fresh_cache {
                self.status_notice = format!("Opened {tname} (instant cache)");
                cx.notify();
                return;
            }
        } else {
            if let Some(grid) = &self.tabs[target_ix].grid {
                grid.update(cx, |g, cx| {
                    g.set_loading(Some(format!("Loading {tname}...")), cx);
                });
            }
            self.reveal_grid_if_allowed(window, cx);
            self.status_notice = format!("Loading {tname}...");
        }
        self.spawn_table_initial_fetch(
            tab_id,
            conn_id,
            session,
            engine,
            schema,
            tname,
            fks,
            None,
            view,
            page_size,
            expected_gen,
            true,
            window,
            cx,
        );
    }

    pub(super) fn apply_table_where_filter(
        &mut self,
        tab_id: Uuid,
        clause: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|t|t.id==tab_id) else { return };
        let mut view = tab.view.clone();
        view.reset_paging();
        if clause.to_ascii_lowercase().contains("order by") { view.sort = None; }
        self.apply_table_request(tab_id,clause,view,window,cx);
    }

    pub(super) fn apply_table_request(
        &mut self, tab_id: Uuid, clause: String, mut view: TableView,
        window: &mut Window, cx: &mut Context<Self>,
    ) {
        let Some(tab_ix) = self.tabs.iter().position(|t| t.id == tab_id) else { return };
        self.ensure_tab_hydrated(tab_ix, window, cx);
        if self.is_applying_changes(tab_id, cx) || self.loading_tabs.contains(&tab_id) || self.paging_tabs.contains(&tab_id) {
            self.status_notice = "A request is already running for this tab.".into();
            cx.notify();
            return;
        }
        if self.tabs[tab_ix].grid.as_ref().is_some_and(|g|g.read(cx).staged_change_count() != 0) {
            push_simple_toast("table-pending",ToastLevel::Warning,"Unsaved edits","Apply or discard edits before changing the table view.",window,cx);
            return;
        }
        let trimmed = if self.tabs[tab_ix].engine == EngineKind::S3 { clause } else { clause.trim().to_string() };
        let grid_source = self.tabs[tab_ix]
            .grid
            .as_ref()
            .and_then(|g| g.read(cx).result().source_table.clone());
        let (conn_id, schema, tname) = if let Some((cid, sc, tn)) = self.tabs[tab_ix].table_context.clone() {
            (cid, sc, tn)
        } else if let Some(src) = grid_source
            && let Some(cid) = self.tabs[tab_ix].connection_id.or(self.active_connection_id)
        {
            (cid, src.schema, src.name)
        } else {
            self.status_notice =
                "Open a table or run a single-table SELECT before using the WHERE filter."
                    .to_string();
            cx.notify();
            return;
        };
        let Some(session) = self.manager.get_session(conn_id) else {
            self.pending_operations.insert(conn_id, super::PendingOperation::Filter(tab_id, trimmed.clone(), view));
            self.status_notice = format!("Reconnecting to filter {tname}...");
            self.connect_profile(conn_id, false, window, cx);
            return;
        };
        let engine = session.engine().clone();
        if engine.query_language() == database_domain::QueryLanguage::Sql
            && let Err(reason) = crate::data_grid::validate_sql_where_clause(&trimmed)
        {
            self.status_notice = reason.to_string();
            push_simple_toast(
                "where-invalid",
                ToastLevel::Warning,
                "Invalid WHERE Clause",
                reason,
                window,
                cx,
            );
            cx.notify();
            return;
        }
        let fks = self.tabs[tab_ix]
            .grid
            .as_ref()
            .map(|g| self.fks_for_result(conn_id, g.read(cx).result()))
            .unwrap_or_default();
        let page_size = view.page_size_for(&engine, self.prefs.progressive_page_size);
        if engine == EngineKind::S3 || engine.is_service() {
            let stale_cursor = view.offset != 0 && !self.tabs[tab_ix].origin.as_ref()
                .is_some_and(|origin| origin.matches(&session));
            if stale_cursor {
                push_simple_toast(
                    "listing-restart", ToastLevel::Warning, "Listing session changed",
                    "Listing again from the first page. The previous cursor expired.", window, cx,
                );
            }
            if stale_cursor || view.offset == 0 {
                view.reset_paging();
            }
            view.sort = None;
        }
        view.remember(&trimmed);
        let cache = trimmed.is_empty() && view.sort.is_none() && view.offset == 0;
        self.tabs[tab_ix].result_generation =
            self.tabs[tab_ix].result_generation.wrapping_add(1);
        let expected_gen = self.tabs[tab_ix].result_generation;
        if let Some(grid) = &self.tabs[tab_ix].grid {
            grid.update(cx, |g, cx| {
                g.set_loading(Some(format!("Filtering {tname}...")), cx);
            });
        }
        self.status_notice = if engine == EngineKind::S3 {
            "Listing objects…".into()
        } else if engine.is_service() {
            format!("Loading {tname}…")
        } else if trimmed.is_empty() {
            format!("Cleared WHERE filter on {tname}...")
        } else {
            format!("Applying WHERE filter on {tname}...")
        };
        self.spawn_table_initial_fetch(
            tab_id,
            conn_id,
            session,
            engine,
            schema,
            tname,
            fks,
            (!trimmed.is_empty()).then_some(trimmed),
            view,
            page_size,
            expected_gen,
            cache,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_table_initial_fetch(
        &mut self,
        tab_id: Uuid,
        conn_id: Uuid,
        session: std::sync::Arc<dyn database_drivers::DatabaseSession>,
        engine: EngineKind,
        schema: Option<String>,
        tname: String,
        fks: Vec<ForeignKeyInfo>,
        filter: Option<String>,
        view: TableView,
        page_size: usize,
        expected_gen: u64,
        update_cache: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.loading_tabs.insert(tab_id);
        cx.notify();
        let offset = view.offset;
        let where_clause = view.clause(&engine,filter.as_deref().unwrap_or_default());

        let cache_key = (conn_id, schema.clone(), tname.clone());
        let conn_name_hist = self
            .profiles
            .iter()
            .find(|p| p.id == conn_id)
            .map(|p| p.name.clone());
        let db_name_hist = schema.clone().or_else(|| session.active_database());
        let manager = self.manager.clone();
        cx.spawn_in(window, async move |this, cx| {
            let sess = session.clone();
            let sc = schema.clone();
            let tn = tname.clone();
            let wc = where_clause.clone();
            let page = run_on_tokio(manager.runtime(), async move {
                if let Some(ref sc_name) = sc
                    && matches!(
                        sess.engine(),
                        EngineKind::MySql
                            | EngineKind::MariaDb
                            | EngineKind::MongoDb
                            | EngineKind::ClickHouse
                    )
                {
                    sess.set_active_database(sc_name).await?;
                }
                sess.fetch_table_page_where(sc.as_deref(), &tn, wc.as_deref(), offset, page_size)
                    .await
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.loading_tabs.remove(&tab_id);
                trim_allocator_caches();
                this.sample_memory();
                let filter_sql = where_clause.as_deref().map(|w| {
                    if engine == EngineKind::S3 {
                        format!("LIST {}", serde_json::json!(w))
                    } else if engine == EngineKind::MongoDb {
                        format!("db.{tname}.find({w}).skip({offset}).limit({page_size})")
                    } else {
                        database_drivers::session_manager::format_sql_table_page_query(
                            &engine,
                            schema.as_deref(),
                            &tname,
                            Some(w),
                            offset,
                            page_size,
                        )
                    }
                });
                match page {
                    Ok(mut res) => {
                        if let Some(msg) = res.warnings.first() {
                            push_simple_toast("preview", ToastLevel::Warning, "Partial result", msg.clone(), window, cx);
                        }
                        if let Some(fsql) = filter_sql {
                            let short_p: String = fsql.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(90).collect();
                            this.record_history_entry(HistoryEntry {
                                timestamp: chrono::Local::now().format("%H:%M:%S").to_string(),
                                engine: engine.short_badge().to_string(),
                                connection_id: Some(conn_id),
                                connection_name: conn_name_hist.clone(),
                                database_name: db_name_hist.clone(),
                                sql_preview: short_p,
                                sql: fsql,
                                duration_ms: res.execution_time_ms,
                                rows: res.grid.row_count,
                                ok: true,
                                error: None,
                            });
                        }
                        if let Some(cat) = this.catalogs.get(&conn_id)
                            && let Some(table) = &res.source_table
                            && !res.columns.iter().any(|c| c.is_primary_key)
                        {
                            bind_grid_keys(cat, table, &mut res.columns);
                        }
                        let count = res.grid.row_count;
                        let ms = res.execution_time_ms;
                        if update_cache {
                            // A larger replacement can exceed the cache budget.
                            this.table_cache.remove(&cache_key);
                            let entry_bytes = res.grid.approx_mem_bytes();
                            const MAX_CACHE_BYTES: usize = 3 * 1024 * 1024;
                            if entry_bytes <= 1_500_000 {
                                let total_cached: usize = this
                                    .table_cache
                                    .values()
                                    .map(|c| c.bytes)
                                    .sum();
                                let mut cur_bytes = total_cached;
                                while (this.table_cache.len() >= 3
                                    || cur_bytes + entry_bytes > MAX_CACHE_BYTES)
                                    && !this.table_cache.is_empty()
                                {
                                    if let Some(oldest_k) = this
                                        .table_cache
                                        .iter()
                                        .min_by_key(|(_, v)| v.cached_at)
                                        .map(|(k, _)| k.clone())
                                    {
                                        if let Some(removed) = this.table_cache.remove(&oldest_k) {
                                            cur_bytes = cur_bytes
                                                .saturating_sub(removed.bytes);
                                        }
                                    } else {
                                        break;
                                    }
                                }
                                this.table_cache.insert(
                                    cache_key.clone(),
                                    CachedTablePage {
                                        page_size,
                                        origin: ResultOrigin::new(conn_id, &session, true),
                                        bytes: entry_bytes,
                                        result: res.clone(),
                                        fks: fks.clone(),
                                        cached_at: std::time::Instant::now(),
                                    },
                                );
                            }
                        }
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id)
                            && tab.result_generation == expected_gen
                        {
                            tab.last_error = None;
                            tab.table_context = Some((conn_id, schema.clone(), tname.clone()));
                            tab.active_table_where = filter.clone();
                            // A pending page must not undo a presentation change.
                            let mut view = view;
                            view.browser = tab.view.browser;
                            view.worksheet = tab.view.worksheet;
                            tab.view = view.clone();
                            tab.origin = Some(ResultOrigin::new(conn_id, &session, where_clause.is_none() && offset == 0));
                            if let Some(grid) = &tab.grid {
                                grid.update(cx, |g, cx| {
                                    g.set_loading(None, cx);
                                    g.set_result_with_fks(engine, res, fks, cx);
                                    g.set_where_clause(filter.as_deref().unwrap_or_default(),window,cx);
                                    g.set_table_view(Some(view), cx);
                                });
                            }
                        }
                        this.schedule_console_save(window,cx);
                        if this.tabs.get(this.active_tab_idx).is_some_and(|t|t.id==tab_id) {
                            this.reveal_grid_if_allowed(window, cx);
                        }
                        this.status_notice = format!("Loaded {tname}: {count} rows ({ms:.2} ms)");
                    }
                    Err(err) => {
                        let err_msg = format!("{err:#}");
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.last_error = Some(err_msg.clone());
                            if let Some(grid) = &tab.grid {
                                grid.update(cx, |g, cx| g.set_loading(None, cx));
                            }
                        }
                        record_diag_error("query", format!("Filter / load {tname} failed: {err_msg}"), None);
                        if let Some(fsql) = filter_sql {
                            let short_p: String = fsql.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(90).collect();
                            this.record_history_entry(HistoryEntry {
                                timestamp: chrono::Local::now().format("%H:%M:%S").to_string(),
                                engine: engine.short_badge().to_string(),
                                connection_id: Some(conn_id),
                                connection_name: conn_name_hist.clone(),
                                database_name: db_name_hist.clone(),
                                sql_preview: short_p,
                                sql: fsql,
                                duration_ms: 0.0,
                                rows: 0,
                                ok: false,
                                error: Some(err_msg.clone()),
                            });
                        }
                        this.status_notice = format!("Failed loading {tname}: {err_msg}");
                        push_simple_toast(
                            "table-where-err",
                            ToastLevel::Error,
                            format!("Filter / Load {tname} Failed"),
                            err_msg,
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

    pub(super) fn load_next_table_page(
        &mut self,
        tab_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.paging_tabs.contains(&tab_id) {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        let grid_src = tab.grid.as_ref().and_then(|g| g.read(cx).result().source_table.clone());
        let (conn_id, schema, tname) = if let Some((cid, sc, tn)) = tab.table_context.clone() {
            (cid, sc, tn)
        } else if let Some(src) = grid_src
            && let Some(cid) = tab.connection_id.or(self.active_connection_id)
        {
            (cid, src.schema, src.name)
        } else {
            if let Some(grid) = &tab.grid {
                grid.update(cx, |g, cx| g.stop_paging(cx));
            }
            return;
        };
        let Some(session) = self.manager.get_session(conn_id) else {
            if let Some(grid) = &tab.grid {
                grid.update(cx, |g, cx| g.stop_paging(cx));
            }
            return;
        };
        let expected_gen = tab.result_generation;
        let where_clause = tab.view.clause(&tab.engine,tab.active_table_where.as_deref().unwrap_or_default());
        let next_offset = {
            if let Some(grid) = &tab.grid {
                let r = grid.read(cx).result();
                r.page_offset + r.grid.row_count
            } else {
                0
            }
        };
        let page_size = tab.view.page_size_for(&tab.engine, self.prefs.progressive_page_size);
        self.paging_tabs.insert(tab_id);
        let manager = self.manager.clone();

        cx.spawn_in(window, async move |this, cx| {
            let sess = session.clone();
            let sc = schema.clone();
            let tn = tname.clone();
            let wc = where_clause.clone();
            let next_res = run_on_tokio(manager.runtime(), async move {
                if let Some(ref sc_name) = sc
                    && matches!(
                        sess.engine(),
                        EngineKind::MySql
                            | EngineKind::MariaDb
                            | EngineKind::MongoDb
                            | EngineKind::ClickHouse
                    )
                {
                    sess.set_active_database(sc_name).await?;
                }
                sess.fetch_table_page_where(sc.as_deref(), &tn, wc.as_deref(), next_offset, page_size)
                    .await
            })
            .await;

            let _ = this.update_in(cx, |this, _, cx| {
                this.paging_tabs.remove(&tab_id);
                // Only one page per tab can run. A replacement filter can fail
                // and leave the previous grid visible after this request ends.
                if let Some(tab) = this.tabs.iter().find(|tab| tab.id == tab_id)
                    && tab.result_generation != expected_gen
                {
                    if let Some(grid) = &tab.grid {
                        grid.update(cx, |g, cx| g.set_loading_more(false, cx));
                    }
                    return;
                }
                trim_allocator_caches();
                this.sample_memory();
                match next_res {
                    Ok(res) => {
                        let added = res.grid.row_count;
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id)
                            && tab.result_generation == expected_gen
                            && let Some(grid) = &tab.grid
                        {
                            this.status_notice = match grid.update(cx, |g, cx| g.append_result_page(res, cx)) {
                                Ok(()) => format!("Loaded {added} more rows for {tname}"),
                                Err(message) => message.into(),
                            };
                        }
                    }
                    Err(err) => {
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id)
                            && tab.result_generation == expected_gen
                            && let Some(grid) = &tab.grid
                        {
                            grid.update(cx, |g, cx| g.stop_paging(cx));
                        }
                        this.status_notice = format!("Paging {tname} failed: {err:#}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_routine_ddl(
        &mut self,
        conn_id: Uuid,
        routine: &RoutineInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self
            .profiles
            .iter()
            .find(|p| p.id == conn_id)
            .map(|p| p.engine.clone())
            .unwrap_or(EngineKind::PostgreSql);

        if let Some(def) = &routine.definition {
            self.ddl_editor
                .update(cx, |ed, cx| ed.set_value(def.clone(), window, cx));
            self.reveal_section(WorkspaceSection::Ddl, window, cx);
            cx.notify();
            return;
        }

        let Some(session) = self.manager.get_session(conn_id) else {
            return;
        };
        let schema = routine.schema.clone();
        let name = routine.name.clone();
        let manager = self.manager.clone();
        cx.spawn_in(window, async move |this, cx| {
            let sess = session.clone();
            let sc = schema.clone();
            let nm = name.clone();
            let ddl = run_on_tokio(manager.runtime(), async move {
                sess.get_object_ddl(ObjectKind::Routine, sc.as_deref(), &nm)
                    .await
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                let text = ddl.unwrap_or_else(|_| routine_template(&engine, &name));
                this.ddl_editor
                    .update(cx, |ed, cx| ed.set_value(text, window, cx));
                this.reveal_section(WorkspaceSection::Ddl, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn is_applying_changes(&self, tab_id: Uuid, cx: &App) -> bool {
        self.tabs.iter().find(|t| t.id == tab_id)
            .and_then(|t| t.grid.as_ref())
            .is_some_and(|grid| grid.read(cx).applying_changes())
    }

    pub(super) fn execute_commit_statements(
        &mut self, commit: GridCommit, window: &mut Window, cx: &mut Context<Self>,
    ) {
        self.close_all_modals(window, cx);
        let target = self.tabs.get(self.active_tab_idx)
            .filter(|t| commit.matches(t))
            .filter(|t| !self.loading_tabs.contains(&t.id) && !self.paging_tabs.contains(&t.id))
            .and_then(|tab| {
                let origin = tab.origin.as_ref()?;
                let session = self.manager.get_session(origin.profile)?;
                if !origin.matches(&session)
                    || tab.connection_id.is_some_and(|id| id != origin.profile)
                {
                    return None;
                }
                Some((origin.clone(), session, tab.grid.clone()?))
            });
        let Some((origin, session, grid)) = target else {
            self.status_notice = "The grid or connection changed. Review the source before applying edits.".into();
            cx.notify();
            return;
        };
        if !grid.update(cx, |g, cx| g.begin_commit(&commit.statements, cx)) {
            self.status_notice = "Finish the current edit or save, then review the changes again.".into();
            cx.notify();
            return;
        }
        self.status_notice = "Applying grid changes…".into();
        cx.notify();

        let manager = self.manager.clone();
        cx.spawn_in(window, async move |this, cx| {
            let sess = session.clone();
            let statements = commit.statements.clone();
            let expected = origin.database.clone();
            let res = run_on_tokio(manager.runtime(), async move {
                sess.apply_grid_changes(expected.as_deref(), &statements).await
            }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                grid.update(cx, |g, cx| g.finish_commit(res.is_ok(), cx));
                this.table_cache.retain(|(id, _, _), _| *id != origin.profile);
                match res {
                    Ok(applied) => {
                        // Never rerun arbitrary editor text or a user filter after a write.
                        let refresh = origin.unfiltered_page
                            && this.tabs.get(this.active_tab_idx).is_some_and(|tab| {
                                commit.matches(tab) && tab.table_context.as_ref()
                                    .is_some_and(|(id, _, _)| *id == origin.profile)
                            })
                            && this.manager.get_session(origin.profile).is_some_and(|s| origin.matches(&s));
                        let detail = if applied.in_user_transaction {
                            "Changes are pending. Run COMMIT to save them or ROLLBACK to undo them."
                        } else if refresh {
                            "Refreshing the table."
                        } else {
                            "Refresh the result to see current values."
                        };
                        this.status_notice = format!("Applied {} SQL statements. {detail}", applied.statements);
                        push_simple_toast(
                            "commit-ok", ToastLevel::Success, "Changes applied", detail, window, cx,
                        );
                        if refresh {
                            this.apply_table_where_filter(commit.tab, String::new(), window, cx);
                        }
                    }
                    Err(err) => {
                        // A transport error can arrive after the server has committed.
                        let msg = format!("{err:#}. Verify the rows before retrying. Edits are still staged.");
                        this.status_notice = msg.clone();
                        push_simple_toast(
                            "commit-err", ToastLevel::Error, "Could not confirm changes", msg, window, cx,
                        );
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn new_console_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let conn_id = self.active_connection_id;
        let engine = conn_id
            .and_then(|id| self.profiles.iter().find(|p| p.id == id))
            .map(|p| p.engine.clone())
            .unwrap_or(EngineKind::Sqlite);
        let idx = self.tabs.len() + 1;
        let sample = engine.sample_query();
        let tab = Self::build_tab(
            format!("Console {idx}"),
            conn_id,
            engine,
            sample,
            &self.theme,
            &self.prefs,
            &self.completion_provider,
            window,
            cx,
        );
        self.tabs.push(tab);
        let new_ix = self.tabs.len() - 1;
        self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
        self.activate_console_tab(new_ix, false, window, cx);
    }

    pub(super) fn open_diagnostic_query_tab(
        &mut self,
        title: impl Into<String>,
        conn_id: Uuid,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = title.into();
        if let Some(ix) = self.tabs.iter().position(|t| {
            t.table_context.is_none()
                && t.connection_id == Some(conn_id)
                && t.title == title
        }) {
            self.ensure_tab_hydrated(ix, window, cx);
            if let Some(ed) = &self.tabs[ix].editor {
                ed.update(cx, |ed, cx| ed.set_value(sql, window, cx));
            }
            self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
            self.reveal_section(WorkspaceSection::DataGrid, window, cx);
            self.activate_console_tab(ix, false, window, cx);
            self.run_active_query(window, cx);
            return;
        }

        let engine = self
            .profiles
            .iter()
            .find(|p| p.id == conn_id)
            .map(|p| p.engine.clone())
            .unwrap_or(EngineKind::PostgreSql);
        let tab = Self::build_tab(
            title,
            Some(conn_id),
            engine,
            &sql,
            &self.theme,
            &self.prefs,
            &self.completion_provider,
            window,
            cx,
        );
        self.tabs.push(tab);
        let ix = self.tabs.len() - 1;
        self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
        self.reveal_section(WorkspaceSection::DataGrid, window, cx);
        self.activate_console_tab(ix, false, window, cx);
        self.run_active_query(window, cx);
    }

    pub(super) fn open_file_in_tab(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(existing_ix) = self
            .tabs
            .iter()
            .rposition(|t| t.file_path.as_ref() == Some(&path))
        {
            self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
            self.activate_console_tab(existing_ix, false, window, cx);
            self.status_notice = format!("Switched to {}", path.display());
            cx.notify();
            return;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            self.status_notice = format!("Could not read {}", path.display());
            cx.notify();
            return;
        };
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(256 * 1024)]).to_string();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        let engine = if ext == "json" {
            EngineKind::MongoDb
        } else {
            EngineKind::Sqlite
        };
        let mut tab = Self::build_tab(
            name,
            self.active_connection_id,
            engine,
            &text,
            &self.theme,
            &self.prefs,
            &self.completion_provider,
            window,
            cx,
        );
        tab.file_path = Some(path.clone());
        if ext != "sql" && ext != "json"
            && let Some(ed_ent) = &tab.editor
        {
            ed_ent.update(cx, |ed, cx| {
                let mut next = InputState::new(window, cx)
                    .code_editor(if ext == "json" { "json" } else { "text" })
                    .line_number(self.prefs.show_line_numbers)
                    .searchable(true)
                    .default_value(text.clone());
                next.lsp.completion_provider = Some(self.completion_provider.clone());
                *ed = next;
            });
        }
        self.tabs.push(tab);
        let new_ix = self.tabs.len() - 1;
        self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
        self.activate_console_tab(new_ix, false, window, cx);
        self.status_notice = format!("Opened {}", path.display());
        cx.notify();
    }

    pub(super) fn insert_snippet_into_active(&mut self, sql: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_tab_hydrated(self.active_tab_idx, window, cx);
        if let Some(tab) = self.tabs.get(self.active_tab_idx)
            && let Some(ed_ent) = &tab.editor
        {
            ed_ent.update(cx, |ed, cx| {
                let current = ed.value().to_string();
                let next = if current.trim().is_empty() {
                    sql.to_string()
                } else {
                    format!("{current}\n\n{sql}")
                };
                ed.set_value(next, window, cx);
            });
            self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
            cx.notify();
        }
    }

    pub(super) fn run_script_console(&mut self, cx: &mut Context<Self>) {
        let code = self.script_console_input.read(cx).value().to_string();
        match self.extensions.eval_script(&code) {
            Ok(out) => {
                self.script_output_log = out;
                self.sync_completion_context();
                self.status_notice = "Pure-Rust Rhai script executed cleanly.".to_string();
            }
            Err(err) => {
                self.script_output_log = format!("Rhai Error:\n{err:#}");
                self.status_notice = "Rhai script error — check Tools & Rhai.".to_string();
            }
        }
        cx.notify();
    }

    pub(super) fn generate_uuid_tool(&mut self, cx: &mut Context<Self>) {
        let u = Uuid::new_v4().to_string();
        self.tool_uuid = u.clone();
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(u.clone()));
        self.status_notice = format!("Copied UUID v4: {u}");
        cx.notify();
    }

    pub(super) fn toggle_comment_active_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.query_target_available(window, cx) {
            return;
        }
        self.ensure_tab_hydrated(self.active_tab_idx, window, cx);
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let Some(editor) = tab.editor.clone() else {
            return;
        };
        let prefix = if tab.engine == EngineKind::MongoDb {
            "// "
        } else {
            "-- "
        };
        editor.update(cx, |ed, cx| {
            let raw = ed.value().to_string();
            let pos = ed.cursor_position();
            let sel = ed.selected_text_range_bytes();
            let mut lines: Vec<String> = raw.split('\n').map(str::to_string).collect();
            if lines.is_empty() {
                return;
            }
            let start_line = if sel.start < sel.end {
                raw[..sel.start.min(raw.len())].matches('\n').count()
            } else {
                (pos.line as usize).min(lines.len() - 1)
            };
            let end_line = if sel.start < sel.end {
                raw[..sel.end.min(raw.len())].matches('\n').count()
            } else {
                start_line
            };
            let all_commented = (start_line..=end_line.min(lines.len() - 1))
                .all(|i| lines[i].trim_start().starts_with(prefix.trim()));
            for i in start_line..=end_line.min(lines.len() - 1) {
                let line = &lines[i];
                if all_commented {
                    let trimmed = line.trim_start();
                    let lead = line.len() - trimmed.len();
                    let after = trimmed
                        .strip_prefix(prefix)
                        .or_else(|| trimmed.strip_prefix(prefix.trim()))
                        .unwrap_or(trimmed);
                    lines[i] = format!("{}{}", &line[..lead], after);
                } else {
                    lines[i] = format!("{prefix}{line}");
                }
            }
            ed.set_value(lines.join("\n"), window, cx);
            ed.set_cursor_position(pos, window, cx);
        });
        cx.notify();
    }

    pub(super) fn duplicate_line_active_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.query_target_available(window, cx) {
            return;
        }
        self.ensure_tab_hydrated(self.active_tab_idx, window, cx);
        let Some(editor) = self.tabs.get(self.active_tab_idx).and_then(|t| t.editor.clone()) else {
            return;
        };
        editor.update(cx, |ed, cx| {
            let raw = ed.value().to_string();
            let mut pos = ed.cursor_position();
            let mut lines: Vec<String> = raw.split('\n').map(str::to_string).collect();
            let ix = (pos.line as usize).min(lines.len().saturating_sub(1));
            if let Some(copy_line) = lines.get(ix).cloned() {
                lines.insert(ix + 1, copy_line);
                pos.line = (ix + 1) as u32;
                ed.set_value(lines.join("\n"), window, cx);
                ed.set_cursor_position(pos, window, cx);
            }
        });
        cx.notify();
    }

    pub(super) fn refresh_active_catalog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cid) = self
            .tabs
            .get(self.active_tab_idx)
            .and_then(|t| t.connection_id)
            .or(self.active_connection_id)
        else {
            return;
        };
        self.connect_profile(cid, false, window, cx);
    }

}

/// Detect potentially destructive statements (DROP, TRUNCATE, DELETE/UPDATE without WHERE, FLUSHDB/FLUSHALL)
/// while stripping comments and quoted literals cleanly so false positives don't block safe queries.
pub(crate) fn detect_destructive_sql(engine: &EngineKind, query: &str) -> Option<&'static str> {
    match engine {
        EngineKind::S3 => return None,
        engine if engine.is_service() => return None,
        EngineKind::MongoDb => {
            let low = query.to_ascii_lowercase();
            if low.contains(".drop(") || low.contains("\"drop\"") {
                return Some("MongoDB command drops a collection or database");
            }
            if low.contains("deletemany({})")
                || low.contains("deletemany({ })")
                || low.contains("delete_many({})")
            {
                return Some("MongoDB deleteMany with empty filter {} removes every document");
            }
            return None;
        }
        EngineKind::Redis | EngineKind::Valkey => {
            let up = query.trim().to_ascii_uppercase();
            if up.starts_with("FLUSHALL") || up.starts_with("FLUSHDB") {
                return Some("Redis/Valkey FLUSH command erases keys across the database");
            }
            return None;
        }
        _ => {}
    }

    for stmt in split_sql_statements(query) {
        let cleaned = strip_sql_strings_and_comments(&stmt);
        let tokens: Vec<String> = cleaned
            .split_whitespace()
            .map(|t| t.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_').to_ascii_uppercase())
            .filter(|t| !t.is_empty())
            .collect();
        let Some(first) = tokens.first().map(String::as_str) else {
            continue;
        };
        match first {
            "DROP"
                if tokens.get(1).is_some_and(|k| {
                    matches!(
                        k.as_str(),
                        "TABLE" | "DATABASE" | "SCHEMA" | "VIEW" | "COLLECTION" | "FUNCTION" | "TRIGGER"
                    )
                }) =>
            {
                return Some("DROP statement permanently removes database schema/data");
            }
            "TRUNCATE" => return Some("TRUNCATE wipes every row in the target table"),
            "DELETE" if !tokens.iter().any(|t| t == "WHERE") => {
                return Some("DELETE statement has no WHERE clause — will delete every row");
            }
            "UPDATE" if tokens.iter().any(|t| t == "SET") && !tokens.iter().any(|t| t == "WHERE") => {
                return Some("UPDATE statement has no WHERE clause — will overwrite every row");
            }
            _ => {}
        }
    }
    None
}

fn strip_sql_strings_and_comments(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '-' && chars.get(i + 1) == Some(&'-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            out.push(' ');
            continue;
        }
        if ch == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            out.push(' ');
            continue;
        }
        if ch == '\'' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(" '' ");
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

#[cfg(test)]
mod destructive_sql_tests {
    use super::*;

    #[test]
    fn editor_opens_a_bounded_query_in_the_table_dialect() {
        assert_eq!(table_editor_query(&EngineKind::S3, None, "objects", 50), "LIST");
        assert!(detect_destructive_sql(&EngineKind::S3, "GET logs/;DROP TABLE users").is_none());
        assert_eq!(
            table_editor_query(&EngineKind::SqlServer, Some("sales"), "order]s", 100),
            "SELECT TOP (100) * FROM [sales].[order]]s];"
        );
        assert_eq!(
            table_editor_query(&EngineKind::MySql, Some("retail"), "orders", 25),
            "SELECT * FROM `retail`.`orders` LIMIT 25;"
        );
        let condition = build_fk_where_clause("[id]", &[Value::I64(42)]);
        assert_eq!(
            bounded_table_sql(&EngineKind::SqlServer, Some("sales"), "orders", condition, 50),
            "SELECT TOP (50) * FROM [sales].[orders] WHERE [id] = 42;"
        );
        let query = table_editor_query(&EngineKind::MongoDb, None, "quoted\"name", 50);
        let document: serde_json::Value = serde_json::from_str(&query).unwrap();
        assert_eq!(document["find"], "quoted\"name");
        assert_eq!(document["limit"], 50);
        assert_eq!(
            table_editor_query(&EngineKind::Valkey, None, "item:*", 25),
            "SCAN 0 MATCH item:* COUNT 25"
        );
    }

    #[test]
    fn console_results_never_request_an_unfiltered_table_page() {
        let mut result = database_domain::QueryResult {
            source_table: Some(TableRef::new(None, "orders")),
            has_more: true,
            ..database_domain::QueryResult::empty()
        };
        finish_console_preview(&mut result);
        assert!(!result.has_more);
        assert_eq!(result.warnings.len(), 1);
        assert!(result.source_table.is_some());
        finish_console_preview(&mut result);
        assert_eq!(result.warnings.len(), 1);
    }

    #[test]
    fn detects_unfiltered_mutations_and_ignores_comments_or_safe_where() {
        assert!(detect_destructive_sql(&EngineKind::PostgreSql, "DROP TABLE users;").is_some());
        assert!(detect_destructive_sql(&EngineKind::MySql, "TRUNCATE TABLE sessions;").is_some());
        assert!(detect_destructive_sql(&EngineKind::PostgreSql, "DELETE FROM users;").is_some());
        assert!(detect_destructive_sql(&EngineKind::Sqlite, "UPDATE users SET active = 0;").is_some());

        // Safe statements with WHERE
        assert!(detect_destructive_sql(&EngineKind::PostgreSql, "DELETE FROM users WHERE id = 42;").is_none());
        assert!(detect_destructive_sql(&EngineKind::MySql, "UPDATE users SET active = 0 WHERE id = 42;").is_none());

        // Safe quoted literals & comments mentioning DROP/DELETE
        assert!(detect_destructive_sql(
            &EngineKind::PostgreSql,
            "-- DELETE FROM users;\nSELECT 'DROP TABLE x' AS label FROM users;"
        )
        .is_none());

        // MongoDB / Redis guards
        assert!(detect_destructive_sql(&EngineKind::MongoDb, "db.users.deleteMany({})").is_some());
        assert!(detect_destructive_sql(&EngineKind::Redis, "FLUSHALL").is_some());
        assert!(detect_destructive_sql(&EngineKind::Redis, "GET user:1").is_none());
    }
}
