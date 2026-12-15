use gpui::{AppContext, Context, Window};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use uuid::Uuid;
use database_domain::{
    EngineKind,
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
use crate::data_grid::{DataGridEvent, DataGridView, GridMetricsConfig};
use crate::crash_diagnostics::record_diag_error;
use crate::toast_notifications::{
    ActionToast, ToastLevel, push_action_toast, push_simple_toast,
};
use crate::dock_panel_host::WorkspaceSection;
use crate::saved_query_library::{
    AutoFormatMode, SavedQuery, auto_format_text, save_saved_queries,
    suggest_query_name,
};
use crate::theme_and_preferences_bridge::{
    ResolvedKoshTheme, adaptive_control_size, scaled_px,
};


use super::persistence_helpers::*;
use super::state::*;

use super::KoshWorkspace;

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
            self.tabs[ix]
                .grid
                .update(cx, |g, cx| g.set_context_label(label, cx));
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
        Self::build_tab_inner(
            title,
            connection_id,
            engine,
            initial_sql,
            true,
            theme,
            prefs,
            completion_provider,
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_tab_lazy(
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
        Self::build_tab_inner(
            title,
            connection_id,
            engine,
            initial_sql,
            false,
            theme,
            prefs,
            completion_provider,
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_tab_inner(
        title: impl Into<String>,
        connection_id: Option<Uuid>,
        engine: EngineKind,
        initial_sql: &str,
        hydrate_now: bool,
        theme: &ResolvedKoshTheme,
        prefs: &UiPreferences,
        completion_provider: &Rc<KoshCompletionProvider>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> QueryTab {
        let lang = if hydrate_now {
            match engine.query_language() {
                database_domain::QueryLanguage::Sql => "sql",
                database_domain::QueryLanguage::MongoJson => "json",
                database_domain::QueryLanguage::RedisCommand => "plaintext",
            }
        } else {
            "plaintext"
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
                .default_value(if hydrate_now {
                    initial_sql.to_string()
                } else {
                    String::new()
                });
            state.lsp.completion_provider = Some(completion_provider.clone());
            state
        });

        let metrics = Self::grid_metrics_from(theme, prefs);
        let grid = cx.new(|cx| DataGridView::new(engine.clone(), metrics, window, cx));

        let tab_id = Uuid::new_v4();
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
                        tab.dirty = text.as_str() != tab.saved_snapshot;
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
                } => {
                    let edit_text = match value {
                        Value::Json(j) => serde_json::from_str::<serde_json::Value>(j.as_ref())
                            .and_then(|v| serde_json::to_string_pretty(&v))
                            .unwrap_or_else(|_| value.as_edit_string()),
                        other => other.as_edit_string(),
                    };
                    let is_json = matches!(value, Value::Json(_))
                        || ((edit_text.trim_start().starts_with('{')
                            || edit_text.trim_start().starts_with('['))
                            && serde_json::from_str::<serde_json::Value>(&edit_text).is_ok());
                    this.inspector_cell = Some(CellInspectorState {
                        coord: *coord,
                        column_name: column_name.clone(),
                        data_type: data_type.clone(),
                        raw_value: value.clone(),
                    });
                    this.inspector_json_mode = is_json;
                    this.inspector_collapsed_scopes.clear();
                    this.syncing_inspector = true;
                    this.inspector_input.update(cx, |ed, cx| {
                        ed.set_value(edit_text, window, cx);
                    });
                    this.syncing_inspector = false;
                    // Keep keyboard focus cleanly inside DataGrid so navigation & inline editing continue without interruption.
                    this.reveal_section_preserving_focus(WorkspaceSection::Inspector, window, cx);
                    cx.notify();
                }
                DataGridEvent::CommitSql(stmts) => {
                    this.commit_diff_modal = Some(stmts.clone());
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
                DataGridEvent::RefreshRequested => {
                    this.run_active_query(window, cx);
                }
                DataGridEvent::PageRequested(delta) => {
                    this.status_notice = if *delta > 0 {
                        "Scroll down in the Data Grid to automatically load more rows.".to_string()
                    } else {
                        "At beginning of result set.".to_string()
                    };
                    cx.notify();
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
            }
        }));

        let diag = if hydrate_now {
            validate_query_syntax(&engine, initial_sql)
        } else {
            database_domain::SqlDiagnostic {
                valid: true,
                summary: "Idle (click tab to load)".to_string(),
            }
        };
        QueryTab {
            id: tab_id,
            title: title.into(),
            connection_id,
            database_name: None,
            table_context: None,
            active_table_where: None,
            result_generation: 0,
            minimized: false,
            file_path: None,
            saved_query_id: None,
            saved_snapshot: initial_sql.to_string(),
            lazy_sql: if hydrate_now {
                None
            } else {
                Some(initial_sql.to_string())
            },
            dirty: false,
            engine,
            editor,
            grid,
            explain_text: String::new(),
            diagnostic: diag.summary,
            diagnostic_ok: diag.valid,
            last_error: None,
            _subs: subs,
        }
    }

    pub(super) fn ensure_tab_hydrated(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.tabs.get_mut(ix)
            && let Some(sql) = tab.lazy_sql.take()
        {
            let lang = match tab.engine.query_language() {
                database_domain::QueryLanguage::Sql => "sql",
                database_domain::QueryLanguage::MongoJson => "json",
                database_domain::QueryLanguage::RedisCommand => "plaintext",
            };
            tab.editor.update(cx, |ed, cx| {
                ed.set_highlighter(lang, cx);
                ed.set_value(sql.clone(), window, cx);
            });
            let diag = validate_query_syntax(&tab.engine, &sql);
            tab.diagnostic = diag.summary;
            tab.diagnostic_ok = diag.valid;
            tab.dirty = sql != tab.saved_snapshot;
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
            let ref_table = engine.quote_table_ref(target_schema.as_deref(), &target_table);
            let ref_col = engine.quote_identifier(&filter_col);
            match build_fk_where_clause(&ref_col, &values) {
                Some(cond) => format!("SELECT * FROM {ref_table} WHERE {cond} LIMIT {limit};"),
                None => format!("SELECT * FROM {ref_table} LIMIT {limit};"),
            }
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

    pub(super) fn run_active_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_active_query_mode(false, window, cx);
    }

    pub(super) fn run_active_query_mode(
        &mut self,
        run_entire_script: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tab_id = tab.id;
        let conn_id = tab.connection_id.or(self.active_connection_id);
        let Some(conn_id) = conn_id else {
            self.status_notice = "Select or connect to a database first.".to_string();
            cx.notify();
            return;
        };
        let Some(session) = self.manager.get_session(conn_id) else {
            self.connect_profile(conn_id, true, window, cx);
            return;
        };

        let (full_sql, selected_sql, cursor_bytes) = {
            let ed = tab.editor.read(cx);
            (
                ed.value().to_string(),
                ed.selected_text_string(),
                ed.cursor(),
            )
        };
        let engine = session.engine().clone();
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
        let max_rows = self.prefs.page_size;
        self.loading_tabs.insert(tab_id);
        let tab_db = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.database_name.clone());
        let ctx_lbl = self.format_context_label(Some(conn_id), tab_db.as_deref(), None);
        let next_gen = if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.active_table_where = None;
            tab.result_generation = tab.result_generation.wrapping_add(1);
            tab.grid.update(cx, |g, cx| {
                g.set_context_label(ctx_lbl, cx);
                g.set_where_clause("", window, cx);
                g.set_loading(
                    Some(if run_entire_script {
                        "Executing full script...".to_string()
                    } else {
                        "Executing query...".to_string()
                    }),
                    cx,
                );
            });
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

        let manager = self.manager.clone();
        cx.spawn_in(window, async move |this, cx| {
            let sess = session.clone();
            let sql_clone = sql.clone();
            let res = run_on_tokio(manager.runtime(), async move {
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
                            return Ok(res);
                        }
                    }
                }
                sess.execute(&sql_clone, max_rows).await
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.loading_tabs.remove(&tab_id);
                trim_allocator_caches();
                this.rss_mb = read_process_rss_mb();
                let preview: String = sql.split_whitespace().collect::<Vec<_>>().join(" ");
                let short_preview: String = preview.chars().take(90).collect();
                let now = chrono::Local::now().format("%H:%M:%S").to_string();

                match res {
                    Ok(mut query_result) => {
                        if query_result.source_table.is_none()
                            && engine.query_language() == database_domain::QueryLanguage::Sql
                        {
                            query_result.source_table = infer_single_source_table(&sql);
                        }
                        if let Some(tbl) = query_result.source_table.clone()
                            && !query_result.columns.iter().any(|c| c.is_primary_key)
                            && let Some(cat) = this.catalogs.get(&conn_id)
                            && let Some(tinfo) = cat.find_table(tbl.schema.as_deref(), &tbl.name)
                        {
                            for col in &mut query_result.columns {
                                if tinfo.columns.iter().any(|c| {
                                    c.is_primary_key && c.name.eq_ignore_ascii_case(&col.name)
                                }) {
                                    col.is_primary_key = true;
                                }
                            }
                        }

                        let elapsed = query_result.execution_time_ms;
                        let rows = query_result.grid.row_count;
                        let fks = this.fks_for_result(conn_id, &query_result);
                        let src_tbl = query_result.source_table.clone();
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
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id)
                            && tab.result_generation == next_gen
                        {
                            tab.last_error = None;
                            if let Some(ref st) = src_tbl {
                                tab.table_context = Some((conn_id, st.schema.clone(), st.name.clone()));
                            }
                            tab.grid.update(cx, |g, cx| {
                                g.set_loading(None, cx);
                                g.set_context_label(ctx_lbl, cx);
                                g.set_result_with_fks(engine.clone(), query_result, fks, cx);
                            });
                        }
                        this.record_history_entry(HistoryEntry {
                            timestamp: now,
                            engine: engine.short_badge().to_string(),
                            sql_preview: short_preview,
                            sql: sql.clone(),
                            duration_ms: elapsed,
                            rows,
                            ok: true,
                            error: None,
                        });
                        this.reveal_section(WorkspaceSection::DataGrid, window, cx);
                        this.status_notice = format!("Executed in {elapsed:.2} ms ({rows} rows)");
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.last_error = Some(msg.clone());
                            tab.grid.update(cx, |g, cx| g.set_loading(None, cx));
                        }
                        this.record_history_entry(HistoryEntry {
                            timestamp: now,
                            engine: engine.short_badge().to_string(),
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
                        let missing_db = msg.contains("1046")
                            || msg.to_ascii_lowercase().contains("no database selected");
                        push_action_toast(
                            ActionToast {
                                id: "query-err",
                                level: ToastLevel::Error,
                                title: if missing_db {
                                    "No Database Selected"
                                } else {
                                    "Query Failed"
                                },
                                message: msg.chars().take(220).collect(),
                                action_label: if missing_db {
                                    "Open Explorer"
                                } else {
                                    "View History"
                                },
                            },
                            move |window, cx| {
                                ws_ent.update(cx, |this, cx| {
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
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            let engine = tab.engine.clone();
            let raw = tab.editor.read(cx).value().to_string();
            let formatted = if engine.query_language() == database_domain::QueryLanguage::MongoJson {
                let res = auto_format_text(&raw, AutoFormatMode::Auto);
                if res.ok { res.formatted } else { format_sql_pretty(&raw) }
            } else {
                format_sql_pretty(&raw)
            };
            tab.editor.update(cx, |ed, cx| {
                ed.set_value(formatted, window, cx);
            });
            self.status_notice = "Formatted query SQL / JSON.".to_string();
            cx.notify();
        }
    }

    pub(super) fn save_active_query(&mut self, force_modal: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tab_idx = self.active_tab_idx;
        let sql = tab.editor.read(cx).value().to_string();
        let existing_id = if force_modal { None } else { tab.saved_query_id };

        if let Some(qid) = existing_id
            && let Some(entry) = self.saved_queries.iter_mut().find(|q| q.id == qid)
        {
            entry.sql = sql.clone();
            entry.engine = tab.engine.clone();
            entry.connection_id = tab.connection_id;
            entry.updated_at = chrono::Utc::now()
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            let name = entry.name.clone();
            let _ = save_saved_queries(self.extensions.config_dir(), &self.saved_queries);
            if let Some(tab) = self.tabs.get_mut(tab_idx) {
                tab.title = name.clone();
                tab.saved_snapshot = sql;
                tab.dirty = false;
            }
            self.status_notice = format!("Saved query \"{name}\".");
            cx.notify();
            return;
        }

        if !self.has_modal_open() && self.context_menu.is_none() && self.color_picker.is_none() {
            self.previous_focus = window.focused(cx);
        }
        let existing_entry = tab
            .saved_query_id
            .and_then(|id| self.saved_queries.iter().find(|q| q.id == id));
        let default_name = existing_entry
            .map(|q| q.name.clone())
            .unwrap_or_else(|| suggest_query_name(&sql, &tab.title));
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
            tab_idx,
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
        let tab_idx = modal.tab_idx.min(self.tabs.len().saturating_sub(1));
        let Some(tab) = self.tabs.get(tab_idx) else {
            self.close_all_modals(window, cx);
            return;
        };
        let sql = tab.editor.read(cx).value().to_string();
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

        let saved_id = if let Some(eid) = modal.existing_id
            && let Some(entry) = self.saved_queries.iter_mut().find(|q| q.id == eid)
        {
            entry.name = name.clone();
            entry.folder = folder;
            entry.engine = engine;
            entry.connection_id = connection_id;
            entry.sql = sql.clone();
            entry.updated_at = now;
            eid
        } else {
            let entry = SavedQuery {
                id: Uuid::new_v4(),
                name: name.clone(),
                folder,
                engine,
                connection_id,
                sql: sql.clone(),
                updated_at: now,
            };
            let id = entry.id;
            self.saved_queries.insert(0, entry);
            id
        };

        let _ = save_saved_queries(self.extensions.config_dir(), &self.saved_queries);
        if let Some(tab) = self.tabs.get_mut(tab_idx) {
            tab.saved_query_id = Some(saved_id);
            tab.title = name.clone();
            tab.saved_snapshot = sql;
            tab.dirty = false;
        }
        self.expanded_nodes.insert("exp:saved-queries".to_string());
        self.status_notice = format!("Saved query \"{name}\".");
        if let Some(prev) = self.previous_focus.take() {
            prev.focus(window);
        }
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
        tab.saved_snapshot = q.sql.clone();
        tab.dirty = false;
        self.tabs.push(tab);
        let ix = self.tabs.len() - 1;
        self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
        self.activate_console_tab(ix, true, window, cx);
        self.status_notice = format!("Opened saved query \"{}\".", q.name);
        cx.notify();
    }

    pub(super) fn delete_saved_query(&mut self, query_id: Uuid, cx: &mut Context<Self>) {
        let Some(pos) = self.saved_queries.iter().position(|q| q.id == query_id) else {
            return;
        };
        let removed = self.saved_queries.remove(pos);
        for tab in &mut self.tabs {
            if tab.saved_query_id == Some(query_id) {
                tab.saved_query_id = None;
                tab.dirty = true;
            }
        }
        let _ = save_saved_queries(self.extensions.config_dir(), &self.saved_queries);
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
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tab_id = tab.id;
        let conn_id = tab.connection_id.or(self.active_connection_id);
        let Some(session) = conn_id.and_then(|id| self.manager.get_session(id)) else {
            self.status_notice = "Connect to a database first before running Explain.".to_string();
            cx.notify();
            return;
        };
        let raw_sql = tab.editor.read(cx).value().to_string();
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
        self.ensure_tab_hydrated(ix, window, cx);
        self.active_tab_idx = ix;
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
        self.animate_scroll_handle_to_child(true, ix, window, cx);
        if sync_explorer {
            self.animate_explorer_to_context(conn_id, tbl_ctx.as_ref(), window, cx);
        }
        self.schedule_console_save(window, cx);
        cx.notify();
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
        let fks = table.foreign_keys.clone();
        let page_size = self.prefs.progressive_page_size.clamp(25, 2000);
        let cache_key = (conn_id, schema.clone(), tname.clone());
        let cached = self.table_cache.remove(&cache_key);

        let Some(session) = self.manager.get_session(conn_id) else {
            if let Some(entry) = cached {
                let eng = self
                    .profiles
                    .iter()
                    .find(|p| p.id == conn_id)
                    .map(|p| p.engine.clone())
                    .unwrap_or(EngineKind::Sqlite);
                self.status_notice = format!("Showing cached {tname} while connecting...");
                let target_ix = if let Some(ix) = self.find_table_tab_ix(conn_id, &schema, &tname) {
                    ix
                } else {
                    let mut tab = Self::build_tab(
                        format!("{} ({})", tname, eng.short_badge()),
                        Some(conn_id),
                        eng.clone(),
                        "",
                        &self.theme,
                        &self.prefs,
                        &self.completion_provider,
                        window,
                        cx,
                    );
                    tab.table_context = Some(cache_key);
                    self.tabs.push(tab);
                    self.tabs.len() - 1
                };
                self.tabs[target_ix].minimized = false;
                let ctx_lbl = self.format_context_label(
                    Some(conn_id),
                    self.tabs[target_ix].database_name.as_deref(),
                    Some((&schema, tname.as_str())),
                );
                self.tabs[target_ix].grid.update(cx, |g, cx| {
                    g.set_context_label(ctx_lbl, cx);
                    g.set_result_with_fks(eng, entry.result, entry.fks, cx);
                });
                self.activate_console_tab(target_ix, true, window, cx);
                self.reveal_section(WorkspaceSection::DataGrid, window, cx);
            }
            self.connect_profile(conn_id, false, window, cx);
            return;
        };
        let engine = session.engine().clone();

        let ddl = synthesize_table_ddl(&engine, table);
        self.ddl_editor
            .update(cx, |ed, cx| ed.set_value(ddl, window, cx));
        self.active_table_context = Some((conn_id, schema.clone(), tname.clone()));

        let existing_ix = self.find_table_tab_ix(conn_id, &schema, &tname);
        let target_ix = if let Some(ix) = existing_ix {
            self.tabs[ix].minimized = false;
            self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
            self.activate_console_tab(ix, true, window, cx);
            ix
        } else {
            let sql_preview = if engine.query_language() == database_domain::QueryLanguage::Sql {
                format!(
                    "SELECT * FROM {} LIMIT {page_size};",
                    engine.quote_table_ref(schema.as_deref(), &tname)
                )
            } else if engine == EngineKind::MongoDb {
                format!("{{\n  \"find\": \"{tname}\",\n  \"filter\": {{}},\n  \"limit\": {page_size}\n}}")
            } else {
                format!("SCAN 0 MATCH {tname} COUNT {page_size}")
            };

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
            self.tabs.push(new_tab);
            let new_ix = self.tabs.len() - 1;
            self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
            self.activate_console_tab(new_ix, true, window, cx);
            new_ix
        };

        let tab_id = self.tabs[target_ix].id;
        self.tabs[target_ix].active_table_where = None;
        self.tabs[target_ix].result_generation =
            self.tabs[target_ix].result_generation.wrapping_add(1);
        let expected_gen = self.tabs[target_ix].result_generation;
        let ctx_lbl = self.format_context_label(
            Some(conn_id),
            self.tabs[target_ix].database_name.as_deref(),
            Some((&schema, tname.as_str())),
        );
        self.tabs[target_ix].grid.update(cx, |g, cx| {
            g.set_context_label(ctx_lbl, cx);
            g.set_where_clause("", window, cx);
        });

        let is_fresh_cache = cached
            .as_ref()
            .is_some_and(|c| c.cached_at.elapsed() < Duration::from_secs(3));
        if let Some(entry) = cached {
            self.tabs[target_ix].grid.update(cx, |g, cx| {
                g.set_result_with_fks(engine.clone(), entry.result, entry.fks, cx);
                if !is_fresh_cache {
                    g.set_loading(Some(format!("Refreshing {tname}...")), cx);
                }
            });
            self.reveal_section(WorkspaceSection::DataGrid, window, cx);
            if is_fresh_cache {
                self.status_notice = format!("Opened {tname} (instant cache)");
                cx.notify();
                return;
            }
        } else {
            self.tabs[target_ix].grid.update(cx, |g, cx| {
                g.set_loading(Some(format!("Loading {tname}...")), cx);
            });
            self.reveal_section(WorkspaceSection::DataGrid, window, cx);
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
        let Some(tab_ix) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let trimmed = clause.trim().to_string();
        let (conn_id, schema, tname) = if let Some((cid, sc, tn)) = self.tabs[tab_ix].table_context.clone() {
            (cid, sc, tn)
        } else if let Some(src) = self.tabs[tab_ix].grid.read(cx).result().source_table.clone()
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
            self.connect_profile(conn_id, false, window, cx);
            return;
        };
        let engine = session.engine().clone();
        let fks = self.fks_for_result(conn_id, self.tabs[tab_ix].grid.read(cx).result());
        let page_size = self.prefs.progressive_page_size.clamp(25, 2000);
        self.tabs[tab_ix].active_table_where = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.clone())
        };
        self.tabs[tab_ix].result_generation =
            self.tabs[tab_ix].result_generation.wrapping_add(1);
        let expected_gen = self.tabs[tab_ix].result_generation;
        self.tabs[tab_ix].grid.update(cx, |g, cx| {
            g.set_loading(Some(format!("Filtering {tname}...")), cx);
        });
        self.status_notice = if trimmed.is_empty() {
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
            self.tabs[tab_ix].active_table_where.clone(),
            page_size,
            expected_gen,
            trimmed.is_empty(),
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
        where_clause: Option<String>,
        page_size: usize,
        expected_gen: u64,
        update_cache: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.loading_tabs.insert(tab_id);
        cx.notify();

        let cache_key = (conn_id, schema.clone(), tname.clone());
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
                    let _ = sess.set_active_database(sc_name).await;
                }
                sess.fetch_table_page_where(sc.as_deref(), &tn, wc.as_deref(), page_size, 0)
                    .await
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.loading_tabs.remove(&tab_id);
                trim_allocator_caches();
                this.rss_mb = read_process_rss_mb();
                match page {
                    Ok(mut res) => {
                        if let Some(cat) = this.catalogs.get(&conn_id)
                            && let Some(tinfo) = cat.find_table(schema.as_deref(), &tname)
                        {
                            for col in &mut res.columns {
                                if tinfo.columns.iter().any(|c| {
                                    c.is_primary_key && c.name.eq_ignore_ascii_case(&col.name)
                                }) {
                                    col.is_primary_key = true;
                                }
                            }
                        }
                        let count = res.grid.row_count;
                        let ms = res.execution_time_ms;
                        if update_cache {
                            let entry_bytes = res.grid.approx_mem_bytes();
                            const MAX_CACHE_BYTES: usize = 3 * 1024 * 1024;
                            if entry_bytes <= 1_500_000 {
                                let total_cached: usize = this
                                    .table_cache
                                    .values()
                                    .map(|c| c.result.grid.approx_mem_bytes())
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
                                                .saturating_sub(removed.result.grid.approx_mem_bytes());
                                        }
                                    } else {
                                        break;
                                    }
                                }
                                this.table_cache.insert(
                                    cache_key.clone(),
                                    CachedTablePage {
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
                            tab.grid.update(cx, |g, cx| {
                                g.set_loading(None, cx);
                                g.set_result_with_fks(engine, res, fks, cx);
                            });
                        }
                        this.reveal_section(WorkspaceSection::DataGrid, window, cx);
                        this.status_notice = format!("Loaded {tname}: {count} rows ({ms:.2} ms)");
                    }
                    Err(err) => {
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.grid.update(cx, |g, cx| g.set_loading(None, cx));
                        }
                        this.status_notice = format!("Failed loading {tname}: {err:#}");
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
        let (conn_id, schema, tname) = if let Some((cid, sc, tn)) = tab.table_context.clone() {
            (cid, sc, tn)
        } else if let Some(src) = tab.grid.read(cx).result().source_table.clone()
            && let Some(cid) = tab.connection_id.or(self.active_connection_id)
        {
            (cid, src.schema, src.name)
        } else {
            tab.grid.update(cx, |g, cx| g.set_loading_more(false, cx));
            return;
        };
        let Some(session) = self.manager.get_session(conn_id) else {
            tab.grid.update(cx, |g, cx| g.set_loading_more(false, cx));
            return;
        };
        let expected_gen = tab.result_generation;
        let where_clause = tab.active_table_where.clone();
        let next_offset = {
            let r = tab.grid.read(cx).result();
            r.page_offset + r.grid.row_count
        };
        let page_size = self.prefs.progressive_page_size.clamp(25, 2000);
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
                    let _ = sess.set_active_database(sc_name).await;
                }
                sess.fetch_table_page_where(sc.as_deref(), &tn, wc.as_deref(), page_size, next_offset)
                    .await
            })
            .await;

            let _ = this.update_in(cx, |this, _, cx| {
                this.paging_tabs.remove(&tab_id);
                trim_allocator_caches();
                this.rss_mb = read_process_rss_mb();
                match next_res {
                    Ok(res) => {
                        let added = res.grid.row_count;
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                            if tab.result_generation == expected_gen {
                                tab.grid.update(cx, |g, cx| {
                                    g.append_result_page(res, cx);
                                });
                                this.status_notice =
                                    format!("Loaded +{added} more rows for {tname}");
                            } else {
                                tab.grid.update(cx, |g, cx| g.set_loading_more(false, cx));
                            }
                        }
                    }
                    Err(err) => {
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.grid.update(cx, |g, cx| g.set_loading_more(false, cx));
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

    pub(super) fn execute_commit_statements(&mut self, stmts: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tab_id = tab.id;
        let conn_id = tab.connection_id.or(self.active_connection_id);
        let Some(session) = conn_id.and_then(|id| self.manager.get_session(id)) else {
            return;
        };

        self.commit_diff_modal = None;
        self.status_notice = format!("Committing {} statement(s)...", stmts.len());
        cx.notify();

        let manager = self.manager.clone();
        cx.spawn_in(window, async move |this, cx| {
            let sess = session.clone();
            let res = run_on_tokio(manager.runtime(), async move {
                sess.execute_batch_statements(&stmts).await
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                match res {
                    Ok(count) => {
                        if let Some(tab) = this.tabs.iter().find(|t| t.id == tab_id) {
                            tab.grid.update(cx, |g, cx| g.discard_staged(cx));
                        }
                        this.status_notice = format!("Committed {count} change(s) cleanly.");
                        push_simple_toast(
                            "commit-ok",
                            ToastLevel::Success,
                            "Changes Committed",
                            format!("Applied {count} SQL statement(s) inside transaction."),
                            window,
                            cx,
                        );
                        this.run_active_query(window, cx);
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        this.status_notice = format!("Commit failed (rolled back): {msg}");
                        push_simple_toast(
                            "commit-err",
                            ToastLevel::Error,
                            "Commit Rolled Back",
                            msg,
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
            self.tabs[ix]
                .editor
                .update(cx, |ed, cx| ed.set_value(sql, window, cx));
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
        if ext != "sql" && ext != "json" {
            tab.editor.update(cx, |ed, cx| {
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
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            tab.editor.update(cx, |ed, cx| {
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
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let prefix = if tab.engine == EngineKind::MongoDb {
            "// "
        } else {
            "-- "
        };
        tab.editor.update(cx, |ed, cx| {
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
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        tab.editor.update(cx, |ed, cx| {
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
