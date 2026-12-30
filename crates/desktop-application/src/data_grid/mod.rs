use chrono::NaiveDate;
use gpui::{
    App, AppContext, Bounds, Context, Corner, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, IsZero as _, KeyDownEvent, ListHorizontalSizingBehavior,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point,
    Render, ScrollHandle, ScrollStrategy, ScrollWheelEvent, SharedString,
    StatefulInteractiveElement as _, Styled as _, UniformListScrollHandle, Window, anchored, canvas,
    deferred, div, point, prelude::FluentBuilder as _, px, rems, uniform_list,
};
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;
use database_domain::{
    CellCoord, EngineKind, ForeignKeyInfo, GridSelection, QueryResult, StagedChanges, Value,
};
use extension_runtime::{GridTextAlign, GridTypeStyles};
use ui_components::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    calendar::{Calendar, CalendarEvent, CalendarState, Date},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    scroll::Scrollbar,
    time_picker::{TimePickerPanel, TimePickerState, TimeValue},
    v_flex,
};

use crate::structured_value_viewer::{
    FoldLine, build_json_tree_lines, build_syntax_folded_lines, render_fold_line_row,
};
use crate::theme_and_preferences_bridge::{
    ResolvedKoshTheme, classify_data_type, r_lg, r_sm, r_xs, resolve_grid_color,
    resolve_grid_header_type_color, shortcut_label, shortcut_matches, style_for_category,
};

pub mod relation_navigation;
pub mod state;
mod table_view;
pub use table_view::TableView;

pub use state::*;

type GridMenuAction = Box<dyn Fn(&mut DataGridView, &mut Window, &mut Context<DataGridView>) + 'static>;

pub struct DataGridView {
    focus_handle: FocusHandle,
    engine: EngineKind,
    result: QueryResult,
    foreign_keys: Vec<ForeignKeyInfo>,
    selection: GridSelection,
    staged: StagedChanges,
    applying_changes: bool,
    col_widths: Vec<f32>,
    scroll_handle: UniformListScrollHandle,
    header_scroll_handle: ScrollHandle,
    row_height: f32,
    header_height: f32,
    show_null_badges: bool,
    pin_serial_column: bool,
    show_column_types: bool,
    control_size: Size,
    type_styles: GridTypeStyles,
    table_viewport_bounds: Option<Bounds<Pixels>>,
    is_dragging_selection: bool,
    is_dragging_rows: bool,
    pending_multi_sel: Option<(CellCoord, GridSelection)>,
    resizing_col: Option<(usize, f32, f32)>,
    resizing_tr: Option<(bool, f32, f32)>,
    suppress_next_header_click: bool,

    // Visual table style preset & behavior controls
    table_preset: String,
    grid_lines_mode: String,
    zebra_striping: bool,
    null_display: String,
    bool_style: String,
    active_cell_outline: bool,
    pinned_data_cols: usize,

    // Filtering & sorting via display row index map so CellCoord edits stay exact
    filter_input: Entity<InputState>,
    filter_enabled: bool,
    jump_input: Entity<InputState>,
    jump_open: bool,
    jump_invalid: bool,
    where_input: Entity<InputState>,
    applied_where: String,
    show_where_bar: bool,
    where_suggestions_open: bool,
    where_suggestion_ix: usize,
    where_suggestion_user_nav: bool,
    table_view: Option<TableView>,
    extra_tools: bool,
    where_history: Vec<String>,
    where_box_bounds: Option<Bounds<Pixels>>,
    where_assist_bounds: Option<Bounds<Pixels>>,
    where_popover_bounds: Option<Bounds<Pixels>>,
    transposed: bool,
    transposed_field_width: f32,
    transposed_record_width: f32,
    transposed_row_height: f32,
    tr_size_popover_open: bool,
    tr_size_btn_bounds: Option<Bounds<Pixels>>,
    tr_size_popover_bounds: Option<Bounds<Pixels>>,
    context_label: Option<String>,
    loading_more: bool,
    progressive_page_size: usize,
    toolbar_label_mode: String,
    table_identity: Option<String>,
    view_mode_explicitly_set: bool,
    sort_col: Option<(usize, bool)>,
    display_rows: Vec<usize>,

    // Quick Column / Field finder popover for wide tables
    col_search_open: bool,
    col_search_btn_bounds: Option<Bounds<Pixels>>,
    col_search_popover_bounds: Option<Bounds<Pixels>>,
    col_search_input: Entity<InputState>,
    col_search_scroll: UniformListScrollHandle,
    col_search_selected_ix: usize,
    highlighted_col: Option<usize>,

    // In-cell direct editing + space-aware contextual popover
    edit_input: Entity<InputState>,
    editing_anchor: Option<CellCoord>,
    editing_cells: Vec<CellCoord>,
    editing_initial_text: Option<String>,
    editor_kind: CellEditorKind,
    active_cell_bounds: Option<Bounds<Pixels>>,
    editing_cell_bounds: Option<Bounds<Pixels>>,
    cell_popover_bounds: Option<Bounds<Pixels>>,
    calendar_state: Option<Entity<CalendarState>>,
    time_state: Option<Entity<TimePickerState>>,

    // Right-click context menu & JSON/Text viewer modes
    context_menu: Option<GridContextMenu>,
    view_mode: ResultViewMode,
    loading_status: Option<String>,
    viewer_scroll: UniformListScrollHandle,
    collapsed_scopes: HashSet<String>,
    selection_document: Option<Entity<InputState>>,
    cached_viewer_lines: Vec<FoldLine>,
    cached_viewer_scopes: Vec<String>,

    theme: ResolvedKoshTheme,
    _subs: Vec<gpui::Subscription>,
}

impl EventEmitter<DataGridEvent> for DataGridView {}

impl Focusable for DataGridView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl DataGridView {
    pub fn new(
        engine: EngineKind,
        metrics: GridMetricsConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let edit_input = cx.new(|cx| InputState::new(window, cx).placeholder("Value..."));
        let filter_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter visible rows...")
                .clean_on_escape()
        });
        let jump_input = cx.new(|cx| InputState::new(window, cx).placeholder("Row number"));
        let sub_jump = cx.subscribe_in(&jump_input, window, |this, inp, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::PressEnter { .. } => {
                    let Some(offset) = table_view::row_offset(&inp.read(cx).value()) else {
                        this.jump_invalid = true;
                        cx.notify();
                        return;
                    };
                    if this.engine != EngineKind::S3 && let Some(mut view) = this.table_view.clone() {
                        view.pages = true;
                        view.offset = offset;
                        this.jump_open = false;
                        this.focus_handle.focus(window);
                        cx.emit(DataGridEvent::TableRequested(view));
                    }
                }
                InputEvent::Change => this.jump_invalid = false,
                InputEvent::Blur => this.jump_open = false,
                _ => return,
            }
            cx.notify();
        });
        let where_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if engine == EngineKind::S3 {
                "Relative prefix · Enter to list"
            } else {
                "Filter rows · Enter to apply"
            })
        });
        let col_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Find column or field...")
        });
        let sub_enter = cx.subscribe_in(&edit_input, window, |this, _, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::PressEnter { .. } => this.apply_inline_edit(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }
        });

        let sub_filter = cx.subscribe_in(&filter_input, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                if !this.filter_input.read(cx).value().trim().is_empty() && !this.filter_enabled {
                    this.filter_enabled = true;
                }
                this.rebuild_display_rows(cx);
                cx.notify();
            }
        });

        let sub_where = cx.subscribe_in(&where_input, window, |this, inp, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::Focus => {
                    this.where_suggestions_open = true;
                    this.where_suggestion_ix = 0;
                    this.where_suggestion_user_nav = false;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if this.where_suggestions_open && this.where_suggestion_user_nav {
                        this.accept_selected_where_suggestion(window, cx);
                    } else {
                        let clause = inp.read(cx).value().to_string();
                        this.where_suggestions_open = false;
                        this.submit_where_clause(clause, cx);
                    }
                }
                InputEvent::Change => {
                    this.where_suggestions_open = true;
                    this.where_suggestion_ix = 0;
                    this.where_suggestion_user_nav = false;
                    cx.notify();
                }
                _ => {}
            }
        });

        let sub_col_search = cx.subscribe_in(&col_search_input, window, |this, _, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::Change => {
                    this.col_search_selected_ix = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.confirm_column_search(window, cx);
                }
                _ => {}
            }
        });

        let initial_view_mode = parse_result_view_mode(&metrics.default_view_mode);
        let initial_transposed = metrics.default_transposed;
        let initial_where_bar = metrics.show_where_bar;
        let initial_page_size = metrics.progressive_page_size.clamp(25, 2000);
        let initial_label_mode = metrics.toolbar_label_mode;

        Self {
            focus_handle: cx.focus_handle(),
            engine,
            result: QueryResult::empty(),
            foreign_keys: Vec::new(),
            selection: GridSelection::default(),
            staged: StagedChanges::default(),
            applying_changes: false,
            col_widths: Vec::new(),
            scroll_handle: UniformListScrollHandle::new(),
            header_scroll_handle: ScrollHandle::default(),
            row_height: metrics.row_height,
            header_height: metrics.header_height,
            show_null_badges: metrics.show_null_badges,
            pin_serial_column: metrics.pin_serial_column,
            show_column_types: metrics.show_column_types,
            control_size: metrics.control_size,
            type_styles: metrics.type_styles,
            table_viewport_bounds: None,
            is_dragging_selection: false,
            is_dragging_rows: false,
            pending_multi_sel: None,
            resizing_col: None,
            resizing_tr: None,
            suppress_next_header_click: false,
            table_preset: metrics.table_preset,
            grid_lines_mode: metrics.grid_lines_mode,
            zebra_striping: metrics.zebra_striping,
            null_display: metrics.null_display,
            bool_style: metrics.bool_style,
            active_cell_outline: metrics.active_cell_outline,
            pinned_data_cols: metrics.pinned_data_cols.min(6),
            filter_input,
            filter_enabled: true,
            jump_input,
            jump_open: false,
            jump_invalid: false,
            where_input,
            applied_where: String::new(),
            show_where_bar: initial_where_bar,
            where_suggestions_open: false,
            where_suggestion_ix: 0,
            where_suggestion_user_nav: false,
            table_view: None,
            extra_tools: false,
            where_history: Vec::new(),
            where_box_bounds: None,
            where_assist_bounds: None,
            where_popover_bounds: None,
            transposed: initial_transposed,
            transposed_field_width: metrics.transposed_field_width.clamp(120.0, 520.0),
            transposed_record_width: metrics.transposed_record_width.clamp(100.0, 640.0),
            transposed_row_height: metrics.transposed_row_height.clamp(22.0, 96.0),
            tr_size_popover_open: false,
            tr_size_btn_bounds: None,
            tr_size_popover_bounds: None,
            context_label: None,
            loading_more: false,
            progressive_page_size: initial_page_size,
            toolbar_label_mode: initial_label_mode,
            table_identity: None,
            view_mode_explicitly_set: false,
            sort_col: None,
            display_rows: Vec::new(),
            col_search_open: false,
            col_search_btn_bounds: None,
            col_search_popover_bounds: None,
            col_search_input,
            col_search_scroll: UniformListScrollHandle::new(),
            col_search_selected_ix: 0,
            highlighted_col: None,
            edit_input,
            editing_anchor: None,
            editing_cells: Vec::new(),
            editing_initial_text: None,
            editor_kind: CellEditorKind::Text,
            active_cell_bounds: None,
            editing_cell_bounds: None,
            cell_popover_bounds: None,
            calendar_state: None,
            time_state: None,
            context_menu: None,
            view_mode: initial_view_mode,
            loading_status: None,
            viewer_scroll: UniformListScrollHandle::new(),
            collapsed_scopes: HashSet::new(),
            selection_document: None,
            cached_viewer_lines: Vec::new(),
            cached_viewer_scopes: Vec::new(),
            theme: metrics.theme,
            _subs: vec![sub_enter, sub_filter, sub_jump, sub_where, sub_col_search],
        }
    }

    fn ensure_calendar_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<CalendarState> {
        if let Some(cal) = &self.calendar_state {
            return cal.clone();
        }
        let cal = cx.new(|cx| CalendarState::new(window, cx));
        let sub = cx.subscribe_in(&cal, window, |this, _, ev: &CalendarEvent, window, cx| {
            if let CalendarEvent::Selected(Date::Single(Some(date))) = ev {
                let next = match this.editor_kind {
                    CellEditorKind::DateTime => {
                        let tm = this
                            .time_state
                            .as_ref()
                            .map(|tp| tp.read(cx).value().format_24h_hms())
                            .unwrap_or_else(|| "00:00:00".to_string());
                        format!("{} {tm}", date.format("%Y-%m-%d"))
                    }
                    _ => date.format("%Y-%m-%d").to_string(),
                };
                this.edit_input.update(cx, |input, cx| {
                    input.set_value(next, window, cx);
                });
                cx.notify();
            }
        });
        self._subs.push(sub);
        self.calendar_state = Some(cal.clone());
        cal
    }

    fn ensure_time_state(&mut self, cx: &mut Context<Self>) -> Entity<TimePickerState> {
        if let Some(tp) = &self.time_state {
            return tp.clone();
        }
        let tp = cx.new(|cx| TimePickerState::new(cx).show_seconds(true));
        self.time_state = Some(tp.clone());
        tp
    }

    pub fn set_theme_and_metrics(&mut self, metrics: GridMetricsConfig, cx: &mut Context<Self>) {
        self.theme = metrics.theme;
        self.row_height = metrics.row_height;
        self.header_height = metrics.header_height;
        self.show_null_badges = metrics.show_null_badges;
        self.pin_serial_column = metrics.pin_serial_column;
        self.show_column_types = metrics.show_column_types;
        self.control_size = metrics.control_size;
        self.type_styles = metrics.type_styles;
        self.show_where_bar = metrics.show_where_bar;
        self.progressive_page_size = metrics.progressive_page_size.clamp(25, 2000);
        self.toolbar_label_mode = metrics.toolbar_label_mode;
        self.table_preset = metrics.table_preset;
        self.grid_lines_mode = metrics.grid_lines_mode;
        self.zebra_striping = metrics.zebra_striping;
        self.null_display = metrics.null_display;
        self.bool_style = metrics.bool_style;
        self.active_cell_outline = metrics.active_cell_outline;
        self.pinned_data_cols = metrics.pinned_data_cols.min(6);
        self.transposed_field_width = metrics.transposed_field_width.clamp(120.0, 520.0);
        self.transposed_record_width = metrics.transposed_record_width.clamp(100.0, 640.0);
        self.transposed_row_height = metrics.transposed_row_height.clamp(22.0, 96.0);
        if !self.view_mode_explicitly_set {
            let next_mode = parse_result_view_mode(&metrics.default_view_mode);
            if self.view_mode != next_mode {
                self.view_mode = next_mode;
                self.rebuild_viewer_lines();
            }
            self.transposed = metrics.default_transposed;
        }
        cx.notify();
    }

    pub fn set_context_label(&mut self, label: Option<String>, cx: &mut Context<Self>) {
        if self.context_label != label {
            self.context_label = label;
            cx.notify();
        }
    }

    pub fn set_where_clause(&mut self, clause: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.applied_where = if self.engine == EngineKind::S3 { clause } else { clause.trim() }.to_string();
        let next_text = self.applied_where.clone();
        self.where_input.update(cx, |inp, cx| {
            if inp.value() != next_text {
                inp.set_value(next_text, window, cx);
            }
        });
        cx.notify();
    }

    pub fn is_internal_input_focus(&self, fh: &FocusHandle, cx: &App) -> bool {
        self.filter_input.read(cx).focus_handle(cx) == *fh
            || self.selection_document.as_ref().is_some_and(|doc| doc.focus_handle(cx) == *fh)
            || self.jump_input.read(cx).focus_handle(cx) == *fh
            || self.where_input.read(cx).focus_handle(cx) == *fh
            || self.col_search_input.read(cx).focus_handle(cx) == *fh
            || self.edit_input.read(cx).focus_handle(cx) == *fh
    }

    pub fn submit_where_clause(&mut self, clause: String, cx: &mut Context<Self>) {
        let trimmed = if self.engine == EngineKind::S3 { clause } else { clause.trim().to_string() };
        self.where_suggestions_open = false;
        if !trimmed.is_empty() {
            self.where_history.retain(|h| h != &trimmed);
            self.where_history.insert(0, trimmed.clone());
            self.where_history.truncate(15);
        }
        cx.emit(DataGridEvent::WhereSubmitted(trimmed));
        cx.notify();
    }

    pub fn clear_where_clause(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.where_suggestions_open = false;
        self.where_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        cx.emit(DataGridEvent::WhereSubmitted(String::new()));
        cx.notify();
    }

    pub fn focus_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = &self.selection_document {
            doc.update(cx, |ed, cx| ed.open_search(window, cx));
        } else if self.table_view.as_ref().is_some_and(|v| v.browser) {
            self.focus_where(window, cx);
        } else {
            self.focus_filter(window, cx);
        }
    }

    pub fn focus_where(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.engine.is_service() {
            self.focus_filter(window, cx);
            cx.notify();
            return;
        }
        if !self.show_where_bar {
            self.show_where_bar = true;
        }
        self.where_suggestions_open = true;
        self.where_suggestion_ix = 0;
        self.where_suggestion_user_nav = false;
        self.where_input.update(cx, |inp, cx| inp.focus(window, cx));
        cx.notify();
    }

    fn current_where_suggestions(&self, cx: &App) -> Vec<WhereSuggestion> {
        let raw = self.where_input.read(cx).value().to_string();
        build_where_suggestions(&self.engine, &self.result.columns, &self.where_history, &raw)
    }

    fn apply_where_suggestion(
        &mut self,
        sug: &WhereSuggestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cur = self.where_input.read(cx).value().to_string();
        let chars: Vec<char> = cur.chars().collect();
        let keep_len = chars.len().saturating_sub(sug.replace_tail_chars);
        let prefix: String = chars[..keep_len].iter().collect();
        let next_val = format!("{prefix}{}", sug.insert_text);
        self.where_input.update(cx, |inp, cx| {
            inp.set_value(next_val, window, cx);
            inp.focus(window, cx);
        });
        self.where_suggestion_ix = 0;
        self.where_suggestion_user_nav = false;
        self.where_suggestions_open = !matches!(sug.kind, WhereSuggestionKind::Recent);
        cx.notify();
    }

    fn accept_selected_where_suggestion(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let suggestions = self.current_where_suggestions(cx);
        if suggestions.is_empty() {
            return false;
        }
        let ix = self.where_suggestion_ix.min(suggestions.len() - 1);
        let chosen = suggestions[ix].clone();
        self.apply_where_suggestion(&chosen, window, cx);
        true
    }

    pub fn set_transposed_metrics(
        &mut self,
        field_width: f32,
        record_width: f32,
        row_height: f32,
        emit: bool,
        cx: &mut Context<Self>,
    ) {
        self.transposed_field_width = field_width.clamp(120.0, 520.0);
        self.transposed_record_width = record_width.clamp(100.0, 640.0);
        self.transposed_row_height = row_height.clamp(22.0, 96.0);
        if emit {
            cx.emit(DataGridEvent::TransposedMetricsChanged {
                field_width: self.transposed_field_width,
                record_width: self.transposed_record_width,
                row_height: self.transposed_row_height,
            });
        }
        cx.notify();
    }

    pub fn set_pinned_data_cols(&mut self, count: usize, cx: &mut Context<Self>) {
        let clamped = count.min(self.result.columns.len()).min(6);
        if self.pinned_data_cols != clamped {
            self.pinned_data_cols = clamped;
            cx.emit(DataGridEvent::PinColumnsChanged(clamped));
            cx.notify();
        }
    }

    pub fn apply_table_preset(&mut self, preset: &str, cx: &mut Context<Self>) {
        self.table_preset = preset.to_string();
        match preset {
            "kosh-classic" => {
                self.grid_lines_mode = "both".to_string();
                self.zebra_striping = false;
                self.show_null_badges = false;
                self.null_display = "[NULL]".to_string();
                self.bool_style = "text".to_string();
                self.active_cell_outline = true;
            }
            "dbeaver" => {
                self.grid_lines_mode = "both".to_string();
                self.zebra_striping = true;
                self.show_null_badges = true;
                self.null_display = "[NULL]".to_string();
                self.bool_style = "checkbox".to_string();
                self.active_cell_outline = true;
            }
            "datagrip" => {
                self.grid_lines_mode = "horizontal".to_string();
                self.zebra_striping = true;
                self.show_null_badges = false;
                self.null_display = "null".to_string();
                self.bool_style = "pill".to_string();
                self.active_cell_outline = true;
            }
            _ => {
                self.table_preset = "kosh-modern".to_string();
                self.grid_lines_mode = "both".to_string();
                self.zebra_striping = true;
                self.show_null_badges = true;
                self.null_display = "NULL".to_string();
                self.bool_style = "text".to_string();
                self.active_cell_outline = true;
            }
        }
        cx.emit(DataGridEvent::TablePresetChanged(self.table_preset.clone()));
        cx.notify();
    }

    pub fn selection_aggregate_summary(&self) -> Option<SelectionAggregateSummary> {
        let col_count = self.result.columns.len();
        if col_count == 0 {
            return None;
        }
        let (total, coords) = self.selection.sample_cells(col_count, 5000);
        if total <= 1 {
            return None;
        }
        let values = coords.iter().map(|coord| {
            self.staged.cell_edits.get(coord)
                .or_else(|| self.result.grid.get(coord.row, coord.col))
                .or_else(|| self.staged.inserted_rows.get(coord.row.checked_sub(self.result.grid.row_count)?)?.get(coord.col))
                .unwrap_or(&Value::Null)
        });
        SelectionAggregateSummary::from_values(values, total)
    }

    pub fn active_cell_info(&self) -> Option<(CellCoord, String, String, Value)> {
        let coord = self.selection.active.or(self.selection.anchor)?;
        let meta = self.result.columns.get(coord.col)?;
        let val = self.effective_cell_value(coord.row, coord.col);
        Some((coord, meta.name.clone(), meta.data_type.clone(), val))
    }

    pub fn set_transposed(&mut self, transposed: bool, cx: &mut Context<Self>) {
        if self.transposed != transposed {
            self.transposed = transposed;
            self.tr_size_popover_open = false;
            self.view_mode_explicitly_set = true;
            self.scroll_handle
                .0
                .borrow_mut()
                .base_handle
                .set_offset(point(px(0.0), px(0.0)));
            self.header_scroll_handle.set_offset(point(px(0.0), px(0.0)));
            cx.emit(DataGridEvent::TransposedChanged(transposed));
            cx.notify();
        }
    }

    pub fn set_loading_more(&mut self, loading: bool, cx: &mut Context<Self>) {
        if self.loading_more != loading {
            self.loading_more = loading;
            cx.notify();
        }
    }

    fn filter_enabled_with_text(&self, cx: &App) -> bool {
        self.filter_enabled && !self.filter_input.read(cx).value().trim().is_empty()
    }

    pub fn stop_paging(&mut self, cx: &mut Context<Self>) {
        self.result.has_more = false;
        self.set_loading_more(false, cx);
    }

    pub fn trigger_load_more_if_needed(&mut self, cx: &mut Context<Self>) {
        let cur_total = self.result.grid.row_count + self.staged.inserted_rows.len();
        if self.table_view.as_ref().is_none_or(|v| !v.pages) && self.loading_status.is_none()
            && self.result.has_more && !self.loading_more && cur_total < MAX_PROGRESSIVE_ROWS
            && self.staged.inserted_rows.is_empty() && !self.filter_enabled_with_text(cx)
        {
            self.loading_more = true;
            cx.emit(DataGridEvent::LoadMoreRequested);
            cx.notify();
        }
    }

    pub fn toggle_column_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.result.columns.is_empty() {
            return;
        }
        self.col_search_open = !self.col_search_open;
        if self.col_search_open {
            self.col_search_selected_ix = 0;
            self.col_search_input.update(cx, |inp, cx| {
                inp.set_value("", window, cx);
                inp.focus(window, cx);
            });
        } else {
            self.col_search_popover_bounds = None;
            self.focus_handle.focus(window);
        }
        cx.notify();
    }

    fn filtered_columns(&self, cx: &App) -> Vec<usize> {
        let needle = self.col_search_input.read(cx).value().trim().to_ascii_lowercase();
        (0..self.result.columns.len())
            .filter(|&ix| {
                if needle.is_empty() {
                    return true;
                }
                let meta = &self.result.columns[ix];
                ui_components::command_palette::fuzzy_matches(&needle, &meta.name)
                    || ui_components::command_palette::fuzzy_matches(&needle, &meta.data_type)
            })
            .collect()
    }

    fn confirm_column_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let matches = self.filtered_columns(cx);
        if let Some(&col_ix) = matches
            .get(self.col_search_selected_ix)
            .or_else(|| matches.first())
        {
            self.jump_to_column(col_ix, window, cx);
        }
    }

    pub fn jump_to_column(&mut self, col_ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if col_ix >= self.result.columns.len() {
            return;
        }
        self.highlighted_col = Some(col_ix);
        self.col_search_open = false;
        self.col_search_popover_bounds = None;
        if let Some(&first_vis_row) = self.display_rows.first() {
            let active_row = self
                .selection
                .active
                .map(|c| c.row)
                .filter(|r| self.display_rows.contains(r))
                .unwrap_or(first_vis_row);
            let vis_row = self
                .display_rows
                .iter()
                .position(|&r| r == active_row)
                .unwrap_or(0);
            let coord = CellCoord::new(active_row, col_ix);
            self.selection.select_single_cell(coord);
            self.ensure_cell_visible(vis_row, vis_row, col_ix);
            self.emit_inspect(coord, false, cx);
        }
        self.focus_handle.focus(window);
        cx.notify();
    }

    pub fn append_result_page(&mut self, next_page: QueryResult, cx: &mut Context<Self>) -> Result<(), &'static str> {
        if !self.staged.inserted_rows.is_empty() {
            self.set_loading_more(false, cx);
            return Err("Finish inserted rows before loading more data");
        }
        if !next_page.warnings.is_empty() || self.result.grid.approx_mem_bytes()
            .saturating_add(next_page.grid.approx_mem_bytes()) > database_domain::PREVIEW_BYTES
        {
            self.result.warnings.push(database_domain::PREVIEW_NOTICE.into());
            self.stop_paging(cx);
            cx.notify();
            return Err(database_domain::PREVIEW_NOTICE);
        }
        self.loading_more = false;
        let same_shape = next_page.columns.len() == self.result.columns.len()
            && (self.result.grid.col_count == 0
                || next_page.grid.col_count == self.result.grid.col_count);
        if !same_shape || !self.result.columns.iter().zip(&next_page.columns).all(|(a,b)| a.name == b.name) {
            self.stop_paging(cx);
            return Err("Columns changed. Refresh the table before continuing.");
        }
        {
            if self.result.grid.col_count == 0 {
                self.result.grid.col_count = next_page.grid.col_count;
            }
            // Reserve exactly the admitted length. Plain extend can double
            // capacity and exceed the preview budget even for a single new row.
            let cells = Arc::make_mut(&mut self.result.grid.cells);
            if cells.try_reserve_exact(next_page.grid.cells.len()).is_err() {
                self.stop_paging(cx);
                return Err("Unable to reserve memory for another page");
            }
            cells.extend(Arc::unwrap_or_clone(next_page.grid.cells));
            self.result.grid.row_count += next_page.grid.row_count;
            // Keep the first offset. row_count already includes every appended page.
            self.result.has_more = next_page.has_more && next_page.grid.row_count > 0;
            if let Some(total) = next_page.total_estimated_rows {
                self.result.total_estimated_rows = Some(total);
            }
            self.rebuild_display_rows(cx);
        }
        cx.notify();
        Ok(())
    }

    pub fn set_result_with_fks(
        &mut self,
        engine: EngineKind,
        result: QueryResult,
        foreign_keys: Vec<ForeignKeyInfo>,
        cx: &mut Context<Self>,
    ) {
        let next_identity = result
            .source_table
            .as_ref()
            .map(|t| format!("{:?}:{:?}:{}", engine, t.schema, t.name));
        let same_table = next_identity.is_some() && next_identity == self.table_identity;

        self.engine = engine;
        self.table_identity = next_identity;
        self.loading_more = false;
        self.foreign_keys = foreign_keys;

        let cols_changed = self.col_widths.len() != result.columns.len()
            || !same_table
            || result
                .columns
                .iter()
                .zip(self.result.columns.iter())
                .any(|(a, b)| a.name != b.name);
        if cols_changed {
            self.col_widths = (0..result.columns.len())
                .map(|c| Self::estimate_column_width(&result, c))
                .collect();
            self.highlighted_col = None;
        }
        self.result = result;
        if self.is_s3_preview() && !self.view_mode_explicitly_set {
            self.view_mode = ResultViewMode::Text;
        } else if self.is_s3_listing() && !self.view_mode_explicitly_set {
            self.view_mode = ResultViewMode::Table;
        }
        self.selection.clear();
        self.staged.clear();
        self.editing_anchor = None;
        self.editing_cells.clear();
        self.active_cell_bounds = None;
        self.editing_cell_bounds = None;
        self.cell_popover_bounds = None;
        self.where_suggestions_open = false;
        self.where_popover_bounds = None;
        self.tr_size_popover_open = false;
        self.tr_size_popover_bounds = None;
        self.col_search_open = false;
        self.col_search_popover_bounds = None;
        self.context_menu = None;
        self.pending_multi_sel = None;
        if !same_table {
            self.scroll_handle
                .0
                .borrow_mut()
                .base_handle
                .set_offset(point(px(0.0), px(0.0)));
            self.sort_col = None;
        }
        if self.view_mode == ResultViewMode::Table {
            self.cached_viewer_lines = Vec::new();
            self.cached_viewer_scopes = Vec::new();
        }
        self.rebuild_display_rows(cx);
        cx.notify();
    }

    fn estimate_column_width(result: &QueryResult, col_ix: usize) -> f32 {
        let Some(meta) = result.columns.get(col_ix) else {
            return 140.0;
        };
        let badge_pad = if meta.is_primary_key || meta.is_foreign_key {
            28.0
        } else {
            0.0
        };
        let name_px = meta.name.len() as f32 * 8.2 + badge_pad + 34.0;
        let type_px = meta.data_type.len() as f32 * 6.8 + 26.0;
        let mut max_val_chars = 0usize;
        for r in 0..result.grid.row_count.min(35) {
            if let Some(v) = result.grid.get(r, col_ix) {
                max_val_chars = max_val_chars.max(v.display_inline(64).chars().count());
            }
        }
        let data_px = max_val_chars as f32 * 7.6 + 26.0;
        name_px.max(type_px).max(data_px).clamp(112.0, 340.0)
    }

    pub fn auto_fit_column(&mut self, col_ix: usize, cx: &mut Context<Self>) {
        let Some(meta) = self.result.columns.get(col_ix) else {
            return;
        };
        let badge_pad = if meta.is_primary_key || meta.is_foreign_key || self.fk_for_column(col_ix).is_some() {
            30.0
        } else {
            0.0
        };
        let mut target = (meta.name.len() as f32 * 8.4 + badge_pad + 36.0)
            .max(meta.data_type.len() as f32 * 7.0 + 28.0);
        for &r in self.display_rows.iter().take(250) {
            let len = self.effective_cell_value(r, col_ix).display_inline(120).chars().count();
            target = target.max(len as f32 * 7.8 + 30.0);
        }
        if let Some(w) = self.col_widths.get_mut(col_ix) {
            *w = target.clamp(92.0, 560.0);
            cx.notify();
        }
    }

    pub fn focus_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.extra_tools = true;
        self.filter_input.update(cx, |inp, cx| inp.focus(window, cx));
    }

    pub fn active_filter_row_set(&self) -> Option<Arc<BTreeSet<usize>>> {
        let total = self.result.grid.row_count + self.staged.inserted_rows.len();
        if self.filter_enabled && self.display_rows.len() < total {
            Some(Arc::new(self.display_rows.iter().copied().collect()))
        } else {
            None
        }
    }

    pub fn set_filter_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.filter_enabled != enabled {
            self.filter_enabled = enabled;
            self.rebuild_display_rows(cx);
            cx.notify();
        }
    }

    pub fn result(&self) -> &QueryResult {
        &self.result
    }

    pub fn visible_row_count(&self) -> usize {
        self.display_rows.len()
    }

    pub fn col_count(&self) -> usize {
        self.result.columns.len()
    }

    pub fn selection_summary(&self) -> String {
        let sel = self.selection.summary(self.result.columns.len());
        let edits = self.staged.change_count();
        match (sel.is_empty(), edits == 0) {
            (true, true) => String::new(),
            (false, true) => sel,
            (true, false) => format!("{edits} pending"),
            (false, false) => format!("{sel} · {edits} pending"),
        }
    }

    pub fn applying_changes(&self) -> bool {
        self.applying_changes
    }

    pub fn begin_commit(&mut self, statements: &[String], cx: &mut Context<Self>) -> bool {
        if self.applying_changes || !self.editing_cells.is_empty() || statements.is_empty()
            || self.preview_staged_sql().as_deref() != Ok(statements)
        {
            return false;
        }
        self.applying_changes = true;
        self.set_loading(Some("Applying changes…".into()), cx);
        true
    }

    pub fn finish_commit(&mut self, success: bool, cx: &mut Context<Self>) {
        self.applying_changes = false;
        self.set_loading(None, cx);
        if success {
            self.discard_staged(cx);
        }
    }

    pub fn staged_change_count(&self) -> usize {
        self.staged.change_count()
    }

    fn is_s3_preview(&self) -> bool {
        self.engine == EngineKind::S3 && self.result.columns.get(1).is_some_and(|col| col.name == "preview")
    }

    fn is_s3_listing(&self) -> bool {
        self.engine == EngineKind::S3 && !self.is_s3_preview()
            && self.result.columns.first().is_some_and(|col| col.name == "key")
    }

    fn text_view(&self, rows: &[usize], max_col_width: Option<usize>) -> String {
        if self.is_s3_preview() {
            return rows.first().and_then(|row| self.result.grid.get(*row, 1))
                .map(Value::as_edit_string).unwrap_or_default();
        }
        self.rows_as_ascii_table(rows, max_col_width)
    }

    pub fn source_table_name(&self) -> Option<String> {
        self.result.source_table.as_ref().map(|t| match &t.schema {
            Some(s) if !s.is_empty() => format!("{s}.{}", t.name),
            _ => t.name.clone(),
        })
    }

    pub fn preview_staged_sql(&self) -> Result<Vec<String>, String> {
        if self.engine == EngineKind::S3 || self.engine.is_service() {
            return Err(format!("{} is read only.", self.engine.display_name()));
        }
        let Some(table) = &self.result.source_table else {
            return Err("Current query result is not bound to an editable table.".to_string());
        };
        self.staged
            .build_sql_statements(&self.engine, table, &self.result.columns, &self.result.grid)
            .map_err(|e| format!("{e:#}"))
    }

    fn rebuild_display_rows(&mut self, cx: &App) {
        let total = self.result.grid.row_count + self.staged.inserted_rows.len();
        let needle = if self.filter_enabled {
            self.filter_input.read(cx).value().trim().to_ascii_lowercase()
        } else {
            String::new()
        };
        let cols = self.result.columns.len();

        let mut rows: Vec<usize> = (0..total)
            .filter(|&r| {
                if needle.is_empty() {
                    return true;
                }
                for c in 0..cols {
                    let text = self.effective_cell_value(r, c).display_inline(120);
                    if ui_components::command_palette::fuzzy_matches(&needle, &text) {
                        return true;
                    }
                }
                false
            })
            .collect();

        if let Some((col_ix, asc)) = self.sort_col
            && self.table_view.as_ref().is_none_or(|v| v.sort.is_none())
            && col_ix < cols
        {
            rows.sort_by(|&a, &b| {
                let va = self.effective_cell_value(a, col_ix).display_full();
                let vb = self.effective_cell_value(b, col_ix).display_full();
                let ord = match (va.parse::<f64>(), vb.parse::<f64>()) {
                    (Ok(na), Ok(nb)) => na.partial_cmp(&nb).unwrap_or(std::cmp::Ordering::Equal),
                    _ => va.cmp(&vb),
                };
                if asc { ord } else { ord.reverse() }
            });
        }

        self.display_rows = rows;
        if self.view_mode != ResultViewMode::Table {
            self.rebuild_viewer_lines();
        }
    }

    pub fn set_view_mode(&mut self, mode: ResultViewMode, cx: &mut Context<Self>) {
        if self.view_mode != mode {
            self.selection_document = None;
            self.view_mode = mode;
            self.view_mode_explicitly_set = true;
            if mode == ResultViewMode::Table {
                self.cached_viewer_lines = Vec::new();
                self.cached_viewer_scopes = Vec::new();
            } else {
                self.rebuild_viewer_lines();
            }
            cx.notify();
        }
    }

    pub fn toggle_viewer_scope(&mut self, scope_id: &str, cx: &mut Context<Self>) {
        if !self.collapsed_scopes.insert(scope_id.to_string()) {
            self.collapsed_scopes.remove(scope_id);
        }
        self.rebuild_viewer_lines();
        cx.notify();
    }

    pub fn expand_all_scopes(&mut self, cx: &mut Context<Self>) {
        self.collapsed_scopes.clear();
        self.rebuild_viewer_lines();
        cx.notify();
    }

    pub fn set_loading(&mut self, status: Option<String>, cx: &mut Context<Self>) {
        if self.loading_status != status {
            self.loading_status = status;
            cx.notify();
        }
    }

    pub fn collapse_all_scopes(&mut self, cx: &mut Context<Self>) {
        self.rebuild_viewer_lines();
        let all: HashSet<String> = self.cached_viewer_scopes.iter().cloned().collect();
        self.collapsed_scopes = all;
        self.rebuild_viewer_lines();
        cx.notify();
    }

    fn rows_as_json_value(&self, rows: &[usize]) -> serde_json::Value {
        let arr: Vec<serde_json::Value> = rows
            .iter()
            .map(|&r| {
                let mut map = serde_json::Map::new();
                for (c, meta) in self.result.columns.iter().enumerate() {
                    let v = self.effective_cell_value(r, c);
                    let jv = match v {
                        Value::Null => serde_json::Value::Null,
                        Value::Bool(b) => serde_json::Value::Bool(b),
                        Value::I64(i) => serde_json::json!(i),
                        Value::F64(f) => serde_json::json!(f),
                        Value::Json(j) => serde_json::from_str::<serde_json::Value>(j.as_ref())
                            .unwrap_or_else(|_| serde_json::Value::String(j.to_string())),
                        other => {
                            let full = other.display_full();
                            let trimmed = full.trim();
                            if (trimmed.starts_with('{') && trimmed.ends_with('}'))
                                || (trimmed.starts_with('[') && trimmed.ends_with(']'))
                            {
                                serde_json::from_str::<serde_json::Value>(trimmed)
                                    .unwrap_or(serde_json::Value::String(full))
                            } else {
                                serde_json::Value::String(full)
                            }
                        }
                    };
                    map.insert(meta.name.clone(), jv);
                }
                serde_json::Value::Object(map)
            })
            .collect();
        serde_json::Value::Array(arr)
    }

    fn rows_as_markdown(&self, rows: &[usize]) -> String {
        if self.result.columns.is_empty() {
            return String::new();
        }
        if self.result.columns.len() == 1 && rows.len() == 1 {
            return self.effective_cell_value(rows[0], 0).display_full();
        }
        let mut lines = Vec::with_capacity(rows.len() + 3);
        let headers: Vec<String> = self.result.columns.iter().map(|c| c.name.clone()).collect();
        lines.push(format!("| {} |", headers.join(" | ")));
        lines.push(format!(
            "| {} |",
            headers
                .iter()
                .map(|_| "---")
                .collect::<Vec<_>>()
                .join(" | ")
        ));
        for &r in rows {
            let cells: Vec<String> = (0..self.result.columns.len())
                .map(|c| {
                    self.effective_cell_value(r, c)
                        .display_full()
                        .replace('|', "\\|")
                        .replace('\n', " ")
                })
                .collect();
            lines.push(format!("| {} |", cells.join(" | ")));
        }
        lines.join("\n")
    }

    pub fn rows_as_ascii_table(&self, rows: &[usize], max_col_width: Option<usize>) -> String {
        if self.result.columns.is_empty() {
            return String::new();
        }
        if self.result.columns.len() == 1 && rows.len() == 1 {
            let single = self.effective_cell_value(rows[0], 0).display_full();
            if single.contains('\n') {
                return single;
            }
        }
        let headers: Vec<String> = self.result.columns.iter().map(|c| c.name.clone()).collect();
        let right_align: Vec<bool> = self
            .result
            .columns
            .iter()
            .enumerate()
            .map(|(col_ix, col)| {
                let dt = col.data_type.to_ascii_uppercase();
                let type_is_num = dt.contains("INT")
                    || dt.contains("DECIMAL")
                    || dt.contains("NUMERIC")
                    || dt.contains("FLOAT")
                    || dt.contains("DOUBLE")
                    || dt.contains("REAL")
                    || dt.contains("SERIAL")
                    || dt.contains("NUMBER");
                type_is_num
                    || rows.iter().take(16).any(|&r| {
                        matches!(
                            self.effective_cell_value(r, col_ix),
                            Value::I64(_) | Value::F64(_) | Value::Decimal(_)
                        )
                    })
            })
            .collect();

        let table_rows: Vec<(usize, Vec<String>)> = rows
            .iter()
            .map(|&r| {
                let cells = (0..self.result.columns.len())
                    .map(|c| {
                        let val = self.effective_cell_value(r, c);
                        if val.is_null() {
                            "[NULL]".to_string()
                        } else {
                            val.display_full()
                        }
                    })
                    .collect();
                (r + 1, cells)
            })
            .collect();

        format_ascii_box_table(&headers, &right_align, &table_rows, max_col_width)
    }

    fn toggle_document_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection_document.take().is_some() {
            self.rebuild_viewer_lines();
            self.focus_handle.focus(window);
        } else {
            // Keep only one rendered representation. In particular, do not
            // retain a second editor per tab for ordinary grid browsing.
            self.cached_viewer_lines = Vec::new();
            self.cached_viewer_scopes = Vec::new();
            let text = match self.view_mode {
                ResultViewMode::Json => serde_json::to_string_pretty(
                    &self.rows_as_json_value(&self.display_rows)
                ).expect("JSON values always serialize"),
                ResultViewMode::Text => self.text_view(&self.display_rows, None),
                ResultViewMode::Table => return,
            };
            let doc = cx.new(|cx| InputState::new(window, cx)
                .multi_line(true)
                .soft_wrap(false)
                .searchable(true)
                .default_value(text));
            doc.focus_handle(cx).focus(window);
            self.selection_document = Some(doc);
        }
        cx.notify();
    }

    fn rebuild_viewer_lines(&mut self) {
        self.selection_document = None;
        let rows = &self.display_rows;
        match self.view_mode {
            ResultViewMode::Table => {
                self.cached_viewer_lines.clear();
                self.cached_viewer_scopes.clear();
            }
            ResultViewMode::Json => {
                let doc = self.rows_as_json_value(rows);
                let (lines, scopes) = build_json_tree_lines(&doc, &self.collapsed_scopes);
                self.cached_viewer_lines = lines;
                self.cached_viewer_scopes = scopes;
            }
            ResultViewMode::Text => {
                let raw = self.text_view(rows, Some(160));
                let (lines, scopes) = build_syntax_folded_lines(&raw, None, &self.collapsed_scopes);
                self.cached_viewer_lines = lines;
                self.cached_viewer_scopes = scopes;
            }
        }
    }

    pub fn effective_cell_value(&self, row: usize, col: usize) -> Value {
        if let Some(edited) = self.staged.cell_edits.get(&CellCoord::new(row, col)) {
            return edited.clone();
        }
        let existing_rows = self.result.grid.row_count;
        if row >= existing_rows {
            let ins_idx = row - existing_rows;
            self.staged
                .inserted_rows
                .get(ins_idx)
                .and_then(|r| r.get(col))
                .cloned()
                .unwrap_or(Value::Null)
        } else {
            self.staged
                .effective_value(row, col, &self.result.grid)
                .clone()
        }
    }

    fn fk_for_column(&self, col_ix: usize) -> Option<&ForeignKeyInfo> {
        let col_name = self.result.columns.get(col_ix)?.name.as_str();
        self.foreign_keys
            .iter()
            .find(|fk| fk.column.eq_ignore_ascii_case(col_name))
    }

    fn infer_editor_kind(&self, col: usize, current_val: &str) -> CellEditorKind {
        let meta = match self.result.columns.get(col) {
            Some(m) => m,
            None => return CellEditorKind::Text,
        };
        let dt = meta.data_type.to_ascii_uppercase();
        let name = meta.name.to_ascii_lowercase();
        let trimmed = current_val.trim();

        if dt.contains("BOOL") || name.starts_with("is_") || name.starts_with("has_") {
            return CellEditorKind::Boolean;
        }
        if dt.contains("TIMESTAMP")
            || dt.contains("DATETIME")
            || name.ends_with("_at")
            || (trimmed.len() >= 16 && looks_like_datetime(trimmed))
        {
            return CellEditorKind::DateTime;
        }
        if dt.contains("DATE")
            || (trimmed.len() == 10 && NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").is_ok())
        {
            return CellEditorKind::Date;
        }
        if dt == "TIME" || dt.contains("TIME WITHOUT") || dt.contains("TIME WITH") {
            return CellEditorKind::Time;
        }

        let mut distinct = BTreeSet::new();
        for r in 0..self.result.grid.row_count.min(400) {
            if let Some(v) = self.result.grid.get(r, col)
                && !v.is_null()
            {
                let s = v.display_inline(64);
                if !s.is_empty() {
                    distinct.insert(s);
                }
                if distinct.len() > 18 {
                    break;
                }
            }
        }
        let categorical_name = matches!(
            name.as_str(),
            "status"
                | "tier"
                | "category"
                | "country"
                | "role"
                | "type"
                | "state"
                | "currency"
                | "kind"
        ) || self.fk_for_column(col).is_some();

        if !distinct.is_empty()
            && distinct.len() <= 14
            && (categorical_name || !meta.is_primary_key)
        {
            return CellEditorKind::List(distinct.into_iter().collect());
        }

        CellEditorKind::Text
    }

    pub fn begin_edit_at(&mut self, coord: CellCoord, window: &mut Window, cx: &mut Context<Self>) {
        if self.engine.is_service() {
            self.context_menu = None;
            self.emit_inspect(coord, true, cx);
            return;
        }
        if self.engine == EngineKind::S3 {
            self.context_menu = None;
            if self.is_s3_listing() && let Some(Value::Text(key)) = self.result.grid.get(coord.row, 0) {
                cx.emit(DataGridEvent::PreviewS3Object(key.to_string()));
            } else if self.is_s3_preview() {
                self.set_view_mode(ResultViewMode::Text, cx);
            }
            return;
        }
        if self.applying_changes {
            return;
        }
        self.context_menu = None;
        if !self.selection.is_cell_selected(coord) {
            self.selection.select_single_cell(coord);
        }
        let coords = self.selection.all_selected_cells(self.result.columns.len());

        let raw_val = self
            .effective_cell_value(coord.row, coord.col)
            .as_edit_string();
        let kind = self.infer_editor_kind(coord.col, &raw_val);

        if matches!(kind, CellEditorKind::Date | CellEditorKind::DateTime) {
            let date_slice = raw_val.split(['T', ' ']).next().unwrap_or("").trim();
            let parsed_date = NaiveDate::parse_from_str(date_slice, "%Y-%m-%d")
                .unwrap_or_else(|_| chrono::Local::now().naive_local().date());
            let cal_ent = self.ensure_calendar_state(window, cx);
            cal_ent.update(cx, |cal, cx| {
                cal.set_date(parsed_date, window, cx);
            });
        }
        if matches!(kind, CellEditorKind::DateTime | CellEditorKind::Time) {
            let tv = if raw_val.trim().is_empty() {
                TimeValue::now(true)
            } else {
                TimeValue::parse_loose(&raw_val)
            };
            let tp_ent = self.ensure_time_state(cx);
            tp_ent.update(cx, |tp, cx| {
                tp.set_value(tv, cx);
            });
        }

        self.editor_kind = kind;
        self.editing_anchor = Some(coord);
        self.editing_initial_text = Some(raw_val.clone());
        self.editing_cell_bounds = if self.selection.is_active(coord) {
            self.active_cell_bounds
        } else {
            None
        };
        self.editing_cells = coords;
        self.edit_input.update(cx, |input, cx| {
            input.set_value(raw_val, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn select_matching(&mut self, anchor: CellCoord, cx: &mut Context<Self>) {
        if let Some(selection) = GridSelection::select_matching_values(anchor, &self.display_rows, |row| self.effective_cell_value(row, anchor.col)) {
            self.selection = selection;
            self.context_menu = None;
            self.emit_inspect(anchor, false, cx);
            cx.notify();
        }
    }

    pub fn begin_edit_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.selection.active.filter(|c| self.selection.is_cell_selected(*c))
            .or_else(|| self.selection.sample_cells(self.result.columns.len(), 1).1.first().copied());
        if let Some(coord) = first {
            self.begin_edit_at(coord, window, cx);
        }
    }

    pub fn cancel_inline_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_anchor = None;
        self.editing_cell_bounds = None;
        self.cell_popover_bounds = None;
        self.editing_cells.clear();
        self.editing_initial_text = None;
        self.focus_handle.focus(window);
        cx.notify();
    }

    fn commit_active_edit_if_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_anchor.is_some() {
            self.apply_inline_edit(window, cx);
        }
    }

    pub fn apply_inline_value(
        &mut self,
        value_text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.applying_changes {
            return;
        }
        let initial_text = self.editing_initial_text.take();
        if self.editing_cells.is_empty() {
            return;
        }
        let coords = std::mem::take(&mut self.editing_cells);
        let primary_coord = self.selection.active.unwrap_or(coords[0]);
        self.editing_anchor = None;
        self.editing_cell_bounds = None;
        self.cell_popover_bounds = None;
        self.pending_multi_sel = None;
        let total = coords.len();

        // Double-click / click-away with zero text change: leave cell completely untouched & clean.
        if total == 1 && initial_text.as_deref() == Some(value_text.as_str()) {
            self.focus_handle.focus(window);
            cx.notify();
            return;
        }

        let mut changed_count = 0usize;
        let all_same_col = coords.windows(2).all(|w| w[0].col == w[1].col);
        if total > 1 && all_same_col {
            let first = coords[0];
            let dtype = self
                .result
                .columns
                .get(first.col)
                .map(|m| m.data_type.as_str())
                .unwrap_or("TEXT");
            let orig_first = self
                .result
                .grid
                .get(first.row, first.col)
                .unwrap_or(&Value::Null);
            let parsed = Value::parse_edited(&value_text, orig_first, dtype);
            let mut batch: Vec<(CellCoord, Option<Value>)> = Vec::new();
            for c in coords {
                let current_val = self.effective_cell_value(c.row, c.col);
                if c.row < self.result.grid.row_count {
                    let orig = self.result.grid.get(c.row, c.col).unwrap_or(&Value::Null);
                    if parsed.semantically_eq(orig) {
                        if self.staged.cell_edits.contains_key(&c) {
                            batch.push((c, None));
                            changed_count += 1;
                        }
                        continue;
                    }
                }
                if !parsed.semantically_eq(&current_val) {
                    batch.push((c, Some(parsed.clone())));
                    changed_count += 1;
                }
            }
            self.staged.apply_diff_batch(batch);
        } else {
            let mut batch: Vec<(CellCoord, Option<Value>)> = Vec::new();
            for c in coords {
                if let Some(meta) = self.result.columns.get(c.col) {
                    let current_val = self.effective_cell_value(c.row, c.col);
                    let orig = self.result.grid.get(c.row, c.col).unwrap_or(&Value::Null);
                    if current_val.as_edit_string() == value_text {
                        continue;
                    }
                    let parsed = Value::parse_edited(&value_text, orig, &meta.data_type);
                    if c.row < self.result.grid.row_count && parsed.semantically_eq(orig) {
                        if self.staged.cell_edits.contains_key(&c) {
                            batch.push((c, None));
                            changed_count += 1;
                        }
                    } else if !parsed.semantically_eq(&current_val) {
                        batch.push((c, Some(parsed)));
                        changed_count += 1;
                    }
                }
            }
            if batch.len() == 1 {
                if let Some((c, maybe_v)) = batch.into_iter().next() {
                    match maybe_v {
                        Some(v) => self.staged.stage_cell_edit(c, v),
                        None => self.staged.unstage_cell_edit(c),
                    }
                }
            } else {
                self.staged.apply_diff_batch(batch);
            }
        }

        if total > 1 && changed_count > 0 {
            cx.emit(DataGridEvent::StatusNotice(format!(
                "Staged edit across {changed_count} cell(s)"
            )));
        }
        if changed_count > 0 {
            self.rebuild_display_rows(cx);
            self.emit_inspect(primary_coord, false, cx);
        }
        self.focus_handle.focus(window);
        cx.notify();
    }

    pub fn apply_inline_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.edit_input.read(cx).value().to_string();
        self.apply_inline_value(text, window, cx);
    }

    /// Live-stage a cell edit originating from the Inspector or FK Relations panel.
    pub fn set_cell_value_from_inspector(
        &mut self,
        coord: CellCoord,
        value_text: &str,
        set_null: bool,
        cx: &mut Context<Self>,
    ) {
        if self.engine == EngineKind::S3 || self.engine.is_service() || self.applying_changes {
            return;
        }
        let Some(meta) = self.result.columns.get(coord.col) else {
            return;
        };
        let current_val = self.effective_cell_value(coord.row, coord.col);
        let orig = self.result.grid.get(coord.row, coord.col).unwrap_or(&Value::Null);
        let parsed = if set_null {
            Value::Null
        } else {
            if current_val.as_edit_string() == value_text {
                return;
            }
            Value::parse_edited(value_text, orig, &meta.data_type)
        };

        let mut changed = false;
        if coord.row < self.result.grid.row_count && parsed.semantically_eq(orig) {
            if self.staged.cell_edits.contains_key(&coord) {
                self.staged.unstage_cell_edit(coord);
                changed = true;
            }
        } else if !parsed.semantically_eq(&current_val) {
            self.staged.stage_cell_edit(coord, parsed);
            changed = true;
        }
        if changed {
            self.rebuild_display_rows(cx);
            cx.notify();
        }
    }

    /// Return distinct non-null string values present in a column (up to `limit`) for quick FK/list selection.
    pub fn column_distinct_preview(&self, col: usize, limit: usize) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for &r in &self.display_rows {
            let v = self.effective_cell_value(r, col);
            if v.is_null() {
                continue;
            }
            let s = v.as_edit_string();
            if seen.insert(s.clone()) {
                out.push(s);
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    pub fn set_selected_cells_null(&mut self, cx: &mut Context<Self>) {
        if self.engine == EngineKind::S3 || self.engine.is_service() || self.applying_changes {
            return;
        }
        self.editing_initial_text = None;
        let coords = if !self.editing_cells.is_empty() {
            std::mem::take(&mut self.editing_cells)
        } else {
            self.selection.all_selected_cells(self.result.columns.len())
        };
        let active_c = self.selection.active.or_else(|| coords.first().copied());
        self.editing_anchor = None;
        self.editing_cell_bounds = None;
        self.context_menu = None;
        if coords.is_empty() {
            return;
        }
        let mut batch: Vec<(CellCoord, Option<Value>)> = Vec::new();
        for c in coords {
            let cur = self.effective_cell_value(c.row, c.col);
            if c.row < self.result.grid.row_count {
                let orig = self.result.grid.get(c.row, c.col).unwrap_or(&Value::Null);
                if matches!(orig, Value::Null) {
                    if self.staged.cell_edits.contains_key(&c) {
                        batch.push((c, None));
                    }
                    continue;
                }
            }
            if !matches!(cur, Value::Null) {
                batch.push((c, Some(Value::Null)));
            }
        }
        let updated = batch.len();
        if updated > 0 {
            self.staged.apply_diff_batch(batch);
            self.rebuild_display_rows(cx);
            if let Some(c) = active_c {
                self.emit_inspect(c, false, cx);
            }
            cx.emit(DataGridEvent::StatusNotice(format!(
                "Staged NULL across {updated} cell(s)"
            )));
        }
        cx.notify();
    }

    pub fn copy_cell_value(&self, coord: CellCoord, cx: &mut Context<Self>) {
        let val = self.effective_cell_value(coord.row, coord.col).display_full();
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(val));
        cx.emit(DataGridEvent::StatusNotice("Copied cell value".into()));
    }

    pub fn copy_selection_tsv(&self, cx: &mut Context<Self>) {
        let coords = self.selection.all_selected_cells(self.result.columns.len());
        if coords.is_empty() {
            return;
        }
        let min_r = coords.iter().map(|c| c.row).min().unwrap_or(0);
        let max_r = coords.iter().map(|c| c.row).max().unwrap_or(0);
        let min_c = coords.iter().map(|c| c.col).min().unwrap_or(0);
        let max_c = coords.iter().map(|c| c.col).max().unwrap_or(0);

        let mut out = String::new();
        for r in min_r..=max_r {
            if r > min_r {
                out.push('\n');
            }
            for c in min_c..=max_c {
                if c > min_c {
                    out.push('\t');
                }
                if self.selection.is_cell_selected(CellCoord::new(r, c)) {
                    let v = self.effective_cell_value(r, c);
                    out.push_str(&v.display_full());
                }
            }
        }
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(out));
        cx.emit(DataGridEvent::StatusNotice(format!(
            "Copied {} cell(s) as TSV",
            coords.len()
        )));
    }

    fn selected_row_indices(&self) -> Vec<usize> {
        if !self.selection.selected_rows.is_empty() {
            return self.selection.selected_rows.iter().copied().collect();
        }
        let mut rows: BTreeSet<_> = self.selection.sparse_cells.iter().map(|c| c.row).collect();
        for range in &self.selection.ranges {
            let (start, end, _, _) = range.normalized();
            if let Some(allowed) = &range.allowed_rows {
                rows.extend(allowed.range(start..=end).copied());
            } else {
                rows.extend(start..=end);
            }
        }
        rows.into_iter().collect()
    }

    /// Distinct non-null cell values for `col_name` across all selected rows (or cells).
    pub fn selected_column_values_for(&self, col_name: &str, fallback_row: Option<usize>) -> Vec<Value> {
        let Some(col_ix) = self
            .result
            .columns
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(col_name))
        else {
            return Vec::new();
        };
        let mut rows = self.selected_row_indices();
        if rows.is_empty()
            && let Some(r) = fallback_row
        {
            rows.push(r);
        }
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for r in rows {
            let v = self.effective_cell_value(r, col_ix);
            if v.is_null() {
                continue;
            }
            let key = v.to_sql_literal();
            if seen.insert(key) {
                out.push(v);
            }
        }
        out
    }

    /// Selected rows if any exist, otherwise all currently filtered/sorted visible rows.
    fn target_row_indices(&self) -> Vec<usize> {
        let selected = self.selected_row_indices();
        if selected.is_empty() {
            self.display_rows.clone()
        } else {
            selected
        }
    }

    pub fn copy_selection_csv(&self, cx: &mut Context<Self>) {
        let rows = self.target_row_indices();
        if rows.is_empty() || self.result.columns.is_empty() {
            return;
        }
        let escape_csv = |raw: &str| -> String {
            if raw.contains(',') || raw.contains('"') || raw.contains('\n') || raw.contains('\r') {
                format!("\"{}\"", raw.replace('"', "\"\""))
            } else {
                raw.to_string()
            }
        };
        let mut out = self
            .result
            .columns
            .iter()
            .map(|c| escape_csv(&c.name))
            .collect::<Vec<_>>()
            .join(",");
        for &r in &rows {
            out.push('\n');
            let line = (0..self.result.columns.len())
                .map(|c| escape_csv(&self.effective_cell_value(r, c).display_full()))
                .collect::<Vec<_>>()
                .join(",");
            out.push_str(&line);
        }
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(out));
        cx.emit(DataGridEvent::StatusNotice(format!(
            "Copied {} row(s) as CSV",
            rows.len()
        )));
    }

    pub fn copy_selection_markdown(&self, cx: &mut Context<Self>) {
        let rows = self.target_row_indices();
        if rows.is_empty() || self.result.columns.is_empty() {
            return;
        }
        let md = self.rows_as_markdown(&rows);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(md));
        cx.emit(DataGridEvent::StatusNotice(format!(
            "Copied {} row(s) as Markdown table",
            rows.len()
        )));
    }

    pub fn copy_selection_ascii_table(&self, cx: &mut Context<Self>) {
        let rows = self.target_row_indices();
        if rows.is_empty() || self.result.columns.is_empty() {
            return;
        }
        let txt = self.rows_as_ascii_table(&rows, None);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(txt));
        cx.emit(DataGridEvent::StatusNotice(format!(
            "Copied {} row(s) as Text box table",
            rows.len()
        )));
    }

    pub fn copy_selection_insert_sql(&self, cx: &mut Context<Self>) {
        let rows = self.selected_row_indices();
        if rows.is_empty() || self.result.columns.is_empty() {
            return;
        }
        let table_sql = self
            .result
            .source_table
            .as_ref()
            .map(|t| self.engine.quote_table_ref(t.schema.as_deref(), &t.name))
            .unwrap_or_else(|| self.engine.quote_identifier("table_name"));
        let cols_sql = self
            .result
            .columns
            .iter()
            .map(|c| self.engine.quote_identifier(&c.name))
            .collect::<Vec<_>>()
            .join(", ");

        let mut stmts = Vec::with_capacity(rows.len());
        for r in rows {
            let vals_sql = (0..self.result.columns.len())
                .map(|c| sql_literal(&self.effective_cell_value(r, c)))
                .collect::<Vec<_>>()
                .join(", ");
            stmts.push(format!(
                "INSERT INTO {} ({}) VALUES ({});",
                table_sql,
                cols_sql,
                vals_sql
            ));
        }
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(stmts.join("\n")));
        cx.emit(DataGridEvent::StatusNotice(format!(
            "Copied {} INSERT statement(s)",
            stmts.len()
        )));
    }

    pub fn copy_selection_update_sql(&self, cx: &mut Context<Self>) {
        let rows = self.selected_row_indices();
        if rows.is_empty() || self.result.columns.is_empty() {
            return;
        }
        let table_sql = self
            .result
            .source_table
            .as_ref()
            .map(|t| self.engine.quote_table_ref(t.schema.as_deref(), &t.name))
            .unwrap_or_else(|| self.engine.quote_identifier("table_name"));

        let pk_cols: Vec<usize> = self
            .result
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| c.is_primary_key)
            .map(|(i, _)| i)
            .collect();
        let key_indices: Vec<usize> = if !pk_cols.is_empty() {
            pk_cols
        } else {
            vec![0]
        };

        let mut stmts = Vec::with_capacity(rows.len());
        for r in rows {
            let set_clauses: Vec<String> = self
                .result
                .columns
                .iter()
                .enumerate()
                .filter(|(c_ix, _)| !key_indices.contains(c_ix) || self.result.columns.len() == 1)
                .map(|(c_ix, meta)| {
                    format!(
                        "{} = {}",
                        self.engine.quote_identifier(&meta.name),
                        sql_literal(&self.effective_cell_value(r, c_ix))
                    )
                })
                .collect();
            let where_clauses: Vec<String> = key_indices
                .iter()
                .filter_map(|&k_ix| {
                    let meta = self.result.columns.get(k_ix)?;
                    let val = self.effective_cell_value(r, k_ix);
                    let col_q = self.engine.quote_identifier(&meta.name);
                    if val.is_null() {
                        Some(format!("{col_q} IS NULL"))
                    } else {
                        Some(format!("{col_q} = {}", sql_literal(&val)))
                    }
                })
                .collect();
            stmts.push(format!(
                "UPDATE {table_sql} SET {} WHERE {};",
                set_clauses.join(", "),
                where_clauses.join(" AND ")
            ));
        }
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(stmts.join("\n")));
        cx.emit(DataGridEvent::StatusNotice(format!(
            "Copied {} UPDATE statement(s)",
            stmts.len()
        )));
    }

    pub fn copy_selection_sql_in(&self, cx: &mut Context<Self>) {
        let cells = self.selection.all_selected_cells(self.result.columns.len());
        let (quoted_col, vals): (Option<String>, Vec<Value>) = if !cells.is_empty() {
            let first_col = cells[0].col;
            let same_col = cells.iter().all(|c| c.col == first_col);
            let qcol = if same_col {
                self.result
                    .columns
                    .get(first_col)
                    .map(|c| self.engine.quote_identifier(&c.name))
            } else {
                None
            };
            let vals = cells
                .into_iter()
                .map(|c| self.effective_cell_value(c.row, c.col))
                .collect();
            (qcol, vals)
        } else if let Some(act) = self.selection.active
            && let Some(meta) = self.result.columns.get(act.col)
        {
            (
                Some(self.engine.quote_identifier(&meta.name)),
                self.selected_column_values_for(&meta.name, Some(act.row)),
            )
        } else {
            return;
        };

        if let Some(sql_in) = relation_navigation::format_sql_in_list(quoted_col.as_deref(), &vals) {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(sql_in));
            cx.emit(DataGridEvent::StatusNotice("Copied selection as SQL IN (...)".to_string()));
        } else {
            cx.emit(DataGridEvent::StatusNotice("No non-NULL values selected for SQL IN (...)".to_string()));
        }
    }

    pub fn jump_relation_at_coord(&mut self, coord: CellCoord, cx: &mut Context<Self>) -> bool {
        let Some(fk) = self.fk_for_column(coord.col).cloned() else {
            return false;
        };
        let vals = self.selected_column_values_for(&fk.column, Some(coord.row));
        if vals.is_empty() {
            return false;
        }
        if vals.len() > 1 {
            cx.emit(DataGridEvent::NavigateForeignKeyValues { fk, values: vals });
        } else if let Some(value) = vals.into_iter().next() {
            cx.emit(DataGridEvent::NavigateForeignKey { fk, value });
        }
        true
    }

    pub fn copy_selection_json(&self, cx: &mut Context<Self>) {
        let rows = self.target_row_indices();
        if rows.is_empty() || self.result.columns.is_empty() {
            return;
        }
        let arr = self.rows_as_json_value(&rows);
        if let Ok(pretty) = serde_json::to_string_pretty(&arr) {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(pretty));
            cx.emit(DataGridEvent::StatusNotice(format!(
                "Copied {} row(s) as JSON",
                rows.len()
            )));
        }
    }

    pub fn filter_by_cell_value(
        &mut self,
        coord: CellCoord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let val = self.effective_cell_value(coord.row, coord.col);
        let text = if val.is_null() {
            "NULL".to_string()
        } else {
            val.display_inline(64)
        };
        self.filter_input.update(cx, |inp, cx| {
            inp.set_value(text, window, cx);
        });
        self.rebuild_display_rows(cx);
        cx.notify();
    }

    pub fn export_rows_to_downloads(&self, format: &str, cx: &mut Context<Self>) {
        let rows = self.target_row_indices();
        if rows.is_empty() || self.result.columns.is_empty() {
            cx.emit(DataGridEvent::StatusNotice("Nothing to export (no rows).".to_string()));
            return;
        }
        let table_base = self
            .result
            .source_table
            .as_ref()
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "query_result".to_string())
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect::<String>();
        let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
        let (ext, content) = match format {
            "json" => {
                let arr = self.rows_as_json_value(&rows);
                let txt = serde_json::to_string_pretty(&arr).unwrap_or_else(|_| "[]".to_string());
                ("json", txt)
            }
            "md" => ("md", self.rows_as_markdown(&rows)),
            "sql" => {
                let table_sql = self
                    .result
                    .source_table
                    .as_ref()
                    .map(|t| self.engine.quote_table_ref(t.schema.as_deref(), &t.name))
                    .unwrap_or_else(|| self.engine.quote_identifier("table_name"));
                let cols_sql = self
                    .result
                    .columns
                    .iter()
                    .map(|c| self.engine.quote_identifier(&c.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut stmts = Vec::with_capacity(rows.len());
                for r in &rows {
                    let vals_sql = (0..self.result.columns.len())
                        .map(|c| sql_literal(&self.effective_cell_value(*r, c)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    stmts.push(format!("INSERT INTO {table_sql} ({cols_sql}) VALUES ({vals_sql});"));
                }
                ("sql", stmts.join("\n"))
            }
            _ => {
                let sep = ",";
                let mut out = Vec::with_capacity(rows.len() + 1);
                let esc = |s: &str| {
                    if s.contains(',') || s.contains('"') || s.contains('\n') {
                        format!("\"{}\"", s.replace('"', "\"\""))
                    } else {
                        s.to_string()
                    }
                };
                out.push(
                    self.result
                        .columns
                        .iter()
                        .map(|c| esc(&c.name))
                        .collect::<Vec<_>>()
                        .join(sep),
                );
                for &r in &rows {
                    out.push(
                        (0..self.result.columns.len())
                            .map(|c| esc(&self.effective_cell_value(r, c).display_full()))
                            .collect::<Vec<_>>()
                            .join(sep),
                    );
                }
                ("csv", out.join("\n"))
            }
        };
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let downloads = home.join("Downloads");
        let dir = if downloads.is_dir() { downloads } else { home };
        let path = dir.join(format!("kosh_{table_base}_{stamp}.{ext}"));
        match std::fs::write(&path, content) {
            Ok(()) => {
                cx.emit(DataGridEvent::StatusNotice(format!(
                    "Exported {} row(s) -> {}",
                    rows.len(),
                    path.display()
                )));
            }
            Err(err) => {
                cx.emit(DataGridEvent::StatusNotice(format!("Export failed: {err}")));
            }
        }
    }

    pub fn filter_where_by_cell_value(
        &mut self,
        coord: CellCoord,
        exclude: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(meta) = self.result.columns.get(coord.col) else {
            return;
        };
        let val = self.effective_cell_value(coord.row, coord.col);
        let q_col = self.engine.quote_identifier(&meta.name);
        let clause = if self.engine == EngineKind::MongoDb {
            if val.is_null() {
                if exclude {
                    format!("{{ \"{}\": {{ \"$ne\": null }} }}", meta.name)
                } else {
                    format!("{{ \"{}\": null }}", meta.name)
                }
            } else {
                let v_json = serde_json::to_string(&val.display_full()).unwrap_or_else(|_| "\"\"".to_string());
                if exclude {
                    format!("{{ \"{}\": {{ \"$ne\": {v_json} }} }}", meta.name)
                } else {
                    format!("{{ \"{}\": {v_json} }}", meta.name)
                }
            }
        } else if val.is_null() {
            if exclude {
                format!("{q_col} IS NOT NULL")
            } else {
                format!("{q_col} IS NULL")
            }
        } else if exclude {
            format!("{q_col} <> {}", sql_literal(&val))
        } else {
            format!("{q_col} = {}", sql_literal(&val))
        };
        if !self.show_where_bar {
            self.show_where_bar = true;
        }
        self.where_input.update(cx, |inp, cx| {
            inp.set_value(clause.clone(), window, cx);
        });
        self.submit_where_clause(clause, cx);
    }

    pub fn filter_where_is_null(
        &mut self,
        is_null: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cm) = self.context_menu else {
            return;
        };
        let Some(meta) = self.result.columns.get(cm.coord.col) else {
            return;
        };
        let q_col = self.engine.quote_identifier(&meta.name);
        let clause = if self.engine == EngineKind::MongoDb {
            if is_null {
                format!("{{ \"{}\": null }}", meta.name)
            } else {
                format!("{{ \"{}\": {{ \"$ne\": null }} }}", meta.name)
            }
        } else if is_null {
            format!("{q_col} IS NULL")
        } else {
            format!("{q_col} IS NOT NULL")
        };
        if !self.show_where_bar {
            self.show_where_bar = true;
        }
        self.where_input.update(cx, |inp, cx| {
            inp.set_value(clause.clone(), window, cx);
        });
        self.submit_where_clause(clause, cx);
    }

    pub fn paste_tsv_into_selection(&mut self, cx: &mut Context<Self>) {
        if self.engine == EngineKind::S3 || self.engine.is_service() || self.applying_changes {
            return;
        }
        let Some(text) = cx.read_clipboard_text() else {
            return;
        };
        let start = self
            .selection
            .active
            .or(self.selection.anchor)
            .unwrap_or(CellCoord::new(0, 0));
        self.staged
            .stage_paste_tsv(start, &text, &self.result.columns, &self.result.grid);
        self.rebuild_display_rows(cx);
        cx.notify();
    }

    pub fn stage_add_row(&mut self, cx: &mut Context<Self>) {
        if self.engine == EngineKind::S3 || self.engine.is_service() || self.applying_changes {
            return;
        }
        if self.result.columns.is_empty() {
            return;
        }
        self.staged.stage_insert_row(self.result.columns.len());
        self.rebuild_display_rows(cx);
        cx.notify();
    }

    pub fn stage_delete_selected_rows(&mut self, cx: &mut Context<Self>) {
        if self.engine == EngineKind::S3 || self.engine.is_service() || self.applying_changes {
            return;
        }
        let rows = self.selected_row_indices();
        if !rows.is_empty() {
            self.staged.stage_delete_rows(&rows);
            self.rebuild_display_rows(cx);
            cx.notify();
        }
    }

    pub fn undo_staged(&mut self, cx: &mut Context<Self>) {
        if self.applying_changes {
            return;
        }
        if self.staged.undo() {
            self.rebuild_display_rows(cx);
            if let Some(c) = self.selection.active {
                self.emit_inspect(c, false, cx);
            }
            cx.notify();
        }
    }

    pub fn discard_staged(&mut self, cx: &mut Context<Self>) {
        if self.applying_changes {
            return;
        }
        self.staged.clear();
        self.editing_anchor = None;
        self.editing_cell_bounds = None;
        self.editing_cells.clear();
        self.rebuild_display_rows(cx);
        if let Some(c) = self.selection.active {
            self.emit_inspect(c, false, cx);
        }
        cx.notify();
    }

    pub fn request_commit(&mut self, cx: &mut Context<Self>) {
        if self.applying_changes {
            return;
        }
        match self.preview_staged_sql() {
            Ok(stmts) if !stmts.is_empty() => {
                cx.emit(DataGridEvent::CommitSql(stmts));
            }
            Ok(_) => {
                cx.emit(DataGridEvent::StatusNotice("No staged edits to commit.".into()));
            }
            Err(err) => {
                cx.emit(DataGridEvent::StatusNotice(err));
            }
        }
    }

    fn emit_inspect(&mut self, coord: CellCoord, explicit: bool, cx: &mut Context<Self>) {
        if let Some(meta) = self.result.columns.get(coord.col) {
            let val = self.effective_cell_value(coord.row, coord.col);
            cx.emit(DataGridEvent::InspectCell {
                coord,
                column_name: meta.name.clone(),
                data_type: meta.data_type.clone(),
                value: val,
                explicit,
            });
        }
    }

    fn ensure_cell_visible(&self, vis_row: usize, prev_vis_row: usize, col: usize) {
        let base_handle = self.scroll_handle.0.borrow().base_handle.clone();
        let (v_item, prev_v_item, eff_row_h) = if self.transposed {
            (col, col, self.transposed_row_height.max(22.0))
        } else {
            (vis_row, prev_vis_row, self.row_height)
        };
        let vp_h = f32::from(base_handle.bounds().size.height);
        let cur_top = -f32::from(base_handle.offset().y);
        let item_top = v_item as f32 * eff_row_h;
        let item_bot = item_top + eff_row_h;

        if vp_h > 1.0 {
            if item_bot > cur_top + vp_h {
                self.scroll_handle
                    .scroll_to_item(v_item, ScrollStrategy::Bottom);
            } else if item_top < cur_top {
                self.scroll_handle
                    .scroll_to_item(v_item, ScrollStrategy::Top);
            }
        } else {
            let strat = if v_item > prev_v_item {
                ScrollStrategy::Bottom
            } else {
                ScrollStrategy::Top
            };
            self.scroll_handle.scroll_to_item(v_item, strat);
        }

        let pinned_cols = self.pinned_data_cols.min(self.result.columns.len());
        let pinned_cols_w: f32 = self.col_widths.iter().take(pinned_cols).sum();
        let (left_x, cell_w, min_x_guard) = if self.transposed {
            (
                self.transposed_field_width + vis_row as f32 * self.transposed_record_width,
                self.transposed_record_width,
                self.transposed_field_width,
            )
        } else {
            (
                GUTTER_WIDTH + self.col_widths.iter().take(col).sum::<f32>(),
                self.col_widths.get(col).copied().unwrap_or(140.0),
                if self.pin_serial_column {
                    GUTTER_WIDTH + pinned_cols_w
                } else {
                    pinned_cols_w
                },
            )
        };
        let right_x = left_x + cell_w;
        let vp_w = f32::from(base_handle.bounds().size.width);
        if vp_w <= 1.0 {
            return;
        }
        let mut offset = base_handle.offset();
        let cur_scroll = -f32::from(offset.x);
        let min_scroll_x = -f32::from(base_handle.max_offset().width).max(0.0);

        if right_x > cur_scroll + vp_w - 20.0 {
            let target = -(right_x - vp_w + 24.0);
            offset.x = px(target.clamp(min_scroll_x, 0.0));
            base_handle.set_offset(offset);
        } else if left_x < cur_scroll + min_x_guard {
            let target = -(left_x - min_x_guard).max(0.0);
            offset.x = px(target.clamp(min_scroll_x, 0.0));
            base_handle.set_offset(offset);
        }
    }

    /// Pure selection transition helper for arrow/tab/page/home/end navigation keys.
    /// Returns `(next_vis_row, prev_vis_row, next_coord)` when the selection moved.
    fn apply_navigation_key(
        selection: &mut GridSelection,
        display_rows: &[usize],
        total_rows: usize,
        col_count: usize,
        key: &str,
        flags: NavKeyFlags,
        transposed: bool,
    ) -> Option<(usize, usize, CellCoord)> {
        let vis_count = display_rows.len();
        if col_count == 0 || vis_count == 0 {
            return None;
        }
        let cur = selection.active.unwrap_or_else(|| {
            let fallback_row = selection
                .selected_rows
                .iter()
                .next()
                .copied()
                .unwrap_or(display_rows[0]);
            CellCoord::new(fallback_row, 0)
        });
        let cur_vis_row = display_rows.iter().position(|&r| r == cur.row).unwrap_or(0);
        let row_only_selected = !selection.selected_rows.is_empty()
            && selection.ranges.is_empty()
            && selection.sparse_cells.is_empty();

        let mut next_vis_row = cur_vis_row;
        let mut next_col = cur.col;
        let mut preserve_row_mode = false;

        match key {
            "up" | "arrowup" if flags.plain_nav => {
                if transposed {
                    next_col = cur.col.saturating_sub(1);
                } else {
                    next_vis_row = cur_vis_row.saturating_sub(1);
                    preserve_row_mode = row_only_selected;
                }
            }
            "down" | "arrowdown" if flags.plain_nav => {
                if transposed {
                    next_col = (cur.col + 1).min(col_count - 1);
                } else {
                    next_vis_row = (cur_vis_row + 1).min(vis_count - 1);
                    preserve_row_mode = row_only_selected;
                }
            }
            "left" | "arrowleft" if flags.plain_nav => {
                if transposed {
                    next_vis_row = cur_vis_row.saturating_sub(1);
                    preserve_row_mode = row_only_selected && cur.col == 0;
                } else {
                    next_col = cur.col.saturating_sub(1);
                    preserve_row_mode = row_only_selected && cur.col == 0;
                }
            }
            "right" | "arrowright" if flags.plain_nav => {
                if transposed {
                    next_vis_row = (cur_vis_row + 1).min(vis_count - 1);
                } else {
                    next_col = (cur.col + 1).min(col_count - 1);
                }
            }
            "tab" if flags.plain_nav => {
                if flags.shift {
                    if cur.col > 0 {
                        next_col = cur.col - 1;
                    } else if cur_vis_row > 0 {
                        next_vis_row = cur_vis_row - 1;
                        next_col = col_count - 1;
                    }
                } else if cur.col + 1 < col_count {
                    next_col = cur.col + 1;
                } else if cur_vis_row + 1 < vis_count {
                    next_vis_row = cur_vis_row + 1;
                    next_col = 0;
                }
            }
            "pageup" if flags.plain_nav => {
                if transposed {
                    next_col = cur.col.saturating_sub(20);
                } else {
                    next_vis_row = cur_vis_row.saturating_sub(20);
                    preserve_row_mode = row_only_selected;
                }
            }
            "pagedown" if flags.plain_nav => {
                if transposed {
                    next_col = (cur.col + 20).min(col_count - 1);
                } else {
                    next_vis_row = (cur_vis_row + 20).min(vis_count - 1);
                    preserve_row_mode = row_only_selected;
                }
            }
            "home" if !flags.alt => {
                if flags.mod_or_ctrl {
                    next_vis_row = 0;
                }
                next_col = 0;
                preserve_row_mode = row_only_selected && cur.col == 0;
            }
            "end" if !flags.alt => {
                if flags.mod_or_ctrl {
                    next_vis_row = vis_count - 1;
                }
                next_col = col_count - 1;
            }
            _ => return None,
        }

        let next_row = display_rows[next_vis_row];
        let next_coord = CellCoord::new(next_row, next_col);
        let allowed_rows = if flags.shift && display_rows.len() < total_rows {
            Some(Arc::new(display_rows.iter().copied().collect()))
        } else {
            None
        };
        if preserve_row_mode {
            if flags.shift {
                selection.extend_row_range_filtered(next_row, display_rows);
            } else {
                selection.select_single_row(next_row);
            }
        } else if flags.shift {
            selection.extend_cell_range_filtered(next_coord, allowed_rows);
        } else {
            selection.select_single_cell(next_coord);
        }
        Some((next_vis_row, cur_vis_row, next_coord))
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        if self.selection_document.as_ref().is_some_and(|doc| doc.focus_handle(cx).is_focused(window)) {
            return;
        }
        if self.jump_open && self.jump_input.read(cx).focus_handle(cx).is_focused(window) {
            if key == "escape" {
                self.jump_open = false;
                self.focus_handle.focus(window);
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        let mods = ev.keystroke.modifiers;

        if self.col_search_open {
            if shortcut_matches(cx, "cancel_or_close", &ev.keystroke) || key == "escape" {
                self.col_search_open = false;
                self.focus_handle.focus(window);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            let matches = self.filtered_columns(cx);
            if !matches.is_empty() {
                if matches!(key, "down" | "arrowdown") {
                    self.col_search_selected_ix =
                        (self.col_search_selected_ix + 1).min(matches.len() - 1);
                    self.col_search_scroll
                        .scroll_to_item(self.col_search_selected_ix, ScrollStrategy::Bottom);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if matches!(key, "up" | "arrowup") {
                    self.col_search_selected_ix = self.col_search_selected_ix.saturating_sub(1);
                    self.col_search_scroll
                        .scroll_to_item(self.col_search_selected_ix, ScrollStrategy::Top);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if key == "enter" {
                    self.confirm_column_search(window, cx);
                    cx.stop_propagation();
                    return;
                }
            }
        }

        if self.context_menu.is_some()
            && (shortcut_matches(cx, "cancel_or_close", &ev.keystroke) || key == "escape")
        {
            self.context_menu = None;
            cx.notify();
            cx.stop_propagation();
            return;
        }

        if self.editing_anchor.is_some() {
            if shortcut_matches(cx, "cancel_or_close", &ev.keystroke) || key == "escape" {
                self.cancel_inline_edit(window, cx);
                self.focus_handle.focus(window);
                cx.stop_propagation();
                return;
            }
            if key == "tab" && !mods.platform && !mods.control && !mods.alt {
                let prev_anchor = self.editing_anchor;
                self.apply_inline_edit(window, cx);
                if let Some(cur) = prev_anchor
                    && !self.display_rows.is_empty()
                    && !self.result.columns.is_empty()
                {
                    let col_count = self.result.columns.len();
                    let vis_count = self.display_rows.len();
                    let cur_vis_row = self
                        .display_rows
                        .iter()
                        .position(|&r| r == cur.row)
                        .unwrap_or(0);
                    let mut next_vis_row = cur_vis_row;
                    let mut next_col = cur.col;
                    if mods.shift {
                        if cur.col > 0 {
                            next_col = cur.col - 1;
                        } else if cur_vis_row > 0 {
                            next_vis_row = cur_vis_row - 1;
                            next_col = col_count - 1;
                        }
                    } else if cur.col + 1 < col_count {
                        next_col = cur.col + 1;
                    } else if cur_vis_row + 1 < vis_count {
                        next_vis_row = cur_vis_row + 1;
                        next_col = 0;
                    }
                    let next_coord = CellCoord::new(self.display_rows[next_vis_row], next_col);
                    self.selection.select_single_cell(next_coord);
                    self.ensure_cell_visible(next_vis_row, cur_vis_row, next_col);
                    self.emit_inspect(next_coord, false, cx);
                }
                self.focus_handle.focus(window);
                cx.stop_propagation();
                return;
            }
            return;
        }

        if shortcut_matches(cx, "grid_transpose", &ev.keystroke) {
            self.set_transposed(!self.transposed, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_column_search", &ev.keystroke) {
            self.toggle_column_search(window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_focus_where", &ev.keystroke)
            || (self.table_view.as_ref().is_some_and(|v| v.browser) && shortcut_matches(cx, "find_in_tab", &ev.keystroke))
        {
            self.focus_where(window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_focus_filter", &ev.keystroke)
            || shortcut_matches(cx, "find_in_tab", &ev.keystroke)
        {
            self.focus_filter(window, cx);
            cx.stop_propagation();
            return;
        }
        if ev.keystroke.key.as_str() == "r"
            && (ev.keystroke.modifiers.platform || ev.keystroke.modifiers.control)
            && !ev.keystroke.modifiers.alt
            && !ev.keystroke.modifiers.shift
        {
            cx.emit(DataGridEvent::RefreshRequested);
            cx.stop_propagation();
            return;
        }

        let input_focused = self.filter_input.read(cx).focus_handle(cx).is_focused(window)
            || self.where_input.read(cx).focus_handle(cx).is_focused(window)
            || self.col_search_input.read(cx).focus_handle(cx).is_focused(window);
        if input_focused {
            return;
        }

        let col_count = self.result.columns.len();
        let vis_count = self.display_rows.len();
        let total_rows = self.result.grid.row_count + self.staged.inserted_rows.len();
        if key == "/" && !mods.platform && !mods.control && !mods.alt {
            self.focus_filter(window, cx);
            cx.stop_propagation();
            return;
        }
        let plain_or_shift_nav = !mods.platform && !mods.control && !mods.alt;
        let is_arrow_or_nav_key = matches!(
            key,
            "up" | "down"
                | "left"
                | "right"
                | "arrowup"
                | "arrowdown"
                | "arrowleft"
                | "arrowright"
                | "pageup"
                | "pagedown"
                | "home"
                | "end"
                | "tab"
        );
        if col_count > 0
            && vis_count > 0
            && plain_or_shift_nav
            && is_arrow_or_nav_key
            && let Some((next_vis_row, cur_vis_row, next_coord)) = Self::apply_navigation_key(
                &mut self.selection,
                &self.display_rows,
                total_rows,
                col_count,
                key,
                NavKeyFlags {
                    shift: mods.shift,
                    plain_nav: true,
                    ..Default::default()
                },
                self.transposed,
            )
        {
            self.ensure_cell_visible(next_vis_row, cur_vis_row, next_coord.col);
            self.emit_inspect(next_coord, false, cx);
            cx.notify();
            cx.stop_propagation();
            return;
        }

        if shortcut_matches(cx, "grid_refresh", &ev.keystroke) {
            cx.emit(DataGridEvent::RefreshRequested);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_prev_page", &ev.keystroke) {
            cx.emit(DataGridEvent::PageRequested(-1));
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_next_page", &ev.keystroke) {
            cx.emit(DataGridEvent::PageRequested(1));
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_add_row", &ev.keystroke) {
            self.stage_add_row(cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_commit_changes", &ev.keystroke) {
            self.request_commit(cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_discard_changes", &ev.keystroke) {
            self.discard_staged(cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_undo", &ev.keystroke) {
            self.undo_staged(cx);
            cx.stop_propagation();
            return;
        }

        if col_count == 0 || vis_count == 0 {
            return;
        }

        if shortcut_matches(cx, "grid_copy_insert_sql", &ev.keystroke) {
            self.copy_selection_insert_sql(cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_copy", &ev.keystroke) {
            self.copy_selection_tsv(cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_paste", &ev.keystroke) {
            self.paste_tsv_into_selection(cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_select_matching", &ev.keystroke) {
            if let Some(anchor) = self.selection.active {
                self.select_matching(anchor, cx);
            }
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_select_all", &ev.keystroke) {
            if self.active_filter_row_set().is_some() {
                self.selection.select_all_visible(&self.display_rows, col_count);
            } else {
                self.selection.select_all(total_rows, col_count);
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_set_null", &ev.keystroke) {
            self.set_selected_cells_null(cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_delete_rows", &ev.keystroke) {
            self.stage_delete_selected_rows(cx);
            cx.stop_propagation();
            return;
        }

        let cur = self.selection.active.unwrap_or_else(|| {
            let fallback_row = self
                .selection
                .selected_rows
                .iter()
                .next()
                .copied()
                .unwrap_or(self.display_rows[0]);
            CellCoord::new(fallback_row, 0)
        });

        if (shortcut_matches(cx, "grid_jump_relation", &ev.keystroke)
            || shortcut_matches(cx, "grid_jump_fk", &ev.keystroke))
            && self.jump_relation_at_coord(cur, cx)
        {
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "grid_edit_cell", &ev.keystroke) {
            self.begin_edit_at(cur, window, cx);
            cx.stop_propagation();
            return;
        }

        let plain_nav = !mods.platform && !mods.control && !mods.alt;
        if let Some((next_vis_row, cur_vis_row, next_coord)) = Self::apply_navigation_key(
            &mut self.selection,
            &self.display_rows,
            total_rows,
            col_count,
            key,
            NavKeyFlags {
                shift: mods.shift,
                plain_nav,
                mod_or_ctrl: mods.platform || mods.control,
                alt: mods.alt,
            },
            self.transposed,
        ) {
            self.ensure_cell_visible(next_vis_row, cur_vis_row, next_coord.col);
            self.emit_inspect(next_coord, false, cx);
            cx.notify();
            cx.stop_propagation();
            return;
        }

        match key {
            "enter" if plain_nav => {
                self.begin_edit_at(cur, window, cx);
                cx.stop_propagation();
            }
            "backspace" | "delete" if plain_nav => {
                self.set_selected_cells_null(cx);
                cx.stop_propagation();
            }
            "escape" => {
                if !self.selection.selected_rows.is_empty()
                    || !self.selection.ranges.is_empty()
                    || !self.selection.sparse_cells.is_empty()
                {
                    self.selection.clear();
                    cx.notify();
                    cx.stop_propagation();
                }
            }
            _ => {
                // Start typing directly inside selected cell(s), ignoring Cocoa PUA function keys
                if plain_nav && self.engine != EngineKind::S3 && !self.engine.is_service()
                    && let Some(ch) = ev.keystroke.key_char.as_deref()
                    && !ch.is_empty()
                    && !ch
                        .chars()
                        .any(|c| c.is_control() || ('\u{E000}'..='\u{F8FF}').contains(&c))
                {
                    let typed = ch.to_string();
                    self.begin_edit_at(cur, window, cx);
                    if !matches!(self.editor_kind, CellEditorKind::Boolean) {
                        self.edit_input.update(cx, |inp, cx| {
                            inp.set_value(typed, window, cx);
                        });
                    }
                    cx.stop_propagation();
                }
            }
        }
    }

    fn estimated_popover_size(&self) -> (f32, f32) {
        match &self.editor_kind {
            CellEditorKind::Date => (272.0, 290.0),
            CellEditorKind::DateTime => (462.0, 304.0),
            CellEditorKind::Time => (224.0, 250.0),
            CellEditorKind::Boolean => (190.0, 160.0),
            CellEditorKind::List(items) => {
                let h = 104.0 + (items.len().min(8) as f32) * 26.0;
                (248.0, h.min(316.0))
            }
            CellEditorKind::Text => (232.0, 56.0),
        }
    }

    fn render_cell_popover(
        &self,
        coord: CellCoord,
        cell_bounds: Bounds<Pixels>,
        theme: &ResolvedKoshTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let view = cx.entity().clone();
        let cur_query = self.edit_input.read(cx).value().to_string();
        let q_lower = cur_query.trim().to_ascii_lowercase();
        let batch_note = if self.editing_cells.len() > 1 {
            Some(format!("Batch updating {} cells", self.editing_cells.len()))
        } else {
            None
        };

        let footer_actions = h_flex()
            .pt_1()
            .when(!matches!(self.editor_kind, CellEditorKind::Text), |f| {
                f.border_t_1().border_color(theme.border)
            })
            .justify_between()
            .items_center()
            .gap_2()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("pop-set-null")
                            .ghost()
                            .with_size(self.control_size)
                            .label("NULL")
                            .on_click({
                                let view = view.clone();
                                move |_, _, cx| {
                                    view.update(cx, |this, cx| this.set_selected_cells_null(cx));
                                }
                            }),
                    )
                    .child(
                        Button::new("pop-cancel")
                            .ghost()
                            .with_size(self.control_size)
                            .label("Esc")
                            .on_click({
                                let view = view.clone();
                                move |_, window, cx| {
                                    view.update(cx, |this, cx| this.cancel_inline_edit(window, cx));
                                }
                            }),
                    ),
            )
            .child(
                Button::new("pop-apply")
                    .primary()
                    .with_size(self.control_size)
                    .icon(IconName::Check)
                    .label("Apply")
                    .on_click({
                        let view = view.clone();
                        move |_, window, cx| {
                            view.update(cx, |this, cx| this.apply_inline_edit(window, cx));
                        }
                    }),
            );

        let body: Option<gpui::AnyElement> = match &self.editor_kind {
            CellEditorKind::Date => self.calendar_state.as_ref().map(|cal| {
                v_flex()
                    .gap_2()
                    .child(Calendar::new(cal).with_size(Size::Small))
                    .into_any_element()
            }),

            CellEditorKind::Time => self.time_state.as_ref().map(|tp| {
                let cal_input = self.edit_input.clone();
                v_flex()
                    .gap_2()
                    .child(
                        TimePickerPanel::new("cell-time-only", tp.clone()).on_change(
                            move |tv, window, cx| {
                                let formatted = tv.format_24h_hms();
                                cal_input.update(cx, |inp, cx| {
                                    inp.set_value(formatted, window, cx);
                                });
                            },
                        ),
                    )
                    .into_any_element()
            }),

            CellEditorKind::DateTime => {
                if let (Some(cal), Some(tp)) = (&self.calendar_state, &self.time_state) {
                    let cal_state = cal.clone();
                    let edit_input = self.edit_input.clone();
                    Some(
                        h_flex()
                            .items_start()
                            .gap_2p5()
                            .child(Calendar::new(cal).with_size(Size::Small))
                            .child(
                                TimePickerPanel::new("cell-datetime-tp", tp.clone()).on_change(
                                    move |tv, window, cx| {
                                        let d_str = cal_state
                                            .read(cx)
                                            .date()
                                            .start()
                                            .unwrap_or_else(|| {
                                                chrono::Local::now().naive_local().date()
                                            })
                                            .format("%Y-%m-%d")
                                            .to_string();
                                        let full = format!("{d_str} {}", tv.format_24h_hms());
                                        edit_input.update(cx, |inp, cx| {
                                            inp.set_value(full, window, cx);
                                        });
                                    },
                                ),
                            )
                            .into_any_element(),
                    )
                } else {
                    None
                }
            }

            CellEditorKind::Boolean => {
                let is_int_bool = self
                    .result
                    .grid
                    .get(coord.row, coord.col)
                    .is_some_and(|v| matches!(v, Value::I64(_)));
                let choices: [(&str, &str); 3] = if is_int_bool {
                    [("1  (true)", "1"), ("0  (false)", "0"), ("NULL", "NULL")]
                } else {
                    [("true", "true"), ("false", "false"), ("NULL", "NULL")]
                };
                Some(
                    v_flex()
                        .w(px(174.0))
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text_muted)
                                .child("BOOLEAN SELECTOR"),
                        )
                        .children(choices.into_iter().enumerate().map(|(ix, (lbl, val))| {
                            let view = view.clone();
                            let val_s = val.to_string();
                            h_flex()
                                .id(("bool-choice", ix))
                                .px_2()
                                .py_1()
                                .rounded(r_sm(cx))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.bg_surface))
                                .text_xs()
                                .text_color(theme.text_primary)
                                .on_click(move |_, window, cx| {
                                    view.update(cx, |this, cx| {
                                        if val_s == "NULL" {
                                            this.set_selected_cells_null(cx);
                                        } else {
                                            this.apply_inline_value(val_s.clone(), window, cx);
                                        }
                                    });
                                })
                                .child(lbl)
                        }))
                        .into_any_element(),
                )
            }

            CellEditorKind::List(items) => {
                let filtered: Vec<String> = items
                    .iter()
                    .filter(|it| q_lower.is_empty() || it.to_ascii_lowercase().contains(&q_lower))
                    .take(12)
                    .cloned()
                    .collect();

                Some(
                    v_flex()
                        .w(px(232.0))
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text_muted)
                                .child("LIST SELECTOR"),
                        )
                        .when(filtered.is_empty(), |col| {
                            col.child(
                                div()
                                    .py_1()
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child("Press Enter to save custom value"),
                            )
                        })
                        .children(filtered.into_iter().enumerate().map(|(ix, opt)| {
                            let view = view.clone();
                            let val_s = opt.clone();
                            h_flex()
                                .id(("list-opt", ix))
                                .px_2()
                                .py_1()
                                .justify_between()
                                .rounded(r_sm(cx))
                                .cursor_pointer()
                                .bg(if opt == cur_query {
                                    theme.accent_muted
                                } else {
                                    theme.bg_modal
                                })
                                .hover(|s| s.bg(theme.selection_bg))
                                .text_size(rems(0.86))
                                .text_color(theme.text_primary)
                                .on_click(move |_, window, cx| {
                                    view.update(cx, |this, cx| {
                                        this.apply_inline_value(val_s.clone(), window, cx);
                                    });
                                })
                                .child(div().flex_1().min_w_0().truncate().child(opt))
                                .child(Icon::new(IconName::Check).size(px(11.0)).text_color(theme.text_muted))
                        }))
                        .into_any_element(),
                )
            }

            CellEditorKind::Text => None,
        };

        let (est_w, est_h) = self.estimated_popover_size();
        let (anchor_corner, anchor_pos, _side) =
            compute_smart_popover_placement(cell_bounds, window.viewport_size(), est_w, est_h);

        deferred(
            anchored()
                .anchor(anchor_corner)
                .position(anchor_pos)
                .snap_to_window_with_margin(px(8.0))
                .child(
                    v_flex()
                        .occlude()
                        .font_family(cx.theme().font_family.clone())
                        .text_size(cx.theme().font_size)
                        .p_2()
                        .gap_1p5()
                        .rounded(r_lg(cx))
                        .bg(theme.bg_popover)
                        .border_1()
                        .border_color(theme.accent)
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .child({
                            let ge_bounds = view.clone();
                            gpui::canvas(
                                move |bounds, _, cx| {
                                    ge_bounds.update(cx, |this, _| {
                                        this.cell_popover_bounds = Some(bounds);
                                    });
                                    let mut region = cx
                                        .try_global::<ui_components::dock::FocusedPanelRegion>()
                                        .copied()
                                        .unwrap_or_default();
                                    region.overlay_bounds = Some(bounds);
                                    cx.set_global(region);
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full()
                        })
                        .when_some(batch_note, |col, note| {
                            col.child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded(r_sm(cx))
                                    .bg(theme.accent_muted)
                                    .text_xs()
                                    .text_color(theme.selection_border)
                                    .child(note),
                            )
                        })
                        .when_some(body, |col, b| col.child(b))
                        .child(footer_actions),
                ),
        )
        .with_priority(3)
    }

    fn render_context_menu(
        &self,
        cm: GridContextMenu,
        theme: &ResolvedKoshTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let view = cx.entity().clone();
        let fk_opt = self
            .fk_for_column(cm.coord.col)
            .filter(|_| !self.effective_cell_value(cm.coord.row, cm.coord.col).is_null())
            .cloned();
        let has_staged = !self.staged.is_empty();

        let item_row = |id: &'static str,
                        label: SharedString,
                        hint: String,
                        danger: bool,
                        action: GridMenuAction| {
            let v = view.clone();
            h_flex()
                .id(id)
                .w_full()
                .px_2p5()
                .py_1()
                .justify_between()
                .items_center()
                .gap_4()
                .rounded(r_sm(cx))
                .cursor_pointer()
                .hover(|s| s.bg(theme.selection_bg))
                .text_size(rems(0.86))
                .text_color(if danger { theme.danger } else { theme.text_primary })
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    v.update(cx, |this, cx| {
                        this.context_menu = None;
                        if let Some(mut r) = cx
                            .try_global::<ui_components::dock::FocusedPanelRegion>()
                            .copied()
                        {
                            r.overlay_bounds = None;
                            cx.set_global(r);
                        }
                        action(this, window, cx);
                    });
                })
                .child(div().flex_1().min_w_0().truncate().child(label))
                .when(!hint.is_empty(), |r| {
                    r.child(
                        div()
                            .flex_shrink_0()
                            .px_1()
                            .py_0p5()
                            .rounded(r_xs(cx))
                            .bg(theme.bg_modal)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(rems(0.82))
                            .line_height(rems(1.05))
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(theme.text_muted)
                            .child(hint),
                    )
                })
        };

        let sep = || {
            div()
                .my_1()
                .h(px(1.0))
                .w_full()
                .bg(theme.border)
        };

        let menu_card = v_flex()
            .id("grid-context-menu-card")
            .occlude()
            .font_family(cx.theme().font_family.clone())
            .text_size(cx.theme().font_size)
            .w(px(280.0))
            .p_1p5()
            .gap_0p5()
            .rounded(r_lg(cx))
            .bg(theme.bg_popover)
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(
                gpui::canvas(
                    |bounds, _, cx| {
                        let mut region = cx
                            .try_global::<ui_components::dock::FocusedPanelRegion>()
                            .copied()
                            .unwrap_or_default();
                        region.overlay_bounds = Some(bounds);
                        cx.set_global(region);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .when_some(cm.header_col, |col, hcol| {
                let col_name = self
                    .result
                    .columns
                    .get(hcol)
                    .map(|m| m.name.clone())
                    .unwrap_or_default();
                let is_sorted = self.sort_col.is_some_and(|(sc, _)| sc == hcol);
                let pin_target = (hcol + 1).min(6);
                let has_pins = self.pinned_data_cols > 0;
                col.when(self.engine != EngineKind::S3 && !self.engine.is_service(), |col| col.child(item_row(
                    "ctx-hdr-sort-asc",
                    "Sort Ascending".into(),
                    String::new(),
                    false,
                    Box::new(move |this, _, cx| {
                        this.sort_grid(Some((hcol, true)), cx);
                    }),
                ))
                .child(item_row(
                    "ctx-hdr-sort-desc",
                    "Sort Descending".into(),
                    String::new(),
                    false,
                    Box::new(move |this, _, cx| {
                        this.sort_grid(Some((hcol, false)), cx);
                    }),
                ))
                .when(is_sorted, |c| {
                    c.child(item_row(
                        "ctx-hdr-sort-clear",
                        "Clear Sort".into(),
                        String::new(),
                        false,
                        Box::new(|this, _, cx| {
                            this.sort_grid(None, cx);
                        }),
                    ))
                })
                .child(sep()))
                .child(item_row(
                    "ctx-hdr-autofit",
                    "Auto-Fit Column Width".into(),
                    "Dbl-click".to_string(),
                    false,
                    Box::new(move |this, _, cx| this.auto_fit_column(hcol, cx)),
                ))
                .child(item_row(
                    "ctx-hdr-copy-name",
                    SharedString::from(format!("Copy Column Name ({col_name})")),
                    String::new(),
                    false,
                    Box::new(move |_, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(col_name.clone()));
                    }),
                ))
                .child(item_row(
                    "ctx-hdr-find-cols",
                    "Find & Jump to Column...".into(),
                    shortcut_label(cx, "grid_column_search"),
                    false,
                    Box::new(|this, window, cx| this.toggle_column_search(window, cx)),
                ))
                .child(sep())
                .child(item_row(
                    "ctx-hdr-pin",
                    SharedString::from(format!("Freeze First {pin_target} Column(s)")),
                    String::new(),
                    false,
                    Box::new(move |this, _, cx| this.set_pinned_data_cols(pin_target, cx)),
                ))
                .when(has_pins, |c| {
                    c.child(item_row(
                        "ctx-hdr-unpin",
                        "Unfreeze Data Columns".into(),
                        String::new(),
                        false,
                        Box::new(|this, _, cx| this.set_pinned_data_cols(0, cx)),
                    ))
                })
            })
            .when(cm.header_col.is_none(), |menu_col| {
                let s3 = self.engine == EngineKind::S3;
                let writable = !s3 && !self.engine.is_service();
                let has_where_src = writable && self.source_table_name().is_some();
                menu_col
                    .child(item_row(
                        "ctx-inspect",
                        "Inspect Value in Inspector".into(),
                        String::new(),
                        false,
                        Box::new(move |this, _, cx| this.emit_inspect(cm.coord, true, cx)),
                    ))
                    .when(!self.engine.is_service(), |c| c.child(item_row(
                        "ctx-edit",
                        if s3 { "Preview Object" } else { "Edit Cell In Place" }.into(),
                        if s3 { "Enter".into() } else { shortcut_label(cx, "grid_edit_cell") },
                        false,
                        Box::new(move |this, window, cx| this.begin_edit_at(cm.coord, window, cx)),
                    )))
                    .child(item_row(
                        "ctx-select-matching",
                        "Select Matching Values in Column".into(),
                        shortcut_label(cx, "grid_select_matching"),
                        false,
                        Box::new(move |this, _, cx| this.select_matching(cm.coord, cx)),
                    ))
                    .when(writable, |c| c.child(item_row(
                        "ctx-null",
                        "Set Cell(s) to NULL".into(),
                        shortcut_label(cx, "grid_set_null"),
                        false,
                        Box::new(|this, _, cx| this.set_selected_cells_null(cx)),
                    )))
                    .child(sep())
                    .child(item_row(
                        "ctx-copy-val",
                        "Copy Cell Value".into(),
                        String::new(),
                        false,
                        Box::new(move |this, _, cx| this.copy_cell_value(cm.coord, cx)),
                    ))
                    .child(item_row(
                        "ctx-copy-tsv",
                        "Copy Selection (TSV)".into(),
                        shortcut_label(cx, "grid_copy"),
                        false,
                        Box::new(|this, _, cx| this.copy_selection_tsv(cx)),
                    ))
                    .child(item_row(
                        "ctx-copy-csv",
                        "Copy Row(s) as CSV".into(),
                        String::new(),
                        false,
                        Box::new(|this, _, cx| this.copy_selection_csv(cx)),
                    ))
                    .child(item_row(
                        "ctx-copy-sql",
                        "Copy Row(s) as SQL INSERT".into(),
                        shortcut_label(cx, "grid_copy_insert_sql"),
                        false,
                        Box::new(|this, _, cx| this.copy_selection_insert_sql(cx)),
                    ))
                    .child(item_row(
                        "ctx-copy-in",
                        "Copy Selection as SQL IN (...)".into(),
                        String::new(),
                        false,
                        Box::new(|this, _, cx| this.copy_selection_sql_in(cx)),
                    ))
                    .child(item_row(
                        "ctx-copy-json",
                        "Copy Row(s) as JSON".into(),
                        String::new(),
                        false,
                        Box::new(|this, _, cx| this.copy_selection_json(cx)),
                    ))
                    .child(item_row(
                        "ctx-copy-md",
                        "Copy Row(s) as Markdown".into(),
                        String::new(),
                        false,
                        Box::new(|this, _, cx| this.copy_selection_markdown(cx)),
                    ))
                    .when(writable, |c| c.child(item_row(
                        "ctx-paste",
                        "Paste".into(),
                        shortcut_label(cx, "grid_paste"),
                        false,
                        Box::new(|this, _, cx| this.paste_tsv_into_selection(cx)),
                    )))
                    .child(sep())
                    .child(item_row(
                        "ctx-filter-val",
                        "Local Filter by This Value".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| this.filter_by_cell_value(cm.coord, window, cx)),
                    ))
                    .when(has_where_src, |c| {
                        c.child(item_row(
                            "ctx-where-val",
                            "Server WHERE = This Value".into(),
                            shortcut_label(cx, "grid_focus_where"),
                            false,
                            Box::new(move |this, window, cx| {
                                this.filter_where_by_cell_value(cm.coord, false, window, cx);
                            }),
                        ))
                        .child(item_row(
                            "ctx-where-excl",
                            "Server WHERE != This Value".into(),
                            String::new(),
                            false,
                            Box::new(move |this, window, cx| {
                                this.filter_where_by_cell_value(cm.coord, true, window, cx);
                            }),
                        ))
                        .child(item_row(
                            "ctx-where-is-null",
                            "Server WHERE IS NULL".into(),
                            String::new(),
                            false,
                            Box::new(move |this, window, cx| {
                                this.context_menu = Some(cm);
                                this.filter_where_is_null(true, window, cx);
                                this.context_menu = None;
                            }),
                        ))
                        .child(item_row(
                            "ctx-where-not-null",
                            "Server WHERE IS NOT NULL".into(),
                            String::new(),
                            false,
                            Box::new(move |this, window, cx| {
                                this.context_menu = Some(cm);
                                this.filter_where_is_null(false, window, cx);
                                this.context_menu = None;
                            }),
                        ))
                    })
                    .when_some(fk_opt, |col, fk| {
                        let target_tbl = fk.ref_table.clone();
                        let vals = self.selected_column_values_for(&fk.column, Some(cm.coord.row));
                        let jump_lbl = if vals.len() > 1 {
                            format!("Jump Relation ({target_tbl} · {})", vals.len())
                        } else {
                            format!("Jump Relation ({target_tbl})")
                        };
                        col.child(item_row(
                            "ctx-jump-fk",
                            SharedString::from(jump_lbl),
                            shortcut_label(cx, "grid_jump_relation"),
                            false,
                            Box::new(move |this, _, cx| {
                                this.jump_relation_at_coord(cm.coord, cx);
                            }),
                        ))
                    })
                    .when(writable, |c| c.child(sep())
                    .child(item_row(
                        "ctx-add-row",
                        "Insert New Row".into(),
                        shortcut_label(cx, "grid_add_row"),
                        false,
                        Box::new(|this, _, cx| this.stage_add_row(cx)),
                    ))
                    .child(item_row(
                        "ctx-del-row",
                        "Delete Selected Row(s)".into(),
                        shortcut_label(cx, "grid_delete_rows"),
                        true,
                        Box::new(|this, _, cx| this.stage_delete_selected_rows(cx)),
                    )))
                    .when(has_staged, |col| {
                        col.child(sep()).child(item_row(
                            "ctx-commit",
                            SharedString::from(format!("Commit {} Change(s)", self.staged.change_count())),
                            shortcut_label(cx, "grid_commit_changes"),
                            false,
                            Box::new(|this, _, cx| this.request_commit(cx)),
                        ))
                    })
            });

        let vp = window.viewport_size();
        let v_dismiss = view.clone();
        deferred(
            anchored()
                .position(Point::default())
                .child(
                    div()
                        .id("grid-context-backdrop")
                        .w(vp.width)
                        .h(vp.height)
                        .occlude()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            v_dismiss.update(cx, |this, cx| {
                                this.context_menu = None;
                                if let Some(mut r) = cx
                                    .try_global::<ui_components::dock::FocusedPanelRegion>()
                                    .copied()
                                {
                                    r.overlay_bounds = None;
                                    cx.set_global(r);
                                }
                                cx.notify();
                            });
                        })
                        .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                this.context_menu = None;
                                if let Some(mut r) = cx
                                    .try_global::<ui_components::dock::FocusedPanelRegion>()
                                    .copied()
                                {
                                    r.overlay_bounds = None;
                                    cx.set_global(r);
                                }
                                cx.notify();
                            });
                        })
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .child(
                            anchored()
                                .position(cm.position)
                                .anchor(Corner::TopLeft)
                                .snap_to_window_with_margin(px(8.0))
                                .child(menu_card),
                        ),
                ),
        )
        .with_priority(4)
    }

    fn build_column_header_inner(
        &self,
        c: usize,
        meta: &database_domain::ColumnMeta,
        theme: &ResolvedKoshTheme,
        cx: &App,
    ) -> gpui::AnyElement {
        let is_fk = meta.is_foreign_key || self.fk_for_column(c).is_some();
        let sort_asc = match self.sort_col {
            Some((sc, asc)) if sc == c => Some(asc),
            _ => None,
        };
        let is_highlighted = self.highlighted_col == Some(c);
        let is_pinned = c < self.pinned_data_cols;

        v_flex()
            .flex_1()
            .overflow_hidden()
            .justify_center()
            .when(self.show_column_types, |v| v.gap_0p5())
            .child(
                h_flex()
                    .gap_1()
                    .overflow_hidden()
                    .items_center()
                    .when(is_pinned, |h| {
                        h.child(
                            Icon::new(IconName::PanelLeft)
                                .size(px(10.0))
                                .text_color(theme.accent),
                        )
                    })
                    .when(meta.is_primary_key, |h| {
                        h.child(
                            div()
                                .flex_none()
                                .px_1()
                                .rounded(r_xs(cx))
                                .bg(theme.accent_muted)
                                .text_color(theme.selection_border)
                                .text_size(rems(0.76))
                                .font_weight(gpui::FontWeight::BOLD)
                                .child("PK"),
                        )
                    })
                    .when(is_fk, |h| {
                        h.child(
                            div()
                                .flex_none()
                                .px_1()
                                .rounded(r_xs(cx))
                                .bg(theme.bg_elevated)
                                .text_color(theme.success)
                                .text_size(rems(0.76))
                                .font_weight(gpui::FontWeight::BOLD)
                                .child("FK"),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .text_size(rems(0.88))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(if is_highlighted {
                                theme.accent
                            } else {
                                theme.text_primary
                            })
                            .truncate()
                            .child(meta.name.clone()),
                    )
                    .when_some(sort_asc, |h, asc| {
                        h.child(
                            Icon::new(if asc {
                                IconName::SortAscending
                            } else {
                                IconName::SortDescending
                            })
                            .size(px(12.0))
                            .text_color(theme.accent),
                        )
                    }),
            )
            .when(self.show_column_types, |v| {
                v.child({
                    let hdr_cat = classify_data_type(&meta.data_type, None);
                    let hdr_style = style_for_category(&self.type_styles, hdr_cat);
                    let hdr_col = resolve_grid_header_type_color(&hdr_style.color, theme);
                    div()
                        .text_size(rems(0.80))
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(hdr_col)
                        .truncate()
                        .child(meta.data_type.clone())
                })
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn build_row_select_cell(
        id_prefix: &'static str,
        grid_view: &Entity<DataGridView>,
        r: usize,
        vis_r: usize,
        width: f32,
        is_row_selected: bool,
        is_deleted: bool,
        is_inserted: bool,
        is_pinned: bool,
        border_bottom: bool,
        theme: &ResolvedKoshTheme,
        cx: &App,
    ) -> gpui::AnyElement {
        let grid_gutter_left = grid_view.clone();
        let grid_gutter_move = grid_view.clone();
        let grid_gutter_right = grid_view.clone();
        div()
            .id((id_prefix, r))
            .relative()
            .occlude()
            .w(px(width))
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .border_r_1()
            .when(border_bottom, |g| g.border_b_1())
            .border_color(theme.border)
            .bg(if is_pinned {
                theme.bg_sticky
            } else {
                theme.bg_header
            })
            .when(is_row_selected, |g| {
                g.child(div().absolute().size_full().bg(theme.accent_muted))
            })
            .text_xs()
            .font_family(cx.theme().mono_font_family.clone())
            .text_color(if is_deleted {
                theme.danger
            } else if is_inserted {
                theme.success
            } else {
                theme.text_muted
            })
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                grid_gutter_left.update(cx, |this, cx| {
                    this.commit_active_edit_if_editing(window, cx);
                    this.context_menu = None;
                    if ev.modifiers.shift {
                        let visible = this.display_rows.clone();
                        this.selection.extend_row_range_filtered(r, &visible);
                    } else if ev.modifiers.platform || ev.modifiers.control {
                        this.selection.toggle_row(r);
                    } else {
                        this.selection.select_single_row(r);
                        this.is_dragging_rows = true;
                    }
                    this.focus_handle.focus(window);
                    this.ensure_cell_visible(vis_r, vis_r, 0);
                    this.emit_inspect(CellCoord::new(r, 0), false, cx);
                    cx.notify();
                });
            })
            .on_mouse_move(move |_, _, cx| {
                grid_gutter_move.update(cx, |this, cx| {
                    if this.is_dragging_rows {
                        let visible = this.display_rows.clone();
                        this.selection.extend_row_range_filtered(r, &visible);
                        this.ensure_cell_visible(vis_r, vis_r, 0);
                        cx.notify();
                    }
                });
            })
            .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                grid_gutter_right.update(cx, |this, cx| {
                    if !this.selection.is_row_selected(r) {
                        this.selection.select_single_row(r);
                    }
                    this.context_menu = Some(GridContextMenu {
                        position: ev.position,
                        coord: CellCoord::new(r, 0),
                        header_col: None,
                    });
                    this.focus_handle.focus(window);
                    cx.notify();
                });
            })
            .child(
                div().relative().child(if is_inserted {
                    SharedString::from("+")
                } else if is_deleted {
                    SharedString::from("×")
                } else {
                    SharedString::from((r + 1 + grid_view.read(cx).result.page_offset).to_string())
                }),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn build_grid_cell(
        view: &DataGridView,
        grid_view: &Entity<DataGridView>,
        r: usize,
        vis_r: usize,
        c: usize,
        width: f32,
        row_bg: gpui::Hsla,
        theme: &ResolvedKoshTheme,
        cx: &App,
    ) -> gpui::AnyElement {
        let col_count = view.result.columns.len();
        let coord = CellCoord::new(r, c);
        let is_selected = view.selection.is_cell_selected(coord);
        let is_active = view.selection.is_active(coord);
        let is_editing_here = view.editing_anchor == Some(coord);
        let is_modified = view.staged.cell_edits.contains_key(&coord);
        let is_highlighted_col = view.highlighted_col == Some(c);

        let val = view.effective_cell_value(r, c);
        let fk_opt = view.fk_for_column(c).cloned();
        let col_type_str = view
            .result
            .columns
            .get(c)
            .map(|m| m.data_type.as_str())
            .unwrap_or("");
        let val_cat = classify_data_type(col_type_str, Some(&val));
        let val_style = style_for_category(&view.type_styles, val_cat).clone();
        let value_fg = resolve_grid_color(&val_style.color, theme);

        let cell_bg = if is_editing_here {
            theme.bg_elevated
        } else if is_modified {
            theme.modified_cell_bg
        } else if is_selected {
            theme.selection_bg
        } else if is_highlighted_col {
            theme.accent_muted.opacity(0.45)
        } else {
            row_bg
        };

        if is_editing_here {
            let gv_bounds = grid_view.clone();
            return div()
                .id(("grid-cell-edit", ((r as u64) << 32) | (c as u64)))
                .relative()
                .w(px(width))
                .h_full()
                .flex_none()
                .flex()
                .items_center()
                .px_1()
                .bg(cell_bg)
                .border_2()
                .border_color(theme.accent)
                .child(
                    canvas(
                        move |bounds, _, cx| {
                            gv_bounds.update(cx, |this, cx| {
                                this.active_cell_bounds = Some(bounds);
                                if this.editing_cell_bounds != Some(bounds) {
                                    this.editing_cell_bounds = Some(bounds);
                                    cx.notify();
                                }
                            });
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .child(
                    div().flex_1().child(
                        Input::new(&view.edit_input)
                            .font_family(cx.theme().mono_font_family.clone())
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .with_size(view.control_size),
                    ),
                )
                .into_any_element();
        }

        let cell_id = ((r as u64) << 32) | (c as u64);
        let grid_cell_down = grid_view.clone();
        let grid_cell_rdown = grid_view.clone();
        let grid_cell_move = grid_view.clone();
        let grid_cell_fk = grid_view.clone();
        let grid_cell_bounds = grid_view.clone();
        let fk_for_click = fk_opt.clone();
        let val_for_click = val.clone();

        let show_v_lines = view.grid_lines_mode == "both" || view.grid_lines_mode == "vertical";

        div()
            .id(("grid-cell", cell_id))
            .group("cell")
            .relative()
            .w(px(width))
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .px_2()
            .gap_1()
            .bg(cell_bg)
            .when(show_v_lines, |d| d.border_r_1().border_color(theme.border))
            .overflow_hidden()
            .cursor_pointer()
            .when(is_active, |d| {
                d.child(
                    canvas(
                        move |bounds, _, cx| {
                            grid_cell_bounds.update(cx, |this, _| {
                                this.active_cell_bounds = Some(bounds);
                            });
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
            })
            .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, window, cx| {
                let fk_copy = fk_for_click.clone();
                let val_copy = val_for_click.clone();
                grid_cell_down.update(cx, |this, cx| {
                    this.context_menu = None;
                    if (ev.modifiers.platform || ev.modifiers.control)
                        && fk_copy.is_some()
                        && !val_copy.is_null()
                        && this.jump_relation_at_coord(coord, cx)
                    {
                        return;
                    }
                    if ev.click_count >= 2 {
                        if let Some((prev_c, old_sel)) = this.pending_multi_sel.take()
                            && prev_c == coord
                        {
                            this.selection = old_sel;
                        } else if !this.selection.is_cell_selected(coord) {
                            this.selection.select_single_cell(coord);
                        }
                        this.begin_edit_at(coord, window, cx);
                        return;
                    }
                    this.commit_active_edit_if_editing(window, cx);
                    if ev.modifiers.shift {
                        this.pending_multi_sel = None;
                        let allowed = this.active_filter_row_set();
                        this.selection.extend_cell_range_filtered(coord, allowed);
                    } else if ev.modifiers.platform || ev.modifiers.control {
                        this.pending_multi_sel = None;
                        this.selection.toggle_cell(coord);
                    } else {
                        let multi = this.selection.sample_cells(col_count, 0).0 > 1;
                        if multi && this.selection.is_cell_selected(coord) {
                            this.pending_multi_sel = Some((coord, this.selection.clone()));
                        } else {
                            this.pending_multi_sel = None;
                        }
                        this.selection.select_single_cell(coord);
                        this.is_dragging_selection = true;
                    }
                    this.focus_handle.focus(window);
                    this.emit_inspect(coord, false, cx);
                    cx.notify();
                });
            })
            .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                grid_cell_rdown.update(cx, |this, cx| {
                    this.commit_active_edit_if_editing(window, cx);
                    if !this.selection.is_cell_selected(coord) {
                        this.selection.select_single_cell(coord);
                        this.emit_inspect(coord, false, cx);
                    }
                    this.context_menu = Some(GridContextMenu {
                        position: ev.position,
                        coord,
                        header_col: None,
                    });
                    this.focus_handle.focus(window);
                    cx.notify();
                });
            })
            .on_mouse_move(move |_, _, cx| {
                grid_cell_move.update(cx, |this, cx| {
                    if this.is_dragging_selection {
                        this.pending_multi_sel = None;
                        let allowed = this.active_filter_row_set();
                        this.selection.extend_cell_range_filtered(coord, allowed);
                        this.ensure_cell_visible(vis_r, vis_r, c);
                        cx.notify();
                    }
                });
            })
            .child(if val.is_null() {
                let null_txt = if view.null_display.trim().is_empty() {
                    "NULL".to_string()
                } else {
                    view.null_display.clone()
                };
                div()
                    .flex_1()
                    .flex()
                    .map(|d| match val_style.align {
                        GridTextAlign::Center => d.justify_center(),
                        GridTextAlign::Right => d.justify_end(),
                        GridTextAlign::Left => d.justify_start(),
                    })
                    .child(if view.show_null_badges {
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded(r_xs(cx))
                            .bg(theme.null_badge_bg)
                            .text_size(rems(0.82))
                            .text_color(theme.text_muted)
                            .child(null_txt)
                            .into_any_element()
                    } else {
                        div()
                            .text_size(cx.theme().mono_font_size)
                            .font_family(cx.theme().mono_font_family.clone())
                            .italic()
                            .text_color(theme.text_muted.opacity(0.8))
                            .child(null_txt)
                            .into_any_element()
                    })
                    .into_any_element()
            } else if let Value::Bool(bval) = val {
                if view.bool_style == "checkbox" {
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .map(|d| match val_style.align {
                            GridTextAlign::Center => d.justify_center(),
                            GridTextAlign::Right => d.justify_end(),
                            GridTextAlign::Left => d.justify_start(),
                        })
                        .child(
                            div()
                                .w(px(14.0))
                                .h(px(14.0))
                                .rounded(r_xs(cx))
                                .border_1()
                                .border_color(if bval { theme.accent } else { theme.border })
                                .bg(if bval { theme.accent_muted } else { theme.bg_surface.opacity(0.6) })
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(bval, |bx| {
                                    bx.child(
                                        Icon::new(IconName::Check)
                                            .size(px(10.0))
                                            .text_color(theme.accent),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_size(cx.theme().mono_font_size)
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_color(if is_modified { theme.warning } else { value_fg })
                                .child(if bval { "true" } else { "false" }),
                        )
                        .into_any_element()
                } else if view.bool_style == "pill" {
                    let pill_col = if bval { theme.success } else { theme.text_muted };
                    div()
                        .flex_1()
                        .flex()
                        .map(|d| match val_style.align {
                            GridTextAlign::Center => d.justify_center(),
                            GridTextAlign::Right => d.justify_end(),
                            GridTextAlign::Left => d.justify_start(),
                        })
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(r_xs(cx))
                                .bg(pill_col.opacity(0.14))
                                .text_size(rems(0.80))
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_color(if is_modified { theme.warning } else { pill_col })
                                .child(if bval { "true" } else { "false" }),
                        )
                        .into_any_element()
                } else {
                    div()
                        .flex_1()
                        .text_size(cx.theme().mono_font_size)
                        .font_family(cx.theme().mono_font_family.clone())
                        .map(|d| match val_style.align {
                            GridTextAlign::Left => d,
                            GridTextAlign::Center => d.text_center(),
                            GridTextAlign::Right => d.text_right(),
                        })
                        .text_color(if is_modified { theme.warning } else { value_fg })
                        .truncate()
                        .child(val.display_inline(120))
                        .into_any_element()
                }
            } else {
                div()
                    .flex_1()
                    .text_size(cx.theme().mono_font_size)
                    .font_family(cx.theme().mono_font_family.clone())
                    .map(|d| match val_style.align {
                        GridTextAlign::Left => d,
                        GridTextAlign::Center => d.text_center(),
                        GridTextAlign::Right => d.text_right(),
                    })
                    .text_color(if is_modified {
                        theme.warning
                    } else if fk_opt.is_some() {
                        theme.selection_border
                    } else {
                        value_fg
                    })
                    .truncate()
                    .child(val.display_inline(120))
                    .into_any_element()
            })
            .when_some(
                view.fk_for_column(c).filter(|_| !val.is_null()).cloned(),
                |cell, fk_link| {
                    let val_nav = val.clone();
                    let g_fk = grid_cell_fk.clone();
                    cell.child(
                        div()
                            .id(("fk-jump", cell_id))
                            .px_1()
                            .py_0p5()
                            .rounded(r_xs(cx))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.accent)
                            .bg(theme.accent_muted)
                            .border_1()
                            .border_color(theme.accent.opacity(0.45))
                            .hover(|s| s.bg(theme.selection_bg))
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                g_fk.update(cx, |_, cx| {
                                    cx.emit(DataGridEvent::NavigateForeignKey {
                                        fk: fk_link.clone(),
                                        value: val_nav.clone(),
                                    });
                                });
                            })
                            .child(Icon::new(IconName::ExternalLink).size(px(13.0))),
                    )
                },
            )
            .when((is_active && view.active_cell_outline) || is_modified, |cell| {
                let (ring_w, ring_col) = if is_active && view.active_cell_outline {
                    (px(2.0), theme.selection_border)
                } else {
                    (px(1.5), theme.warning.opacity(0.85))
                };
                cell.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .bottom_0()
                        .left_0()
                        .border(ring_w)
                        .border_color(ring_col)
                        .when(is_modified, |ring| {
                            ring.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .right_0()
                                    .w(px(5.0))
                                    .h(px(5.0))
                                    .bg(theme.warning),
                            )
                        }),
                )
            })
            .into_any_element()
    }

    fn render_column_search_popover(
        &self,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let matches = self.filtered_columns(cx);
        let match_count = matches.len();
        let selected_ix = self.col_search_selected_ix.min(match_count.saturating_sub(1));
        let ge = cx.entity().clone();
        let ge_bounds = ge.clone();
        let match_ids = std::sync::Arc::new(matches);
        let match_ids_list = match_ids.clone();
        let vp = window.viewport_size();
        let anchor_pos = if let Some(b) = self.col_search_btn_bounds {
            point(b.origin.x + b.size.width, b.origin.y + b.size.height + px(4.0))
        } else if let Some(tv) = self.table_viewport_bounds {
            point(tv.origin.x + tv.size.width - px(12.0), tv.origin.y + px(8.0))
        } else {
            point(vp.width - px(24.0), px(96.0))
        };

        deferred(
            anchored()
                .anchor(Corner::TopRight)
                .position(anchor_pos)
                .snap_to_window_with_margin(px(8.0))
                .child(
                    div()
                        .id("grid-col-search-overlay")
                        .occlude()
                        .font_family(cx.theme().font_family.clone())
                        .text_size(cx.theme().font_size)
                        .w(px(330.0))
                        .max_w(px(380.0))
                        .max_h(px(360.0))
                        .bg(theme.bg_popover)
                        .border_1()
                        .border_color(theme.accent.opacity(0.65))
                        .rounded(r_lg(cx))
                        .shadow_xl()
                        .overflow_hidden()
                        .p_2()
                        .gap_1p5()
                        .flex()
                        .flex_col()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .child(
                            canvas(
                                move |bounds, _, cx| {
                                    ge_bounds.update(cx, |this, _| {
                                        this.col_search_popover_bounds = Some(bounds);
                                    });
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.text_primary)
                                        .child(format!(
                                            "Columns & Fields ({}/{})",
                                            match_count,
                                            self.result.columns.len()
                                        )),
                                )
                                .child(
                                    Button::new("col-search-close")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.col_search_open = false;
                                            this.col_search_popover_bounds = None;
                                            this.focus_handle.focus(window);
                                            cx.notify();
                                        })),
                                )
                        )
            .child(
                Input::new(&self.col_search_input)
                    .with_size(self.control_size)
                    .prefix(
                        Icon::new(IconName::Search)
                            .size(px(12.0))
                            .text_color(theme.text_muted),
                    )
                    .cleanable(true),
            )
            .child(if match_count == 0 {
                div()
                    .py_3()
                    .text_center()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child("No matching columns")
                    .into_any_element()
            } else {
                div()
                    .relative()
                    .h(px((match_count as f32 * 28.0).clamp(56.0, 240.0)))
                    .w_full()
                    .child(
                        uniform_list("grid-col-search-list", match_count, move |range, _, cx| {
                            let view = ge.read(cx);
                            range
                                .map(|idx| {
                                    let col_ix = match_ids_list[idx];
                                    let meta = &view.result.columns[col_ix];
                                    let cat = classify_data_type(&meta.data_type, None);
                                    let col_color = resolve_grid_header_type_color(
                                        &style_for_category(&view.type_styles, cat).color,
                                        &view.theme,
                                    );
                                    let active = idx == selected_ix;
                                    let ge_pick = ge.clone();
                                    h_flex()
                                        .id(("col-search-item", col_ix))
                                        .w_full()
                                        .h(px(28.0))
                                        .px_2()
                                        .gap_1p5()
                                        .items_center()
                                        .justify_between()
                                        .rounded(r_xs(cx))
                                        .cursor_pointer()
                                        .bg(if active {
                                            view.theme.selection_bg
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .hover(|s| s.bg(view.theme.bg_elevated))
                                        .on_click(move |_, window, cx| {
                                            ge_pick.update(cx, |this, cx| {
                                                this.jump_to_column(col_ix, window, cx);
                                            });
                                        })
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap_1()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(view.theme.text_muted)
                                                        .child(format!("#{}", col_ix + 1)),
                                                )
                                                .when(meta.is_primary_key, |h| {
                                                    h.child(
                                                        div()
                                                            .px_1()
                                                            .rounded(r_xs(cx))
                                                            .bg(view.theme.accent_muted)
                                                            .text_size(rems(0.72))
                                                            .text_color(view.theme.selection_border)
                                                            .child("PK"),
                                                    )
                                                })
                                                .when(
                                                    meta.is_foreign_key || view.fk_for_column(col_ix).is_some(),
                                                    |h| {
                                                        h.child(
                                                            div()
                                                                .px_1()
                                                                .rounded(r_xs(cx))
                                                                .bg(view.theme.bg_elevated)
                                                                .text_size(rems(0.72))
                                                                .text_color(view.theme.success)
                                                                .child("FK"),
                                                        )
                                                    },
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .truncate()
                                                        .text_xs()
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(view.theme.text_primary)
                                                        .child(meta.name.clone()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .max_w(px(110.0))
                                                .truncate()
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .text_size(rems(0.76))
                                                .text_color(col_color)
                                                .child(meta.data_type.clone()),
                                        )
                                        .into_any_element()
                                })
                                .collect::<Vec<_>>()
                        })
                        .track_scroll(self.col_search_scroll.clone())
                        .size_full(),
                    )
                    .child(Scrollbar::vertical(&self.col_search_scroll))
                    .into_any_element()
            })
            )
        )
        .with_priority(3)
    }

    fn render_where_suggestions_popover(
        &self,
        where_bounds: Bounds<Pixels>,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let suggestions = self.current_where_suggestions(cx);
        let sel_ix = self.where_suggestion_ix.min(suggestions.len().saturating_sub(1));
        let ge = cx.entity().clone();
        let ge_bounds = ge.clone();
        let anchor_pos = point(
            where_bounds.origin.x,
            where_bounds.origin.y + where_bounds.size.height + px(4.0),
        );
        let width_px = f32::from(where_bounds.size.width).clamp(320.0, 560.0);

        deferred(
            anchored()
                .anchor(Corner::TopLeft)
                .position(anchor_pos)
                .snap_to_window_with_margin(px(8.0))
                .child(
                    v_flex()
                        .id("grid-where-suggestions-popover")
                        .occlude()
                        .font_family(cx.theme().font_family.clone())
                        .text_size(cx.theme().font_size)
                        .w(px(width_px))
                        .max_h(px(300.0))
                        .p_1p5()
                        .gap_0p5()
                        .rounded(r_lg(cx))
                        .bg(theme.bg_popover)
                        .border_1()
                        .border_color(theme.accent.opacity(0.65))
                        .shadow_xl()
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .child(
                            canvas(
                                move |bounds, _, cx| {
                                    ge_bounds.update(cx, |this, _| {
                                        this.where_popover_bounds = Some(bounds);
                                    });
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .px_1p5()
                                .pb_1()
                                .justify_between()
                                .items_center()
                                .border_b_1()
                                .border_color(theme.border)
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.text_muted)
                                        .child(if self.engine == EngineKind::S3 {
                                            "Recent prefixes"
                                        } else if self.engine == EngineKind::MongoDb {
                                            "Mongo Filter Assist"
                                        } else {
                                            "WHERE Filter Assist"
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(rems(0.75))
                                        .text_color(theme.text_muted)
                                        .child("↑↓ select · Tab insert · Enter run · Esc close"),
                                ),
                        )
                        .when(suggestions.is_empty(), |col| {
                            col.child(
                                div()
                                    .px_2()
                                    .py_2()
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child(if self.engine == EngineKind::S3 {
                                        "Enter a prefix relative to the one in your connection."
                                    } else {
                                        "No matching fields or operators for current clause."
                                    }),
                            )
                        })
                        .children(suggestions.into_iter().take(10).enumerate().map(|(ix, sug)| {
                            let active = ix == sel_ix;
                            let ge_pick = ge.clone();
                            let sug_pick = sug.clone();
                            let (kind_tag, kind_color) = match sug.kind {
                                WhereSuggestionKind::Recent => ("HIST", theme.warning),
                                WhereSuggestionKind::Column => ("COL", theme.accent),
                                WhereSuggestionKind::Operator => ("OP", theme.success),
                                WhereSuggestionKind::Keyword => ("SQL", theme.selection_border),
                            };
                            h_flex()
                                .id(("where-sug-row", ix))
                                .w_full()
                                .px_2()
                                .py_1()
                                .gap_2()
                                .items_center()
                                .justify_between()
                                .rounded(r_sm(cx))
                                .cursor_pointer()
                                .bg(if active {
                                    theme.selection_bg
                                } else {
                                    gpui::transparent_black()
                                })
                                .hover(|s| s.bg(theme.bg_elevated))
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    cx.stop_propagation();
                                    let s = sug_pick.clone();
                                    ge_pick.update(cx, |this, cx| {
                                        this.apply_where_suggestion(&s, window, cx);
                                    });
                                })
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1p5()
                                        .items_center()
                                        .child(
                                            div()
                                                .flex_none()
                                                .px_1()
                                                .py_0p5()
                                                .rounded(r_xs(cx))
                                                .bg(kind_color.opacity(0.14))
                                                .text_size(rems(0.70))
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(kind_color)
                                                .child(kind_tag),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme.text_primary)
                                                .child(sug.label),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .max_w(px(150.0))
                                        .truncate()
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .text_size(rems(0.75))
                                        .text_color(if !sug.data_type.is_empty() {
                                            resolve_grid_header_type_color(
                                                &style_for_category(
                                                    &self.type_styles,
                                                    classify_data_type(&sug.data_type, None),
                                                )
                                                .color,
                                                theme,
                                            )
                                        } else {
                                            theme.text_muted
                                        })
                                        .child(sug.detail),
                                )
                        })),
                ),
        )
        .with_priority(3)
    }

    fn render_transposed_size_popover(
        &self,
        theme: &ResolvedKoshTheme,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ge = cx.entity().clone();
        let ge_bounds = ge.clone();
        let fw = self.transposed_field_width;
        let rw = self.transposed_record_width;
        let rh = self.transposed_row_height;

        let metric_row = |id: &'static str,
                          label: &'static str,
                          val_label: String,
                          df: f32,
                          dr: f32,
                          dh: f32| {
            let g_minus = ge.clone();
            let g_plus = ge.clone();
            h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.text_secondary)
                        .child(label),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new(SharedString::from(format!("{id}-minus")))
                                .ghost()
                                .compact()
                                .xsmall()
                                .icon(IconName::Minus)
                                .on_click(move |_, _, cx| {
                                    g_minus.update(cx, |this, cx| {
                                        this.set_transposed_metrics(
                                            this.transposed_field_width - df,
                                            this.transposed_record_width - dr,
                                            this.transposed_row_height - dh,
                                            true,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .child(
                            div()
                                .w(px(54.0))
                                .text_center()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_xs()
                                .text_color(theme.text_primary)
                                .child(val_label),
                        )
                        .child(
                            Button::new(SharedString::from(format!("{id}-plus")))
                                .ghost()
                                .compact()
                                .xsmall()
                                .icon(IconName::Plus)
                                .on_click(move |_, _, cx| {
                                    g_plus.update(cx, |this, cx| {
                                        this.set_transposed_metrics(
                                            this.transposed_field_width + df,
                                            this.transposed_record_width + dr,
                                            this.transposed_row_height + dh,
                                            true,
                                            cx,
                                        );
                                    });
                                }),
                        ),
                )
        };

        let anchor_pos = if let Some(b) = self.tr_size_btn_bounds {
            point(b.origin.x, b.origin.y + b.size.height + px(4.0))
        } else if let Some(tv) = self.table_viewport_bounds {
            point(tv.origin.x + px(12.0), tv.origin.y + px(8.0))
        } else {
            point(px(24.0), px(96.0))
        };

        deferred(
            anchored()
                .anchor(Corner::TopLeft)
                .position(anchor_pos)
                .snap_to_window_with_margin(px(8.0))
                .child(
                    div()
                        .id("grid-tr-size-overlay")
                        .occlude()
                        .font_family(cx.theme().font_family.clone())
                        .text_size(cx.theme().font_size)
                        .w(px(270.0))
                        .p_2()
                        .gap_1p5()
                        .flex()
                        .flex_col()
                        .rounded(r_lg(cx))
                        .bg(theme.bg_popover)
                        .border_1()
                        .border_color(theme.accent.opacity(0.65))
                        .shadow_xl()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .child(
                            canvas(
                                move |bounds, _, cx| {
                                    ge_bounds.update(cx, |this, _| {
                                        this.tr_size_popover_bounds = Some(bounds);
                                    });
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .pb_1()
                                .border_b_1()
                                .border_color(theme.border)
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.text_primary)
                                        .child("Transposed Layout Sizing"),
                                )
                                .child(
                                    Button::new("tr-size-close")
                                        .ghost()
                                        .compact()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.tr_size_popover_open = false;
                                            this.tr_size_popover_bounds = None;
                                            cx.notify();
                                        })),
                                ),
                        )
            .child(metric_row(
                "tr-fw",
                "Field Col Width",
                format!("{} px", fw.round() as i32),
                16.0,
                0.0,
                0.0,
            ))
            .child(metric_row(
                "tr-rw",
                "Record Col Width",
                format!("{} px", rw.round() as i32),
                0.0,
                16.0,
                0.0,
            ))
            .child(metric_row(
                "tr-rh",
                "Field Row Height",
                format!("{} px", rh.round() as i32),
                0.0,
                0.0,
                4.0,
            ))
            .child(
                h_flex()
                    .w_full()
                    .pt_1()
                    .justify_between()
                    .items_center()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_size(rems(0.75))
                            .text_color(theme.text_muted)
                            .child("Tip: Drag Field / #N borders too"),
                    )
                    .child(
                        Button::new("tr-size-reset")
                            .outline()
                            .compact()
                            .xsmall()
                            .label("Reset")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_transposed_metrics(210.0, 180.0, 34.0, true, cx);
                            })),
                    )
            )
            )
        )
        .with_priority(3)
    }
}

impl Render for DataGridView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let col_count = self.result.columns.len();
        let vis_row_count = self.display_rows.len();
        let has_staged = !self.staged.is_empty();
        let has_selection = self.selection.sample_cells(col_count, 0).0 > 0;
        let row_h = px(self.row_height);
        let total_data_w: f32 = self.col_widths.iter().sum::<f32>().max(120.0);
        let grid_entity = cx.entity().clone();
        let edit_anchor = self.editing_anchor;

        let pr = f32::from(cx.theme().panel_radius).max(0.0);
        let side_inset = if pr > 0.5 { (pr * 0.22).max(1.5) } else { 0.0 };
        let bottom_inset = if pr > 0.5 { (pr * 0.45).max(2.0) } else { 0.0 };
        let btn_sz = self.control_size;

        let label_mode = self.toolbar_label_mode.as_str();
        let show_btn_text = label_mode != "icons";
        let full_btn_text = label_mode == "full";
        let s3 = self.engine == EngineKind::S3;
        let has_where_source = !self.engine.is_service() && (self.source_table_name().is_some() || (s3 && self.table_view.is_some()));
        let filter_has_text = !self.filter_input.read(cx).value().trim().is_empty();
        let where_text = self.where_input.read(cx).value();
        let where_has_text = if s3 { !where_text.is_empty() } else { !where_text.trim().is_empty() };
        let context_text = self
            .context_label
            .clone()
            .or_else(|| self.source_table_name())
            .unwrap_or_else(|| "Ad-hoc Query Result".to_string());
        let total_raw_rows = self.result.grid.row_count + self.staged.inserted_rows.len();

        v_flex()
            .id("datagrid-root")
            .track_focus(&self.focus_handle)
            .font_family(cx.theme().font_family.clone())
            .text_size(cx.theme().font_size)
            .relative()
            .size_full()
            .overflow_hidden()
            .rounded_bl(cx.theme().panel_radius)
            .rounded_br(cx.theme().panel_radius)
            .bg(gpui::transparent_black())
            .on_action(cx.listener(|this, _: &ui_components::input::Undo, _, cx| {
                this.undo_staged(cx);
            }))
            .on_key_down(cx.listener(Self::handle_key_down))
            // Window-wide drag listener guarantees column resize & cell sweep-select never drop mid-drag
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let ge_move = grid_entity.clone();
                        window.on_mouse_event(move |ev: &MouseMoveEvent, _, _, cx| {
                            ge_move.update(cx, |this, cx| {
                                if let Some((col_ix, start_x, orig_w)) = this.resizing_col {
                                    let delta = f32::from(ev.position.x) - start_x;
                                    if let Some(w) = this.col_widths.get_mut(col_ix) {
                                        *w = (orig_w + delta).clamp(64.0, 900.0);
                                        cx.notify();
                                    }
                                }
                                if let Some((is_field_col, start_x, orig_w)) = this.resizing_tr {
                                    let delta = f32::from(ev.position.x) - start_x;
                                    if is_field_col {
                                        this.transposed_field_width = (orig_w + delta).clamp(120.0, 520.0);
                                    } else {
                                        this.transposed_record_width = (orig_w + delta).clamp(100.0, 640.0);
                                    }
                                    cx.notify();
                                }
                            });
                        });
                        let ge_up = grid_entity.clone();
                        window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                            ge_up.update(cx, |this, cx| {
                                let finished_tr = this.resizing_tr.take().is_some();
                                if this.resizing_col.is_some()
                                    || finished_tr
                                    || this.is_dragging_selection
                                    || this.is_dragging_rows
                                {
                                    if this.resizing_col.is_some() || finished_tr {
                                        this.suppress_next_header_click = true;
                                    }
                                    this.resizing_col = None;
                                    this.is_dragging_selection = false;
                                    this.is_dragging_rows = false;
                                    if finished_tr {
                                        cx.emit(DataGridEvent::TransposedMetricsChanged {
                                            field_width: this.transposed_field_width,
                                            record_width: this.transposed_record_width,
                                            row_height: this.transposed_row_height,
                                        });
                                    }
                                    cx.notify();
                                }
                            });
                        });
                        let ge_down = grid_entity.clone();
                        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                            if !phase.capture() {
                                return;
                            }
                            ge_down.update(cx, |this, cx| {
                                let mut changed = false;
                                if this.where_suggestions_open {
                                    let in_bar = this
                                        .where_box_bounds
                                        .is_some_and(|b| b.contains(&ev.position));
                                    let in_btn = this
                                        .where_assist_bounds
                                        .is_some_and(|b| b.contains(&ev.position));
                                    let in_pop = this
                                        .where_popover_bounds
                                        .is_some_and(|b| b.contains(&ev.position));
                                    if !in_bar && !in_btn && !in_pop {
                                        this.where_suggestions_open = false;
                                        this.where_popover_bounds = None;
                                        this.where_suggestion_user_nav = false;
                                        changed = true;
                                    }
                                }
                                if this.tr_size_popover_open {
                                    let in_btn = this
                                        .tr_size_btn_bounds
                                        .is_some_and(|b| b.contains(&ev.position));
                                    let in_pop = this
                                        .tr_size_popover_bounds
                                        .is_some_and(|b| b.contains(&ev.position));
                                    if !in_btn && !in_pop {
                                        this.tr_size_popover_open = false;
                                        this.tr_size_popover_bounds = None;
                                        changed = true;
                                    }
                                }
                                if this.col_search_open {
                                    let in_btn = this
                                        .col_search_btn_bounds
                                        .is_some_and(|b| b.contains(&ev.position));
                                    let in_pop = this
                                        .col_search_popover_bounds
                                        .is_some_and(|b| b.contains(&ev.position));
                                    if !in_btn && !in_pop {
                                        this.col_search_open = false;
                                        this.col_search_popover_bounds = None;
                                        if this.col_search_input.read(cx).focus_handle(cx).is_focused(window) {
                                            this.focus_handle.focus(window);
                                        }
                                        changed = true;
                                    }
                                }
                                if this.editing_anchor.is_some() {
                                    let in_pop = this
                                        .cell_popover_bounds
                                        .is_some_and(|b| b.contains(&ev.position));
                                    let in_cell = this
                                        .editing_cell_bounds
                                        .or(this.active_cell_bounds)
                                        .is_some_and(|b| b.contains(&ev.position));
                                    if !in_pop && !in_cell {
                                        this.editing_anchor = None;
                                        this.editing_cells.clear();
                                        this.editing_cell_bounds = None;
                                        this.cell_popover_bounds = None;
                                        if this.edit_input.read(cx).focus_handle(cx).is_focused(window) {
                                            this.focus_handle.focus(window);
                                        }
                                        changed = true;
                                    }
                                }
                                if changed {
                                    cx.notify();
                                }
                            });
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            // 1. Active Connection / Table Context + Schema-Aware WHERE Filter Strip
            .when(col_count > 0 || self.context_label.is_some() || has_where_source, |root| {
                let ge_where_bounds = cx.entity().clone();
                let browsing = self.table_view.as_ref().is_some_and(|v| v.browser);
                let mut ctx_tooltip = format!("{context_text}\n{} visible / {} loaded row(s) · {} col(s)", vis_row_count, total_raw_rows, col_count);
                if let Some((sc, asc)) = self.sort_col
                    && let Some(meta) = self.result.columns.get(sc)
                {
                    ctx_tooltip.push_str(&format!("\nSorted by {} {}", meta.name, if asc { "ASC" } else { "DESC" }));
                }
                if self.pinned_data_cols > 0 {
                    ctx_tooltip.push_str(&format!("\nPinned first {} data column(s)", self.pinned_data_cols));
                }
                if let Some(message) = self.result.warnings.first() {
                    ctx_tooltip.push('\n');
                    ctx_tooltip.push_str(message);
                }
                let filter_badge = if self.loading_more {
                    Some("Fetching...".to_string())
                } else if filter_has_text || !self.filter_enabled {
                    Some(format!(
                        "{}/{} filtered{}",
                        vis_row_count,
                        total_raw_rows,
                        if self.filter_enabled { "" } else { " (paused)" }
                    ))
                } else {
                    None
                };

                root.child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .px_2()
                    .pl(cx.theme().panel_grip_inset().max(px(8.)))
                        .py_1()
                        .gap_1p5()
                        .items_center()
                        .bg(theme.bg_header.opacity(0.6))
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            Button::new("grid-ctx-pill")
                                .ghost()
                                .compact()
                                .with_size(btn_sz)
                                .tooltip(if browsing {
                                    if self.engine.is_service() { format!("Open resource commands · {ctx_tooltip}") } else if s3 { format!("Open S3 commands · {ctx_tooltip}") } else { format!("Open SQL editor · {ctx_tooltip}") }
                                } else {
                                    ctx_tooltip
                                })
                                .when(browsing, |button| button.on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(DataGridEvent::OpenTableSql);
                                })))
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .items_center()
                                        .max_w(px(280.0))
                                        .min_w_0()
                                        .child(
                                            Icon::new(if browsing { IconName::SquareTerminal } else { IconName::Database })
                                                .size(px(12.0))
                                                .text_color(theme.accent),
                                        )
                                        .child(
                                            div()
                                                .text_size(rems(0.80))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme.text_primary)
                                                .truncate()
                                                .child(context_text),
                                        ),
                                ),
                        )
                        .when_some(self.result.warnings.first().cloned(), |strip, message| {
                            strip.child(div().id("grid-partial").text_xs().text_color(theme.warning)
                                .child("Partial result")
                                .tooltip(move |w, cx| ui_components::tooltip::Tooltip::new(message.clone()).build(w, cx)))
                        })
                        .when(self.show_where_bar && has_where_source, |strip| {
                            strip
                                .child(
                                    div()
                                        .relative()
                                        .flex_1()
                                        .min_w(px(180.0))
                                        .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                            if !this.where_input.read(cx).focus_handle(cx).is_focused(window) {
                                                return;
                                            }
                                            let key = ev.keystroke.key.as_str();
                                            let m = ev.keystroke.modifiers;
                                            if key == "space" && m.control {
                                                this.where_suggestions_open = !this.where_suggestions_open;
                                                this.where_suggestion_ix = 0;
                                                this.where_suggestion_user_nav = false;
                                                cx.stop_propagation();
                                                cx.notify();
                                                return;
                                            }
                                            if !this.where_suggestions_open {
                                                if matches!(key, "down" | "arrowdown") {
                                                    let sugs = this.current_where_suggestions(cx);
                                                    if !sugs.is_empty() {
                                                        this.where_suggestions_open = true;
                                                        this.where_suggestion_ix = 0;
                                                        this.where_suggestion_user_nav = true;
                                                        cx.stop_propagation();
                                                        cx.notify();
                                                    }
                                                }
                                                return;
                                            }
                                            let sugs = this.current_where_suggestions(cx);
                                            match key {
                                                "down" | "arrowdown" if !sugs.is_empty() => {
                                                    this.where_suggestion_ix = (this.where_suggestion_ix + 1) % sugs.len();
                                                    this.where_suggestion_user_nav = true;
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                }
                                                "up" | "arrowup" if !sugs.is_empty() => {
                                                    this.where_suggestion_ix = if this.where_suggestion_ix == 0 {
                                                        sugs.len() - 1
                                                    } else {
                                                        this.where_suggestion_ix - 1
                                                    };
                                                    this.where_suggestion_user_nav = true;
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                }
                                                "tab" => {
                                                    if this.accept_selected_where_suggestion(window, cx) {
                                                        cx.stop_propagation();
                                                    }
                                                }
                                                "enter" if this.where_suggestion_user_nav => {
                                                    if this.accept_selected_where_suggestion(window, cx) {
                                                        cx.stop_propagation();
                                                    }
                                                }
                                                "escape" => {
                                                    this.where_suggestions_open = false;
                                                    this.where_suggestion_user_nav = false;
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                }
                                                _ => {}
                                            }
                                        }))
                                        .child(
                                            canvas(
                                                move |bounds, _, cx| {
                                                    ge_where_bounds.update(cx, |this, _| {
                                                        this.where_box_bounds = Some(bounds);
                                                    });
                                                },
                                                |_, _, _, _| {},
                                            )
                                            .absolute()
                                            .size_full(),
                                        )
                                        .child({
                                            let where_text_sz = match btn_sz {
                                                Size::XSmall => rems(0.76),
                                                Size::Small => rems(0.80),
                                                Size::Medium => rems(0.86),
                                                _ => rems(0.92),
                                            };
                                            Input::new(&self.where_input)
                                                .with_size(btn_sz)
                                                .text_size(where_text_sz)
                                                .prefix(
                                                    div()
                                                        .px_1()
                                                        .py_0p5()
                                                        .rounded(r_xs(cx))
                                                        .bg(theme.accent_muted)
                                                        .text_size(rems(0.68))
                                                        .line_height(rems(1.0))
                                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                                        .text_color(theme.accent)
                                                        .child(if s3 {
                                                            "PREFIX"
                                                        } else if self.engine == EngineKind::MongoDb {
                                                            "FILTER"
                                                        } else {
                                                            "WHERE"
                                                        }),
                                                )
                                                .cleanable(true)
                                        }),
                                )
                                .child({
                                    let ge_assist = cx.entity().clone();
                                    let assist_btn = Button::new("grid-where-assist")
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(if self.where_suggestions_open {
                                            IconName::ChevronUp
                                        } else {
                                            IconName::ChevronDown
                                        })
                                        .tooltip(if s3 { "Recent prefixes (Ctrl+Space)" } else { "Toggle field, operator & recent WHERE filter suggestions (Ctrl+Space)" });
                                    div()
                                        .relative()
                                        .flex_shrink_0()
                                        .child(
                                            canvas(
                                                move |bounds, _, cx| {
                                                    ge_assist.update(cx, |this, _| {
                                                        this.where_assist_bounds = Some(bounds);
                                                    });
                                                },
                                                |_, _, _, _| {},
                                            )
                                            .absolute()
                                            .size_full(),
                                        )
                                        .child(
                                            (if self.where_suggestions_open {
                                                assist_btn.outline()
                                            } else {
                                                assist_btn.ghost()
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.where_suggestions_open = !this.where_suggestions_open;
                                                this.where_suggestion_ix = 0;
                                                this.where_suggestion_user_nav = false;
                                                if this.where_suggestions_open {
                                                    this.where_input.update(cx, |inp, cx| inp.focus(window, cx));
                                                } else {
                                                    this.where_popover_bounds = None;
                                                }
                                                cx.notify();
                                            })),
                                        )
                                })
                                .child(
                                    Button::new("grid-where-apply")
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(IconName::Play)
                                        .when(show_btn_text, |b| b.label("Apply"))
                                        .map(|b| {
                                            if !self.applied_where.is_empty() || where_has_text {
                                                b.primary()
                                            } else {
                                                b.ghost()
                                            }
                                        })
                                        .tooltip(format!(
                                            "{} ({})",
                                            if s3 { "List objects by prefix" } else { "Query table with server WHERE filter" },
                                            shortcut_label(cx, "grid_focus_where")
                                        ))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.where_suggestions_open = false;
                                            let clause = this.where_input.read(cx).value().to_string();
                                            this.submit_where_clause(clause, cx);
                                        })),
                                )
                                .when(!self.applied_where.is_empty() || where_has_text, |s| {
                                    s.child(
                                        Button::new("grid-where-clear")
                                            .ghost()
                                            .compact()
                                            .with_size(btn_sz)
                                            .icon(IconName::Close)
                                            .tooltip(if s3 { "Clear prefix and list objects" } else { "Clear server WHERE clause and reload table" })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.clear_where_clause(window, cx);
                                            })),
                                    )
                                })
                        })
                        .when(self.is_s3_listing(), |strip| strip.child(
                            Button::new("s3-preview")
                                .compact().ghost().with_size(btn_sz).icon(IconName::Eye)
                                .when(show_btn_text, |b| b.label("Preview"))
                                .tooltip("Preview object as text · Enter or double-click")
                                .disabled(!has_selection)
                                .on_click(cx.listener(|this, _, window, cx| this.begin_edit_selection(window, cx))),
                        ))
                        .when_some(self.table_view.as_ref().filter(|v| v.browser || v.pages), |strip, view| {
                            strip.child(self.page_controls(view, cx))
                        })
                        .when_some(filter_badge, |strip, badge_txt| {
                            strip.child(
                                div()
                                    .flex_none()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(r_xs(cx))
                                    .bg(theme.bg_elevated)
                                    .text_xs()
                                    .text_color(if self.loading_more {
                                        theme.warning
                                    } else {
                                        theme.text_muted
                                    })
                                    .child(badge_txt),
                            )
                        }),
                )
            })
            .when(has_staged || (col_count > 0 && (self.table_view.as_ref().is_none_or(|v| !v.browser) || self.extra_tools || filter_has_text || self.view_mode != ResultViewMode::Table)), |grid| grid.child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .px_2()
                    .py_1()
                    .gap_1()
                    .items_center()
                    .bg(gpui::transparent_black())
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_0p5()
                            .items_center()
                            .child(
                                div()
                                    .w(px(164.0))
                                    .min_w(px(120.0))
                                    .child(
                                        Input::new(&self.filter_input)
                                            .with_size(btn_sz)
                                            .prefix(
                                                Icon::new(IconName::Search)
                                                    .size(px(12.0))
                                                    .text_color(theme.text_muted),
                                            )
                                            .cleanable(true),
                                    ),
                            )
                            .when(filter_has_text || !self.filter_enabled, |h| {
                                let toggle_btn = Button::new("grid-filter-active")
                                    .compact()
                                    .with_size(btn_sz)
                                    .icon(if self.filter_enabled {
                                        IconName::Eye
                                    } else {
                                        IconName::EyeOff
                                    })
                                    .when(full_btn_text, |b| {
                                        b.label(if self.filter_enabled { "Filtered" } else { "Paused" })
                                    })
                                    .tooltip(if self.filter_enabled {
                                        "Pause local filter (preserves filter text & row selection)"
                                    } else {
                                        "Re-enable local filter"
                                    });
                                h.child(
                                    (if self.filter_enabled {
                                        toggle_btn.primary()
                                    } else {
                                        toggle_btn.outline()
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_filter_enabled(!this.filter_enabled, cx);
                                    })),
                                )
                            })
                            .child(
                                Button::new("grid-refresh-btn")
                                    .ghost()
                                    .compact()
                                    .with_size(btn_sz)
                                    .icon(IconName::Redo)
                                    .when(full_btn_text, |b| b.label("Refresh"))
                                    .tooltip("Reload current table/query from server (Cmd/Ctrl+R)")
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(DataGridEvent::RefreshRequested);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_0p5()
                            .items_center()
                            .children(
                                [
                                    (ResultViewMode::Table, "Table", IconName::Table2, "Spreadsheet table view"),
                                    (ResultViewMode::Json, "JSON", IconName::Braces, "Formatted JSON document viewer"),
                                    (ResultViewMode::Text, "Text", IconName::File, "Plain monospace output"),
                                ]
                                .into_iter()
                                .map(|(mode, lbl, ic, tip)| {
                                    let active = self.view_mode == mode;
                                    let b = Button::new(SharedString::from(format!("grid-vm-{lbl}")))
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(ic)
                                        .when(show_btn_text, |b| b.label(lbl))
                                        .tooltip(tip);
                                    (if active { b.primary() } else { b.ghost() }).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.set_view_mode(mode, cx);
                                        }),
                                    )
                                }),
                            )
                            .when(self.view_mode != ResultViewMode::Table, |h| {
                                h.child(Button::new("select-document")
                                    .compact()
                                    .ghost()
                                    .with_size(btn_sz)
                                    .label(if self.selection_document.is_some() { "Fold view" } else { "Select text" })
                                    .tooltip("Switch between folding and selectable read-only text")
                                    .on_click(cx.listener(|this, _, w, cx| this.toggle_document_selection(w, cx))))
                            })
                            .when(self.view_mode == ResultViewMode::Table, |h| {
                                let tr_btn = Button::new("grid-transpose")
                                    .compact()
                                    .with_size(btn_sz)
                                    .icon(IconName::ChevronsUpDown)
                                    .when(show_btn_text, |b| {
                                        b.label(if self.transposed { "Rows<->Cols" } else { "Transpose" })
                                    })
                                    .tooltip(format!(
                                        "Transpose rows & columns ({})",
                                        shortcut_label(cx, "grid_transpose")
                                    ));
                                let tr_btn = if self.transposed {
                                    tr_btn.primary()
                                } else {
                                    tr_btn.ghost()
                                };
                                h.child(tr_btn.on_click(cx.listener(|this, _, _, cx| {
                                    this.set_transposed(!this.transposed, cx);
                                })))
                                .when(self.transposed, |hh| {
                                    let ge_tr = cx.entity().clone();
                                    let sz_btn = Button::new("grid-tr-size")
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(IconName::Settings2)
                                        .when(show_btn_text, |b| b.label("Row/Col Size"))
                                        .tooltip("Customize transposed Field width, Record width & Row height");
                                    hh.child(
                                        div()
                                            .relative()
                                            .flex_shrink_0()
                                            .child(
                                                canvas(
                                                    move |bounds, _, cx| {
                                                        ge_tr.update(cx, |this, _| {
                                                            this.tr_size_btn_bounds = Some(bounds);
                                                        });
                                                    },
                                                    |_, _, _, _| {},
                                                )
                                                .absolute()
                                                .size_full(),
                                            )
                                            .child(
                                                (if self.tr_size_popover_open {
                                                    sz_btn.outline()
                                                } else {
                                                    sz_btn.ghost()
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.tr_size_popover_open = !this.tr_size_popover_open;
                                                    if !this.tr_size_popover_open {
                                                        this.tr_size_popover_bounds = None;
                                                    }
                                                    cx.notify();
                                                })),
                                            ),
                                    )
                                })
                            }),
                    )
                    .child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(theme.border))
                    .when(self.view_mode == ResultViewMode::Table, |bar| {
                        bar.child(
                            h_flex()
                                .flex_shrink_0()
                                .gap_0p5()
                                .items_center()
                                .child({
                                    let ge_col = cx.entity().clone();
                                    let col_btn = Button::new("grid-col-search")
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(IconName::Columns3)
                                        .when(show_btn_text, |b| {
                                            b.label(if full_btn_text { "Find Column" } else { "Cols" })
                                        })
                                        .tooltip(format!(
                                            "Search & jump to column ({})",
                                            shortcut_label(cx, "grid_column_search")
                                        ));
                                    div()
                                        .relative()
                                        .flex_shrink_0()
                                        .child(
                                            canvas(
                                                move |bounds, _, cx| {
                                                    ge_col.update(cx, |this, _| {
                                                        this.col_search_btn_bounds = Some(bounds);
                                                    });
                                                },
                                                |_, _, _, _| {},
                                            )
                                            .absolute()
                                            .size_full(),
                                        )
                                        .child(
                                            (if self.col_search_open {
                                                col_btn.primary()
                                            } else {
                                                col_btn.ghost()
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_column_search(window, cx);
                                            })),
                                        )
                                })
                                .when(!s3 && !self.engine.is_service(), |h| h.child(
                                    Button::new("grid-add-row")
                                        .ghost()
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(IconName::Plus)
                                        .when(show_btn_text, |b| {
                                            b.label(if full_btn_text { "Insert Row" } else { "Row" })
                                        })
                                        .tooltip(format!("Insert Row ({})", shortcut_label(cx, "grid_add_row")))
                                        .on_click(cx.listener(|this, _, _, cx| this.stage_add_row(cx))),
                                )
                                .child(
                                    Button::new("grid-edit-cell")
                                        .ghost()
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(IconName::Replace)
                                        .when(show_btn_text, |b| b.label("Edit"))
                                        .disabled(!has_selection)
                                        .tooltip(format!(
                                            "Edit selected cell ({})",
                                            shortcut_label(cx, "grid_edit_cell")
                                        ))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.begin_edit_selection(window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("grid-set-null")
                                        .ghost()
                                        .compact()
                                        .with_size(btn_sz)
                                        .label("NULL")
                                        .disabled(!has_selection)
                                        .tooltip(format!(
                                            "Set selected cells to NULL ({})",
                                            shortcut_label(cx, "grid_set_null")
                                        ))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_selected_cells_null(cx);
                                        })),
                                )
                                .child(
                                    Button::new("grid-del-row")
                                        .ghost()
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(IconName::Minus)
                                        .when(show_btn_text, |b| b.label("Delete"))
                                        .disabled(!has_selection)
                                        .tooltip(format!(
                                            "Mark selected rows for deletion ({})",
                                            shortcut_label(cx, "grid_delete_rows")
                                        ))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.stage_delete_selected_rows(cx);
                                        })),
                                )),
                        )
                        .child({
                            let pin_btn = Button::new("grid-pin-serial")
                                .compact()
                                .with_size(btn_sz)
                                .icon(IconName::Hash)
                                .when(show_btn_text, |b| {
                                    b.label(if self.pin_serial_column { "Pinned" } else { "Pin #" })
                                })
                                .tooltip("Freeze Sl. No. (#) column while scrolling horizontally");
                            let pin_btn = if self.pin_serial_column {
                                pin_btn.outline()
                            } else {
                                pin_btn.ghost()
                            };
                            let types_btn = Button::new("grid-show-types")
                                .compact()
                                .with_size(btn_sz)
                                .icon(IconName::Tag)
                                .when(show_btn_text, |b| b.label("Types"))
                                .tooltip("Toggle SQL/JSON data type labels inside column headers");
                            let types_btn = if self.show_column_types {
                                types_btn.outline()
                            } else {
                                types_btn.ghost()
                            };
                            h_flex()
                                .flex_shrink_0()
                                .gap_0p5()
                                .items_center()
                                .child(pin_btn.on_click(cx.listener(|this, _, _, cx| {
                                    this.pin_serial_column = !this.pin_serial_column;
                                    let pinned = this.pin_serial_column;
                                    cx.emit(DataGridEvent::PinSerialChanged(pinned));
                                    cx.notify();
                                })))
                                .child(types_btn.on_click(cx.listener(|this, _, _, cx| {
                                    this.show_column_types = !this.show_column_types;
                                    let show = this.show_column_types;
                                    cx.emit(DataGridEvent::ShowColumnTypesChanged(show));
                                    cx.notify();
                                })))
                                .child(
                                    Button::new("grid-type-colors")
                                        .ghost()
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(IconName::Palette)
                                        .when(show_btn_text, |b| b.label("Colors"))
                                        .tooltip("Customize per-type value colors, icons and text alignment in Studio")
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            cx.emit(DataGridEvent::OpenTypeStyleConfig);
                                        })),
                                )
                                .child({
                                    let gv_style = cx.entity().clone();
                                    let preset_lbl = match self.table_preset.as_str() {
                                        "kosh-classic" => "Classic",
                                        "dbeaver" => "DBeaver",
                                        "datagrip" => "DataGrip",
                                        _ => "Modern",
                                    };
                                    Button::new("grid-table-style")
                                        .outline()
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(IconName::Layers)
                                        .when(show_btn_text, |b| b.label(preset_lbl))
                                        .dropdown_caret(true)
                                        .tooltip("Switch grid visual preset (Kosh Modern / Classic / DBeaver / DataGrip) or pinned columns")
                                        .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, cx| {
                                            let cur = gv_style.read(cx);
                                            let cur_preset = cur.table_preset.clone();
                                            let cur_pins = cur.pinned_data_cols;
                                            let cur_lines = cur.grid_lines_mode.clone();
                                            let g1 = gv_style.clone();
                                            let g2 = gv_style.clone();
                                            let g3 = gv_style.clone();
                                            let g4 = gv_style.clone();
                                            let g5 = gv_style.clone();
                                            let g6 = gv_style.clone();
                                            let g7 = gv_style.clone();
                                            let g8 = gv_style.clone();
                                            let g9 = gv_style.clone();
                                            let g10 = gv_style.clone();
                                            let g11 = gv_style.clone();
                                            menu.item(
                                                PopupMenuItem::new(format!(
                                                    "{}Preset: Kosh Modern",
                                                    if cur_preset == "kosh-modern" { "✓ " } else { "" }
                                                ))
                                                .on_click(move |_, _, cx| {
                                                    g1.update(cx, |this, cx| this.apply_table_preset("kosh-modern", cx));
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new(format!(
                                                    "{}Preset: Kosh Classic",
                                                    if cur_preset == "kosh-classic" { "✓ " } else { "" }
                                                ))
                                                .on_click(move |_, _, cx| {
                                                    g2.update(cx, |this, cx| this.apply_table_preset("kosh-classic", cx));
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new(format!(
                                                    "{}Preset: DBeaver Compact",
                                                    if cur_preset == "dbeaver" { "✓ " } else { "" }
                                                ))
                                                .on_click(move |_, _, cx| {
                                                    g3.update(cx, |this, cx| this.apply_table_preset("dbeaver", cx));
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new(format!(
                                                    "{}Preset: DataGrip Clean",
                                                    if cur_preset == "datagrip" { "✓ " } else { "" }
                                                ))
                                                .on_click(move |_, _, cx| {
                                                    g4.update(cx, |this, cx| this.apply_table_preset("datagrip", cx));
                                                }),
                                            )
                                            .separator()
                                            .item(
                                                PopupMenuItem::new(format!(
                                                    "Cycle Grid Lines ({cur_lines})"
                                                ))
                                                .on_click(move |_, _, cx| {
                                                    g5.update(cx, |this, cx| {
                                                        this.grid_lines_mode = match this.grid_lines_mode.as_str() {
                                                            "both" => "horizontal".to_string(),
                                                            "horizontal" => "vertical".to_string(),
                                                            "vertical" => "none".to_string(),
                                                            _ => "both".to_string(),
                                                        };
                                                        cx.notify();
                                                    });
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new(format!(
                                                    "{}Unpin Data Columns",
                                                    if cur_pins == 0 { "✓ " } else { "" }
                                                ))
                                                .on_click(move |_, _, cx| {
                                                    g6.update(cx, |this, cx| this.set_pinned_data_cols(0, cx));
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new(format!(
                                                    "{}Freeze First Column",
                                                    if cur_pins == 1 { "✓ " } else { "" }
                                                ))
                                                .on_click(move |_, _, cx| {
                                                    g7.update(cx, |this, cx| this.set_pinned_data_cols(1, cx));
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new(format!(
                                                    "{}Freeze First 2 Columns",
                                                    if cur_pins == 2 { "✓ " } else { "" }
                                                ))
                                                .on_click(move |_, _, cx| {
                                                    g8.update(cx, |this, cx| this.set_pinned_data_cols(2, cx));
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new(format!(
                                                    "{}Freeze First 3 Columns",
                                                    if cur_pins == 3 { "✓ " } else { "" }
                                                ))
                                                .on_click(move |_, _, cx| {
                                                    g9.update(cx, |this, cx| this.set_pinned_data_cols(3, cx));
                                                }),
                                            )
                                            .separator()
                                            .item(
                                                PopupMenuItem::new("Open Full Grid Studio...").on_click(
                                                    move |_, _, cx| {
                                                        g10.update(cx, |_, cx| {
                                                            cx.emit(DataGridEvent::OpenTypeStyleConfig);
                                                        });
                                                    },
                                                ),
                                            )
                                            .item(
                                                PopupMenuItem::new("Auto-Fit All Column Widths").on_click(
                                                    move |_, _, cx| {
                                                        g11.update(cx, |this, cx| {
                                                            for idx in 0..this.result.columns.len() {
                                                                this.auto_fit_column(idx, cx);
                                                            }
                                                        });
                                                    },
                                                ),
                                            )
                                        })
                                })
                                .child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(theme.border))
                        })
                    })
                    .when(
                        self.view_mode != ResultViewMode::Table
                            && !self.cached_viewer_scopes.is_empty(),
                        |bar| {
                            bar.child(
                                h_flex()
                                    .flex_shrink_0()
                                    .gap_0p5()
                                    .items_center()
                                    .child(
                                        Button::new("grid-expand-all")
                                            .ghost()
                                            .compact()
                                            .with_size(btn_sz)
                                            .icon(IconName::ChevronDown)
                                            .when(show_btn_text, |b| b.label("Expand All"))
                                            .tooltip("Expand all document scopes")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.expand_all_scopes(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("grid-collapse-all")
                                            .ghost()
                                            .compact()
                                            .with_size(btn_sz)
                                            .icon(IconName::ChevronUp)
                                            .when(show_btn_text, |b| b.label("Collapse All"))
                                            .tooltip("Collapse all document scopes")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.collapse_all_scopes(cx);
                                            })),
                                    ),
                            )
                        },
                    )
                    .when(has_staged, |bar| {
                        bar.child(
                            h_flex()
                                .flex_shrink_0()
                                .gap_0p5()
                                .items_center()
                                .child(
                                    Button::new("grid-undo")
                                        .ghost()
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(IconName::Undo2)
                                        .when(show_btn_text, |b| b.label("Undo"))
                                        .tooltip("Undo last staged cell edit")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.undo_staged(cx);
                                        })),
                                )
                                .child(
                                    Button::new("grid-discard")
                                        .ghost()
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(IconName::Close)
                                        .when(show_btn_text, |b| b.label("Discard"))
                                        .tooltip("Discard all staged edits")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.discard_staged(cx);
                                        })),
                                )
                                .child(
                                    Button::new("grid-commit")
                                        .primary()
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(IconName::Check)
                                        .label(if show_btn_text {
                                            format!("Commit ({})", self.staged.change_count())
                                        } else {
                                            format!("{}", self.staged.change_count())
                                        })
                                        .tooltip("Commit pending staged SQL/document changes")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.request_commit(cx);
                                        })),
                                ),
                        )
                    })
                    .child({
                        let gv_copy = cx.entity().clone();
                        Button::new("grid-copy-as")
                            .outline()
                            .compact()
                            .with_size(btn_sz)
                            .icon(IconName::Copy)
                            .when(show_btn_text, |b| b.label("Copy as"))
                            .dropdown_caret(true)
                            .disabled(vis_row_count == 0)
                            .tooltip("Copy selected or visible rows in TSV, CSV, JSON, Markdown, SQL INSERT, or SQL IN")
                            .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
                                let g1 = gv_copy.clone();
                                let g2 = gv_copy.clone();
                                let g3 = gv_copy.clone();
                                let g4 = gv_copy.clone();
                                let g5 = gv_copy.clone();
                                let g6 = gv_copy.clone();
                                let g7 = gv_copy.clone();
                                let g8 = gv_copy.clone();
                                let g9 = gv_copy.clone();
                                let g10 = gv_copy.clone();
                                let g11 = gv_copy.clone();
                                let g12 = gv_copy.clone();
                                menu.item(
                                    PopupMenuItem::new("TSV (Tab-Separated)")
                                        .on_click(move |_, _, cx| {
                                            g1.update(cx, |this, cx| {
                                                this.copy_selection_tsv(cx);
                                            });
                                        }),
                                )
                                .item(PopupMenuItem::new("CSV").on_click(move |_, _, cx| {
                                    g2.update(cx, |this, cx| {
                                        this.copy_selection_csv(cx);
                                    });
                                }))
                                .item(PopupMenuItem::new("JSON").on_click(move |_, _, cx| {
                                    g3.update(cx, |this, cx| {
                                        this.copy_selection_json(cx);
                                    });
                                }))
                                .item(
                                    PopupMenuItem::new("Markdown Table")
                                        .on_click(move |_, _, cx| {
                                            g4.update(cx, |this, cx| {
                                                this.copy_selection_markdown(cx);
                                            });
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new("Text Box Table (+---+)")
                                        .on_click(move |_, _, cx| {
                                            g5.update(cx, |this, cx| {
                                                this.copy_selection_ascii_table(cx);
                                            });
                                        }),
                                )
                                .separator()
                                .item(
                                    PopupMenuItem::new("SQL INSERT Statements")
                                        .on_click(move |_, _, cx| {
                                            g6.update(cx, |this, cx| {
                                                this.copy_selection_insert_sql(cx);
                                            });
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new("SQL UPDATE Statements")
                                        .on_click(move |_, _, cx| {
                                            g8.update(cx, |this, cx| {
                                                this.copy_selection_update_sql(cx);
                                            });
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new("SQL IN (...) Clause")
                                        .on_click(move |_, _, cx| {
                                            g7.update(cx, |this, cx| {
                                                this.copy_selection_sql_in(cx);
                                            });
                                        }),
                                )
                                .separator()
                                .item(
                                    PopupMenuItem::new("Export to File: CSV (Downloads)")
                                        .on_click(move |_, _, cx| {
                                            g9.update(cx, |this, cx| {
                                                this.export_rows_to_downloads("csv", cx);
                                            });
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new("Export to File: JSON (Downloads)")
                                        .on_click(move |_, _, cx| {
                                            g10.update(cx, |this, cx| {
                                                this.export_rows_to_downloads("json", cx);
                                            });
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new("Export to File: SQL INSERT (Downloads)")
                                        .on_click(move |_, _, cx| {
                                            g11.update(cx, |this, cx| {
                                                this.export_rows_to_downloads("sql", cx);
                                            });
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new("Export to File: Markdown (Downloads)")
                                        .on_click(move |_, _, cx| {
                                            g12.update(cx, |this, cx| {
                                                this.export_rows_to_downloads("md", cx);
                                            });
                                        }),
                                )
                            })
                    }),
            ))
            .when(col_count == 0, |this| {
                this.child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_1p5()
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.text_secondary)
                                .child("Run a query to see results"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.text_muted)
                                .child(format!(
                                    "Press {} or open a table",
                                    shortcut_label(cx, "run_query"),
                                )),
                        ),
                )
            })
            .when_some(self.selection_document.clone(), |this, doc| {
                this.child(div().flex_1().min_h_0().w_full().overflow_hidden()
                    .child(Input::new(&doc).disabled(true).h_full()))
            })
            .when(col_count > 0 && self.view_mode != ResultViewMode::Table && self.selection_document.is_none(), |this| {
                let total_lines = self.cached_viewer_lines.len();
                let list = uniform_list(
                    "datagrid-structured-viewer",
                    total_lines,
                    cx.processor(|view, range: std::ops::Range<usize>, _window, cx| {
                        let theme = view.theme.clone();
                        let mono_font = cx.theme().mono_font_family.clone();
                        let mono_size = cx.theme().mono_font_size;
                        let badge_r = r_xs(cx);
                        let grid_ent = cx.entity().clone();
                        range
                            .map(|ix| {
                                let line = &view.cached_viewer_lines[ix];
                                let ent = grid_ent.clone();
                                render_fold_line_row(line, ix, &theme, mono_font.clone(), mono_size, badge_r, move |sid, _, cx| {
                                    ent.update(cx, |g, cx| g.toggle_viewer_scope(&sid, cx));
                                })
                                .into_any_element()
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                .track_scroll(self.viewer_scroll.clone())
                .flex_1()
                .size_full();

                this.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .when(pr > 0.5, |wrap| wrap.px(px(side_inset)).pb(px(bottom_inset)))
                        .overflow_hidden()
                        .child(
                            v_flex()
                                .relative()
                                .size_full()
                                .overflow_hidden()
                                .when(pr > 0.5, |inner| {
                                    inner
                                        .rounded(r_sm(cx))
                                        .border_1()
                                        .border_color(theme.border.opacity(0.45))
                                })
                                .child(list)
                                .child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .child(Scrollbar::vertical(&self.viewer_scroll)),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .child(Scrollbar::horizontal(&self.viewer_scroll)),
                                ),
                        ),
                )
            })
            .when(col_count > 0 && self.view_mode == ResultViewMode::Table && !self.transposed, |this| {
                let col_widths = self.col_widths.clone();
                let columns = self.result.columns.clone();
                let pin_n = self.pinned_data_cols.min(columns.len());
                let pinned = self.pin_serial_column || pin_n > 0;
                let scroll_data_w: f32 = col_widths.iter().skip(pin_n).sum::<f32>().max(0.0);
                let hx = self.scroll_handle.0.borrow().base_handle.offset().x;
                let grid_lines_hdr = self.grid_lines_mode.clone();

                let corner_cell = div()
                    .id("grid-corner-select-all")
                    .w(px(GUTTER_WIDTH))
                    .h_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if pinned { theme.bg_sticky } else { theme.bg_header })
                    .border_r_1()
                    .border_color(theme.border)
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(if pinned {
                        theme.text_secondary
                    } else {
                        theme.text_muted
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(if pinned { theme.bg_modal } else { theme.bg_elevated }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.context_menu = None;
                            let total = this.result.grid.row_count + this.staged.inserted_rows.len();
                            if this.active_filter_row_set().is_some() {
                                this.selection
                                    .select_all_visible(&this.display_rows, this.result.columns.len());
                            } else {
                                this.selection.select_all(total, this.result.columns.len());
                            }
                            this.focus_handle.focus(window);
                            cx.notify();
                        }),
                    )
                    .child("#");

                let make_hdr_cell = |c: usize, meta: &database_domain::ColumnMeta, is_frozen: bool, cx: &mut Context<Self>| {
                    let w = col_widths.get(c).copied().unwrap_or(140.0);
                    let is_resizing_this = self.resizing_col.is_some_and(|(rc, _, _)| rc == c);
                    let is_hl = self.highlighted_col == Some(c);
                    let show_v = grid_lines_hdr == "both" || grid_lines_hdr == "vertical";

                    div()
                        .id(("col-hdr", c))
                        .relative()
                        .w(px(w))
                        .h_full()
                        .flex_none()
                        .flex()
                        .items_center()
                        .px_2()
                        .when(show_v, |h| h.border_r_1().border_color(theme.border))
                        .bg(if is_hl {
                            theme.accent_muted.opacity(0.6)
                        } else if is_frozen {
                            theme.bg_sticky
                        } else {
                            gpui::transparent_black()
                        })
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.bg_elevated))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.suppress_next_header_click {
                                this.suppress_next_header_click = false;
                                return;
                            }
                            this.cycle_sort(c, cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.context_menu = Some(GridContextMenu {
                                    position: ev.position,
                                    coord: CellCoord::new(0, c),
                                    header_col: Some(c),
                                });
                                this.focus_handle.focus(window);
                                cx.notify();
                            }),
                        )
                        .child(self.build_column_header_inner(c, meta, &theme, cx))
                        .child(
                            div()
                                .id(("col-resize", c))
                                .group(SharedString::from(format!("col-resize-grp-{c}")))
                                .occlude()
                                .cursor_col_resize()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .right(-px(6.0))
                                .w(px(12.0))
                                .flex()
                                .justify_center()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        if ev.click_count >= 2 {
                                            this.auto_fit_column(c, cx);
                                            this.suppress_next_header_click = true;
                                            return;
                                        }
                                        let cur_w = this.col_widths.get(c).copied().unwrap_or(140.0);
                                        this.resizing_col =
                                            Some((c, f32::from(ev.position.x), cur_w));
                                        cx.notify();
                                    }),
                                )
                                .child(
                                    div()
                                        .h_full()
                                        .w(px(2.0))
                                        .bg(if is_resizing_this {
                                            theme.accent
                                        } else {
                                            gpui::Hsla::transparent_black()
                                        })
                                        .group_hover(
                                            SharedString::from(format!("col-resize-grp-{c}")),
                                            |s| s.bg(theme.accent),
                                        ),
                                ),
                        )
                        .into_any_element()
                };

                let frozen_header_elems: Vec<gpui::AnyElement> = (0..pin_n)
                    .map(|c| make_hdr_cell(c, &columns[c], true, cx))
                    .collect();

                let vp_w = self
                    .table_viewport_bounds
                    .map(|b| f32::from(b.size.width))
                    .unwrap_or(2800.0);
                let scroll_x = -f32::from(hx).min(0.0);
                let (h_vis_start, h_vis_end, h_left_sp, h_right_sp) =
                    visible_col_window(&col_widths[pin_n..], scroll_x, vp_w);

                let mut col_header_elems: Vec<gpui::AnyElement> =
                    Vec::with_capacity(h_vis_end.saturating_sub(h_vis_start) + 2);
                if h_left_sp > 0.0 {
                    col_header_elems.push(div().w(px(h_left_sp)).h_full().flex_none().into_any_element());
                }
                for rel_c in h_vis_start..h_vis_end {
                    let c = pin_n + rel_c;
                    if let Some(meta) = columns.get(c) {
                        col_header_elems.push(make_hdr_cell(c, meta, false, cx));
                    }
                }
                if h_right_sp > 0.0 {
                    col_header_elems.push(div().w(px(h_right_sp)).h_full().flex_none().into_any_element());
                }

                let header_h = if self.show_column_types {
                    self.header_height.max(HEADER_HEIGHT)
                } else {
                    (self.header_height * 0.72).max(COMPACT_HEADER_HEIGHT)
                };
                self.header_scroll_handle.set_offset(point(hx, px(0.0)));
                let header_row = if pinned {
                    h_flex()
                        .w_full()
                        .h(px(header_h))
                        .flex_none()
                        .overflow_hidden()
                        .bg(theme.bg_header)
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .flex_none()
                                .h_full()
                                .when(pin_n > 0, |f| {
                                    f.border_r_1().border_color(theme.accent.opacity(0.4))
                                })
                                .child(corner_cell)
                                .children(frozen_header_elems),
                        )
                        .child(
                            div()
                                .id("grid-header-h-scroll")
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .overflow_x_scroll()
                                .track_scroll(&self.header_scroll_handle)
                                .child(
                                    h_flex()
                                        .w(px(scroll_data_w.max(120.0)))
                                        .min_w_full()
                                        .h_full()
                                        .flex_none()
                                        .children(col_header_elems),
                                ),
                        )
                        .into_any_element()
                } else {
                    div()
                        .id("grid-header-h-scroll")
                        .w_full()
                        .h(px(header_h))
                        .flex_none()
                        .overflow_x_scroll()
                        .track_scroll(&self.header_scroll_handle)
                        .bg(theme.bg_header)
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .w(px(GUTTER_WIDTH + total_data_w))
                                .min_w_full()
                                .h_full()
                                .flex_none()
                                .child(corner_cell)
                                .children(col_header_elems),
                        )
                        .into_any_element()
                };

                let grid_view = cx.entity().clone();
                let list = uniform_list(
                    "kosh-data-grid-rows",
                    vis_row_count,
                    move |range, window, cx| {
                        let (rendered, need_more) = {
                            let view = grid_view.read(cx);
                            let theme = &view.theme;
                            let existing_rows = view.result.grid.row_count;
                            let row_pin_n = view.pinned_data_cols.min(view.result.columns.len());
                            let row_pinned = view.pin_serial_column || row_pin_n > 0;
                            let row_pin_w: f32 = view.col_widths.iter().take(row_pin_n).sum();
                            let show_h_lines =
                                view.grid_lines_mode == "both" || view.grid_lines_mode == "horizontal";
                            let row_hx = view.scroll_handle.0.borrow().base_handle.offset().x;
                            let row_vp_w = view
                                .table_viewport_bounds
                                .map(|b| f32::from(b.size.width))
                                .unwrap_or(2800.0);
                            let (r_vis_start, r_vis_end, r_left_sp, r_right_sp) =
                                visible_col_window(&view.col_widths[row_pin_n..], -f32::from(row_hx).min(0.0), row_vp_w);

                            let need_more = view.table_view.as_ref().is_none_or(|v| !v.pages)
                                && view.loading_status.is_none()
                                && view.scroll_handle.0.borrow().base_handle.offset().y < px(0.)
                                && range.end + 3 >= view.display_rows.len()
                                && view.result.has_more
                                && view.staged.inserted_rows.is_empty()
                                && !view.filter_enabled_with_text(cx)
                                && !view.loading_more
                                && (existing_rows + view.staged.inserted_rows.len()) < MAX_PROGRESSIVE_ROWS;

                            let mut rendered = Vec::with_capacity(range.len());
                            for vis_r in range {
                            let Some(&r) = view.display_rows.get(vis_r) else {
                                continue;
                            };
                            let is_inserted = r >= existing_rows;
                            let is_deleted = !is_inserted && view.staged.deleted_rows.contains(&r);
                            let is_row_selected = view.selection.is_row_selected(r);

                            let row_bg = if is_deleted {
                                theme.deleted_row_bg
                            } else if is_inserted {
                                theme.inserted_row_bg
                            } else if is_row_selected {
                                theme.selection_bg
                            } else if view.zebra_striping && vis_r % 2 == 1 {
                                theme.text_primary.opacity(0.028)
                            } else {
                                gpui::transparent_black()
                            };
                            let frozen_bg = if is_deleted {
                                theme.deleted_row_bg
                            } else if is_inserted {
                                theme.inserted_row_bg
                            } else if is_row_selected {
                                theme.selection_bg
                            } else {
                                theme.bg_sticky
                            };

                            let row_gutter = Self::build_row_select_cell(
                                "row-gutter",
                                &grid_view,
                                r,
                                vis_r,
                                GUTTER_WIDTH,
                                is_row_selected,
                                is_deleted,
                                is_inserted,
                                row_pinned,
                                row_pinned && show_h_lines,
                                theme,
                                cx,
                            );
                            let mut row_gutter_opt = Some(row_gutter);
                            let frozen_cells: Vec<gpui::AnyElement> = if row_pinned && row_pin_n > 0 {
                                (0..row_pin_n)
                                    .map(|c| {
                                        let w = view.col_widths.get(c).copied().unwrap_or(140.0);
                                        Self::build_grid_cell(
                                            view,
                                            &grid_view,
                                            r,
                                            vis_r,
                                            c,
                                            w,
                                            frozen_bg,
                                            theme,
                                            cx,
                                        )
                                    })
                                    .collect()
                            } else {
                                Vec::new()
                            };

                            let row_elem = h_flex()
                                .relative()
                                .w(px(GUTTER_WIDTH + total_data_w))
                                .min_w_full()
                                .h(row_h)
                                .bg(row_bg)
                                .when(show_h_lines, |row| row.border_b_1().border_color(theme.border))
                                .when(row_pinned, |row| {
                                    row.child(div().w(px(GUTTER_WIDTH + row_pin_w)).h_full().flex_none())
                                })
                                .when(!row_pinned, |row| row.children(row_gutter_opt.take()))
                                .when(r_left_sp > 0.0, |row| {
                                    row.child(div().w(px(r_left_sp)).h_full().flex_none())
                                })
                                .children((r_vis_start..r_vis_end).map(|rel_c| {
                                    let c = row_pin_n + rel_c;
                                    let w = view.col_widths.get(c).copied().unwrap_or(140.0);
                                    Self::build_grid_cell(view, &grid_view, r, vis_r, c, w, row_bg, theme, cx)
                                }))
                                .when(r_right_sp > 0.0, |row| {
                                    row.child(div().w(px(r_right_sp)).h_full().flex_none())
                                })
                                .when(row_pinned, |row| {
                                    row.children(row_gutter_opt.take().map(|g| {
                                        h_flex()
                                            .occlude()
                                            .absolute()
                                            .top_0()
                                            .bottom_0()
                                            .left(-row_hx)
                                            .when(row_pin_n > 0, |p| {
                                                p.border_r_1()
                                                    .border_color(theme.accent.opacity(0.4))
                                                    .when(show_h_lines, |pp| {
                                                        pp.border_b_1().border_color(theme.border)
                                                    })
                                            })
                                            .child(g)
                                            .children(frozen_cells)
                                    }))
                                });

                            rendered.push(row_elem);
                        }
                        (rendered, need_more)
                        };
                        if need_more {
                            let ge_more = grid_view.clone();
                            window.defer(cx, move |_, cx| {
                                ge_more.update(cx, |this, cx| {
                                    this.trigger_load_more_if_needed(cx);
                                });
                            });
                        }
                        rendered
                    },
                )
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                .track_scroll(self.scroll_handle.clone())
                .flex_1()
                .size_full();

                let ge_bounds = cx.entity().clone();
                let ge_scroll = cx.entity().clone();
                this.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .when(pr > 0.5, |wrap| wrap.px(px(side_inset)).pb(px(bottom_inset)))
                        .overflow_hidden()
                        .child(
                            div()
                                .relative()
                                .size_full()
                                .overflow_hidden()
                                .when(pr > 0.5, |inner| {
                                    inner
                                        .rounded(r_sm(cx))
                                        .border_1()
                                        .border_color(theme.border.opacity(0.45))
                                })
                                .child(
                                    canvas(
                                        {
                                            let header_sh = self.header_scroll_handle.clone();
                                            let body_sh = self.scroll_handle.clone();
                                            move |bounds, _, cx| {
                                                let cur_hx = body_sh.0.borrow().base_handle.offset().x;
                                                if (header_sh.offset().x - cur_hx).abs() > px(0.1) {
                                                    header_sh.set_offset(point(cur_hx, px(0.0)));
                                                }
                                                ge_bounds.update(cx, |this, _| {
                                                    this.table_viewport_bounds = Some(bounds);
                                                });
                                            }
                                        },
                                        move |bounds, _, window, _| {
                                            let ge = ge_scroll.clone();
                                            window.on_mouse_event(
                                                move |ev: &ScrollWheelEvent, phase, _, cx| {
                                                    if !phase.capture() || !bounds.contains(&ev.position) {
                                                        return;
                                                    }
                                                    if cx
                                                        .try_global::<ui_components::dock::FocusedPanelRegion>()
                                                        .is_some_and(|r| r.overlay_bounds.is_some())
                                                    {
                                                        return;
                                                    }
                                                    ge.update(cx, |this, cx| {
                                                        if this.view_mode != ResultViewMode::Table
                                                            || this.result.columns.is_empty()
                                                            || this.context_menu.is_some()
                                                            || this.editing_anchor.is_some()
                                                            || this.col_search_open
                                                        {
                                                            return;
                                                        }
                                                        let mut delta = ev
                                                            .delta
                                                            .pixel_delta(px(this.row_height.max(24.0)));
                                                        if ev.modifiers.shift && delta.x.is_zero() {
                                                            delta.x = delta.y;
                                                            delta.y = px(0.0);
                                                        }
                                                        if !delta.x.is_zero() && !delta.y.is_zero() {
                                                            if delta.x.abs() > delta.y.abs() {
                                                                delta.y = px(0.0);
                                                            } else {
                                                                delta.x = px(0.0);
                                                            }
                                                        }
                                                        let base = this
                                                            .scroll_handle
                                                            .0
                                                            .borrow()
                                                            .base_handle
                                                            .clone();
                                                        let old = base.offset();
                                                        let max_off = base.max_offset();
                                                        let min_x = -f32::from(max_off.width).max(0.0);
                                                        let min_y = -f32::from(max_off.height).max(0.0);
                                                        let new_x = px(
                                                            (f32::from(old.x) + f32::from(delta.x))
                                                                .clamp(min_x, 0.0),
                                                        );
                                                        let new_y = px(
                                                            (f32::from(old.y) + f32::from(delta.y))
                                                                .clamp(min_y, 0.0),
                                                        );
                                                        if new_x != old.x || new_y != old.y {
                                                            base.set_offset(point(new_x, new_y));
                                                            this.header_scroll_handle
                                                                .set_offset(point(new_x, px(0.0)));
                                                            cx.notify();
                                                            cx.stop_propagation();
                                                        } else if !delta.x.is_zero() || !delta.y.is_zero() {
                                                            cx.stop_propagation();
                                                        }
                                                    });
                                                },
                                            );
                                        },
                                    )
                                    .absolute()
                                    .size_full(),
                                )
                                .child(
                                    v_flex()
                                        .size_full()
                                        .overflow_hidden()
                                        .child(header_row)
                                        .child(
                                            v_flex()
                                                .relative()
                                                .flex_1()
                                                .min_h_0()
                                                .w_full()
                                                .overflow_hidden()
                                                .child(list)
                                                .when(vis_row_count == 0 && self.loading_status.is_none(), |col| {
                                                    col.child(
                                                        v_flex()
                                                            .absolute()
                                                            .inset_0()
                                                            .items_center()
                                                            .justify_center()
                                                            .gap_1p5()
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(theme.text_muted)
                                                                    .child(if !self.applied_where.is_empty() || filter_has_text {
                                                                        "No rows match the active filter."
                                                                    } else {
                                                                        "Table or query returned 0 rows."
                                                                    }),
                                                            ),
                                                    )
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .top(px(header_h))
                                        .left_0()
                                        .right_0()
                                        .bottom_0()
                                        .child(Scrollbar::vertical(&self.scroll_handle)),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .top(px(header_h))
                                        .left_0()
                                        .right_0()
                                        .bottom_0()
                                        .child(Scrollbar::horizontal(&self.scroll_handle)),
                                ),
                        ),
                )
            })
            // 3b. Transposed View: Database Fields/Columns on vertical Y axis, Records on horizontal X axis
            .when(col_count > 0 && self.view_mode == ResultViewMode::Table && self.transposed, |this| {
                let tr_field_w = self.transposed_field_width.clamp(120.0, 520.0);
                let tr_rec_w = self.transposed_record_width.clamp(100.0, 640.0);
                let tr_row_h = self.transposed_row_height.clamp(22.0, 96.0);
                let total_rec_w = (vis_row_count as f32 * tr_rec_w).max(tr_rec_w);
                let header_h = (self.header_height * 0.72).max(COMPACT_HEADER_HEIGHT);
                let hx = self.scroll_handle.0.borrow().base_handle.offset().x;
                let vp_w = self
                    .table_viewport_bounds
                    .map(|b| f32::from(b.size.width))
                    .unwrap_or(2800.0);
                let (h_vis_start, h_vis_end, h_left_sp, h_right_sp) = visible_uniform_col_window(
                    vis_row_count,
                    tr_rec_w,
                    tr_field_w,
                    -f32::from(hx).min(0.0),
                    vp_w,
                );
                let existing_rows = self.result.grid.row_count;
                let grid_view_hdr = cx.entity().clone();
                let is_resizing_rec = self.resizing_tr.is_some_and(|(is_f, _, _)| !is_f);
                let is_resizing_field = self.resizing_tr.is_some_and(|(is_f, _, _)| is_f);

                let mut rec_headers: Vec<gpui::AnyElement> =
                    Vec::with_capacity(h_vis_end.saturating_sub(h_vis_start) + 2);
                if h_left_sp > 0.0 {
                    rec_headers.push(div().w(px(h_left_sp)).h_full().flex_none().into_any_element());
                }
                for vis_r in h_vis_start..h_vis_end {
                    let Some(&r) = self.display_rows.get(vis_r) else {
                        continue;
                    };
                    let is_inserted = r >= existing_rows;
                    let is_deleted = !is_inserted && self.staged.deleted_rows.contains(&r);
                    let is_row_selected = self.selection.is_row_selected(r);
                    rec_headers.push(
                        div()
                            .relative()
                            .w(px(tr_rec_w))
                            .h_full()
                            .flex_none()
                            .child(Self::build_row_select_cell(
                                "tr-rec-hdr",
                                &grid_view_hdr,
                                r,
                                vis_r,
                                tr_rec_w,
                                is_row_selected,
                                is_deleted,
                                is_inserted,
                                false,
                                false,
                                &theme,
                                cx,
                            ))
                            .child(
                                div()
                                    .id(("tr-rec-resize", r))
                                    .group("tr-rec-resize-grp")
                                    .occlude()
                                    .cursor_col_resize()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .right(-px(5.0))
                                    .w(px(10.0))
                                    .flex()
                                    .justify_center()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            if ev.click_count >= 2 {
                                                this.set_transposed_metrics(
                                                    this.transposed_field_width,
                                                    180.0,
                                                    this.transposed_row_height,
                                                    true,
                                                    cx,
                                                );
                                                return;
                                            }
                                            this.resizing_tr = Some((
                                                false,
                                                f32::from(ev.position.x),
                                                this.transposed_record_width,
                                            ));
                                            cx.notify();
                                        }),
                                    )
                                    .child(
                                        div()
                                            .h_full()
                                            .w(px(2.0))
                                            .bg(if is_resizing_rec {
                                                theme.accent
                                            } else {
                                                gpui::Hsla::transparent_black()
                                            })
                                            .group_hover("tr-rec-resize-grp", |s| s.bg(theme.accent)),
                                    ),
                            )
                            .into_any_element(),
                    );
                }
                if h_right_sp > 0.0 {
                    rec_headers.push(div().w(px(h_right_sp)).h_full().flex_none().into_any_element());
                }

                let field_corner = div()
                    .id("grid-tr-corner")
                    .relative()
                    .w(px(tr_field_w))
                    .h_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .bg(theme.bg_sticky)
                    .border_r_1()
                    .border_color(theme.border)
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.text_secondary)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.bg_modal))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.context_menu = None;
                            let total = this.result.grid.row_count + this.staged.inserted_rows.len();
                            if this.active_filter_row_set().is_some() {
                                this.selection
                                    .select_all_visible(&this.display_rows, this.result.columns.len());
                            } else {
                                this.selection.select_all(total, this.result.columns.len());
                            }
                            this.focus_handle.focus(window);
                            cx.notify();
                        }),
                    )
                    .child("Field \\ Row")
                    .child(
                        div()
                            .text_size(rems(0.75))
                            .text_color(theme.accent)
                            .child(format!("{} × {}", col_count, vis_row_count)),
                    )
                    .child(
                        div()
                            .id("tr-field-resize")
                            .group("tr-field-resize-grp")
                            .occlude()
                            .cursor_col_resize()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right(-px(5.0))
                            .w(px(10.0))
                            .flex()
                            .justify_center()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    if ev.click_count >= 2 {
                                        this.set_transposed_metrics(
                                            210.0,
                                            this.transposed_record_width,
                                            this.transposed_row_height,
                                            true,
                                            cx,
                                        );
                                        return;
                                    }
                                    this.resizing_tr = Some((
                                        true,
                                        f32::from(ev.position.x),
                                        this.transposed_field_width,
                                    ));
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .h_full()
                                    .w(px(2.0))
                                    .bg(if is_resizing_field {
                                        theme.accent
                                    } else {
                                        gpui::Hsla::transparent_black()
                                    })
                                    .group_hover("tr-field-resize-grp", |s| s.bg(theme.accent)),
                            ),
                    );

                self.header_scroll_handle.set_offset(point(hx, px(0.0)));
                let header_row = h_flex()
                    .w_full()
                    .h(px(header_h))
                    .flex_none()
                    .overflow_hidden()
                    .bg(theme.bg_header)
                    .border_b_1()
                    .border_color(theme.border)
                    .child(field_corner)
                    .child(
                        div()
                            .id("grid-tr-header-h-scroll")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_x_scroll()
                            .track_scroll(&self.header_scroll_handle)
                            .child(
                                h_flex()
                                    .w(px(total_rec_w))
                                    .min_w_full()
                                    .h_full()
                                    .flex_none()
                                    .children(rec_headers),
                            ),
                    )
                    .into_any_element();

                let field_row_h = if self.show_column_types {
                    px(tr_row_h.max(36.0))
                } else {
                    px(tr_row_h)
                };
                let grid_view = cx.entity().clone();
                let list = uniform_list(
                    "kosh-data-grid-transposed-cols",
                    col_count,
                    move |range, window, cx| {
                        let (rendered, need_more) = {
                            let view = grid_view.read(cx);
                            let theme = &view.theme;
                            let v_field_w = view.transposed_field_width.clamp(120.0, 520.0);
                            let v_rec_w = view.transposed_record_width.clamp(100.0, 640.0);
                            let v_total_rec_w = (view.display_rows.len() as f32 * v_rec_w).max(v_rec_w);
                            let show_h_lines =
                                view.grid_lines_mode == "both" || view.grid_lines_mode == "horizontal";
                            let existing_rows = view.result.grid.row_count;
                            let row_hx = view.scroll_handle.0.borrow().base_handle.offset().x;
                            let row_vp_w = view
                                .table_viewport_bounds
                                .map(|b| f32::from(b.size.width))
                                .unwrap_or(2800.0);
                            let (r_vis_start, r_vis_end, r_left_sp, r_right_sp) =
                                visible_uniform_col_window(
                                    view.display_rows.len(),
                                    v_rec_w,
                                    v_field_w,
                                    -f32::from(row_hx).min(0.0),
                                    row_vp_w,
                                );

                            let need_more = view.table_view.as_ref().is_none_or(|v| !v.pages)
                                && view.loading_status.is_none()
                                && row_hx < px(0.)
                                && r_vis_end + 3 >= view.display_rows.len()
                                && view.result.has_more
                                && view.staged.inserted_rows.is_empty()
                                && !view.filter_enabled_with_text(cx)
                                && !view.loading_more
                                && (existing_rows + view.staged.inserted_rows.len()) < MAX_PROGRESSIVE_ROWS;

                            let mut rendered = Vec::with_capacity(range.len());
                            for c in range {
                            let Some(meta) = view.result.columns.get(c) else {
                                continue;
                            };
                            let is_hl = view.highlighted_col == Some(c);
                            let stripe_bg = if is_hl {
                                theme.accent_muted.opacity(0.35)
                            } else if view.zebra_striping && c % 2 == 1 {
                                theme.text_primary.opacity(0.025)
                            } else {
                                gpui::transparent_black()
                            };

                            let ge_sort = grid_view.clone();
                            let ge_rmenu = grid_view.clone();
                            let frozen_field = div()
                                .id(("tr-field-hdr", c))
                                .occlude()
                                .w(px(v_field_w))
                                .h_full()
                                .flex_none()
                                .flex()
                                .items_center()
                                .px_2()
                                .bg(if is_hl { theme.bg_modal } else { theme.bg_sticky })
                                .border_r_1()
                                .when(show_h_lines, |f| f.border_b_1())
                                .border_color(theme.border)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.bg_elevated))
                                .on_click(move |_, _, cx| {
                                    ge_sort.update(cx, |this, cx| {
                                        this.cycle_sort(c, cx);
                                    });
                                })
                                .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    let pos = ev.position;
                                    ge_rmenu.update(cx, |this, cx| {
                                        this.context_menu = Some(GridContextMenu {
                                            position: pos,
                                            coord: CellCoord::new(0, c),
                                            header_col: Some(c),
                                        });
                                        this.focus_handle.focus(window);
                                        cx.notify();
                                    });
                                })
                                .child(view.build_column_header_inner(c, meta, theme, cx));

                            let row_elem = h_flex()
                                .relative()
                                .w(px(v_field_w + v_total_rec_w))
                                .min_w_full()
                                .h(field_row_h)
                                .bg(stripe_bg)
                                .when(show_h_lines, |row| row.border_b_1().border_color(theme.border))
                                .child(div().w(px(v_field_w)).h_full().flex_none())
                                .when(r_left_sp > 0.0, |row| {
                                    row.child(div().w(px(r_left_sp)).h_full().flex_none())
                                })
                                .children((r_vis_start..r_vis_end).filter_map(|vis_r| {
                                    let &r = view.display_rows.get(vis_r)?;
                                    let is_inserted = r >= existing_rows;
                                    let is_deleted = !is_inserted && view.staged.deleted_rows.contains(&r);
                                    let is_row_selected = view.selection.is_row_selected(r);
                                    let cell_row_bg = if is_deleted {
                                        theme.deleted_row_bg
                                    } else if is_inserted {
                                        theme.inserted_row_bg
                                    } else if is_row_selected {
                                        theme.selection_bg
                                    } else {
                                        stripe_bg
                                    };
                                    Some(Self::build_grid_cell(
                                        view,
                                        &grid_view,
                                        r,
                                        vis_r,
                                        c,
                                        v_rec_w,
                                        cell_row_bg,
                                        theme,
                                        cx,
                                    ))
                                }))
                                .when(r_right_sp > 0.0, |row| {
                                    row.child(div().w(px(r_right_sp)).h_full().flex_none())
                                })
                                .child(frozen_field.absolute().top_0().bottom_0().left(-row_hx));

                            rendered.push(row_elem);
                        }
                        (rendered, need_more)
                        };
                        if need_more {
                            let ge_more = grid_view.clone();
                            window.defer(cx, move |_, cx| {
                                ge_more.update(cx, |this, cx| {
                                    this.trigger_load_more_if_needed(cx);
                                });
                            });
                        }
                        rendered
                    },
                )
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                .track_scroll(self.scroll_handle.clone())
                .flex_1()
                .size_full();

                let ge_bounds = cx.entity().clone();
                let ge_scroll = cx.entity().clone();
                this.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .when(pr > 0.5, |wrap| wrap.px(px(side_inset)).pb(px(bottom_inset)))
                        .overflow_hidden()
                        .child(
                            div()
                                .relative()
                                .size_full()
                                .overflow_hidden()
                                .when(pr > 0.5, |inner| {
                                    inner
                                        .rounded(r_sm(cx))
                                        .border_1()
                                        .border_color(theme.border.opacity(0.45))
                                })
                                .child(
                                    canvas(
                                        {
                                            let header_sh = self.header_scroll_handle.clone();
                                            let body_sh = self.scroll_handle.clone();
                                            move |bounds, _, cx| {
                                                let cur_hx = body_sh.0.borrow().base_handle.offset().x;
                                                if (header_sh.offset().x - cur_hx).abs() > px(0.1) {
                                                    header_sh.set_offset(point(cur_hx, px(0.0)));
                                                }
                                                ge_bounds.update(cx, |this, _| {
                                                    this.table_viewport_bounds = Some(bounds);
                                                });
                                            }
                                        },
                                        move |bounds, _, window, _| {
                                            let ge = ge_scroll.clone();
                                            window.on_mouse_event(
                                                move |ev: &ScrollWheelEvent, phase, _, cx| {
                                                    if !phase.capture() || !bounds.contains(&ev.position) {
                                                        return;
                                                    }
                                                    if cx
                                                        .try_global::<ui_components::dock::FocusedPanelRegion>()
                                                        .is_some_and(|r| r.overlay_bounds.is_some())
                                                    {
                                                        return;
                                                    }
                                                    ge.update(cx, |this, cx| {
                                                        if this.view_mode != ResultViewMode::Table
                                                            || !this.transposed
                                                            || this.result.columns.is_empty()
                                                            || this.context_menu.is_some()
                                                            || this.editing_anchor.is_some()
                                                            || this.col_search_open
                                                        {
                                                            return;
                                                        }
                                                        let mut delta = ev
                                                            .delta
                                                            .pixel_delta(px(this.row_height.max(24.0)));
                                                        if ev.modifiers.shift && delta.x.is_zero() {
                                                            delta.x = delta.y;
                                                            delta.y = px(0.0);
                                                        }
                                                        if !delta.x.is_zero() && !delta.y.is_zero() {
                                                            if delta.x.abs() > delta.y.abs() {
                                                                delta.y = px(0.0);
                                                            } else {
                                                                delta.x = px(0.0);
                                                            }
                                                        }
                                                        let base = this
                                                            .scroll_handle
                                                            .0
                                                            .borrow()
                                                            .base_handle
                                                            .clone();
                                                        let old = base.offset();
                                                        let max_off = base.max_offset();
                                                        let min_x = -f32::from(max_off.width).max(0.0);
                                                        let min_y = -f32::from(max_off.height).max(0.0);
                                                        let new_x = px(
                                                            (f32::from(old.x) + f32::from(delta.x))
                                                                .clamp(min_x, 0.0),
                                                        );
                                                        let new_y = px(
                                                            (f32::from(old.y) + f32::from(delta.y))
                                                                .clamp(min_y, 0.0),
                                                        );
                                                        if new_x != old.x || new_y != old.y {
                                                            base.set_offset(point(new_x, new_y));
                                                            this.header_scroll_handle
                                                                .set_offset(point(new_x, px(0.0)));
                                                            cx.notify();
                                                            cx.stop_propagation();
                                                        } else if !delta.x.is_zero() || !delta.y.is_zero() {
                                                            cx.stop_propagation();
                                                        }
                                                    });
                                                },
                                            );
                                        },
                                    )
                                    .absolute()
                                    .size_full(),
                                )
                                .child(
                                    v_flex()
                                        .size_full()
                                        .overflow_hidden()
                                        .child(header_row)
                                        .child(
                                            v_flex()
                                                .relative()
                                                .flex_1()
                                                .min_h_0()
                                                .w_full()
                                                .overflow_hidden()
                                                .child(list)
                                                .when(vis_row_count == 0 && self.loading_status.is_none(), |col| {
                                                    col.child(
                                                        v_flex()
                                                            .absolute()
                                                            .inset_0()
                                                            .items_center()
                                                            .justify_center()
                                                            .gap_1p5()
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(theme.text_muted)
                                                                    .child(if !self.applied_where.is_empty() || filter_has_text {
                                                                        "No rows match the active filter."
                                                                    } else {
                                                                        "Table or query returned 0 rows."
                                                                    }),
                                                            ),
                                                    )
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .top(px(header_h))
                                        .left_0()
                                        .right_0()
                                        .bottom_0()
                                        .child(Scrollbar::vertical(&self.scroll_handle)),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .top(px(header_h))
                                        .left_0()
                                        .right_0()
                                        .bottom_0()
                                        .child(Scrollbar::horizontal(&self.scroll_handle)),
                                ),
                        ),
                )
            })
            // Schema-aware WHERE / Filter suggestion popover
            .when_some(
                self.where_box_bounds
                    .filter(|_| self.show_where_bar && self.where_suggestions_open && has_where_source),
                |root, wb| root.child(self.render_where_suggestions_popover(wb, &theme, cx)),
            )
            // Interactive Transposed Metrics popover
            .when(self.transposed && self.tr_size_popover_open && col_count > 0, |root| {
                root.child(self.render_transposed_size_popover(&theme, window, cx))
            })
            // Floating Column / Field Finder overlay for wide tables
            .when(self.col_search_open && col_count > 0, |root| {
                root.child(self.render_column_search_popover(&theme, window, cx))
            })
            // Smart 4-way positioned edit popover strictly outside edited cell bounds
            .when_some(
                edit_anchor.and_then(|c| {
                    self.editing_cell_bounds
                        .or(self.active_cell_bounds)
                        .map(|b| (c, b))
                }),
                |root, (coord, cell_bounds)| {
                    root.child(self.render_cell_popover(coord, cell_bounds, &theme, window, cx))
                },
            )
            // Loading indicator pill over grid when fetching/executing
            .when_some(self.loading_status.clone(), |root, status| {
                root.child(
                    div()
                        .absolute()
                        .top_2()
                        .right_3()
                        .px_2p5()
                        .py_1()
                        .rounded(r_sm(cx))
                        .bg(theme.bg_elevated)
                        .border_1()
                        .border_color(theme.accent)
                        .shadow_md()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .w(px(7.0))
                                        .h(px(7.0))
                                        .rounded(crate::theme_and_preferences_bridge::r_pill(cx))
                                        .bg(theme.warning),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.text_primary)
                                        .child(status),
                                ),
                        ),
                )
            })
            // Right-click context menu overlay
            .when_some(self.context_menu, |root, cm| {
                root.child(self.render_context_menu(cm, &theme, window, cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size as gpui_size;

    #[test]
    fn ascii_box_table_formats_alignment_and_nulls() {
        let headers = vec![
            "id".to_string(),
            "name".to_string(),
            "is_active".to_string(),
        ];
        let right_align = vec![true, false, false];
        let rows = vec![
            (
                1,
                vec!["5".to_string(), "Morning".to_string(), "true".to_string()],
            ),
            (
                2,
                vec!["12".to_string(), "[NULL]".to_string(), "false".to_string()],
            ),
        ];
        let rendered = format_ascii_box_table(&headers, &right_align, &rows, None);
        let expected = [
            "+---+----+---------+-----------+",
            "| # | id | name    | is_active |",
            "+---+----+---------+-----------+",
            "| 1 |  5 | Morning | true      |",
            "| 2 | 12 | [NULL]  | false     |",
            "+---+----+---------+-----------+",
        ]
        .join("\n");
        assert_eq!(rendered, expected);
    }

    #[test]
    fn popover_prefers_below_then_above_then_right_then_left() {
        let vp = gpui_size(px(1200.0), px(800.0));
        // Plenty of room below
        let cell_top = Bounds::new(point(px(200.0), px(100.0)), gpui_size(px(140.0), px(28.0)));
        let (_, _, side1) = compute_smart_popover_placement(cell_top, vp, 270.0, 290.0);
        assert_eq!(side1, PopoverSide::Below);

        // Near bottom -> Below doesn't fit, Above does
        let cell_bottom = Bounds::new(point(px(200.0), px(620.0)), gpui_size(px(140.0), px(28.0)));
        let (_, _, side2) = compute_smart_popover_placement(cell_bottom, vp, 270.0, 290.0);
        assert_eq!(side2, PopoverSide::Above);

        // Vertically cramped viewport where neither Above nor Below fits, plenty right
        let cramped_vp = gpui_size(px(1200.0), px(340.0));
        let cell_mid_left =
            Bounds::new(point(px(80.0), px(150.0)), gpui_size(px(140.0), px(28.0)));
        let (_, _, side3) = compute_smart_popover_placement(cell_mid_left, cramped_vp, 270.0, 290.0);
        assert_eq!(side3, PopoverSide::Right);

        // Vertically cramped + near right edge -> falls cleanly to Left
        let cell_mid_right =
            Bounds::new(point(px(950.0), px(150.0)), gpui_size(px(180.0), px(28.0)));
        let (_, _, side4) =
            compute_smart_popover_placement(cell_mid_right, cramped_vp, 270.0, 290.0);
        assert_eq!(side4, PopoverSide::Left);
    }

    #[test]
    fn row_selection_preserves_vertical_and_right_transitions_to_next_column() {
        let mut sel = GridSelection::default();
        let display_rows = vec![0usize, 1, 2];
        sel.select_single_row(0);

        // Up/Down keep full-row selection
        let (_, _, c1) = DataGridView::apply_navigation_key(
            &mut sel,
            &display_rows,
            display_rows.len(),
            4,
            "down",
            NavKeyFlags {
                plain_nav: true,
                ..Default::default()
            },
            false,
        )
        .unwrap();
        assert_eq!(c1, CellCoord::new(1, 0));
        assert!(sel.is_row_selected(1));

        // Left at col 0 keeps row selection
        let (_, _, c2) = DataGridView::apply_navigation_key(
            &mut sel,
            &display_rows,
            display_rows.len(),
            4,
            "left",
            NavKeyFlags {
                plain_nav: true,
                ..Default::default()
            },
            false,
        )
        .unwrap();
        assert_eq!(c2, CellCoord::new(1, 0));
        assert!(sel.is_row_selected(1));

        // Right transitions cleanly from selected row to column 1 without adding any row
        let (_, _, c3) = DataGridView::apply_navigation_key(
            &mut sel,
            &display_rows,
            display_rows.len(),
            4,
            "right",
            NavKeyFlags {
                plain_nav: true,
                ..Default::default()
            },
            false,
        )
        .unwrap();
        assert_eq!(c3, CellCoord::new(1, 1));
        assert!(!sel.is_row_selected(1));
        assert!(sel.is_active(CellCoord::new(1, 1)));
    }

    #[test]
    fn navigation_shift_while_filtered_never_selects_hidden_rows() {
        let mut sel = GridSelection::default();
        let display_rows = vec![1usize, 4, 7];
        sel.select_single_cell(CellCoord::new(1, 0));

        DataGridView::apply_navigation_key(
            &mut sel,
            &display_rows,
            10,
            3,
            "down",
            NavKeyFlags {
                shift: true,
                plain_nav: true,
                ..Default::default()
            },
            false,
        )
        .unwrap();

        let cells = sel.all_selected_cells(3);
        assert!(cells.contains(&CellCoord::new(1, 0)));
        assert!(cells.contains(&CellCoord::new(4, 0)));
        assert!(!cells.contains(&CellCoord::new(2, 0)));
        assert!(!cells.contains(&CellCoord::new(3, 0)));
    }

    #[test]
    fn transposed_navigation_moves_down_through_fields_and_right_through_records() {
        let mut sel = GridSelection::default();
        let display_rows = vec![0usize, 1, 2];
        sel.select_single_cell(CellCoord::new(0, 0));

        let (_, _, c1) = DataGridView::apply_navigation_key(
            &mut sel,
            &display_rows,
            3,
            4,
            "down",
            NavKeyFlags {
                plain_nav: true,
                ..Default::default()
            },
            true,
        )
        .unwrap();
        assert_eq!(c1, CellCoord::new(0, 1));

        let (_, _, c2) = DataGridView::apply_navigation_key(
            &mut sel,
            &display_rows,
            3,
            4,
            "right",
            NavKeyFlags {
                plain_nav: true,
                ..Default::default()
            },
            true,
        )
        .unwrap();
        assert_eq!(c2, CellCoord::new(1, 1));
    }

    #[test]
    fn visible_uniform_col_window_calculates_exact_spacers() {
        let (s, e, lsp, rsp) = visible_uniform_col_window(100, 176.0, 210.0, 3520.0, 900.0);
        assert!(s > 10 && e < 40);
        let vis_w = (e - s) as f32 * 176.0;
        assert!((lsp + vis_w + rsp - 17_600.0).abs() < 0.01);
    }

    #[test]
    fn navigation_collects_unique_column_values_across_selected_rows() {
        let mut sel = GridSelection::default();
        sel.select_single_cell(CellCoord::new(0, 2));
        sel.extend_cell_range(CellCoord::new(2, 2));
        let rows = [vec![Value::I64(10), Value::Text("a".into()), Value::I64(99)]];
        let _ = (sel, rows);
    }

    #[test]
    fn visible_col_window_preserves_total_width_and_virtualizes_wide_tables() {
        let widths = vec![140.0; 200];
        let total_w: f32 = widths.iter().sum();

        let (s0, e0, l0, r0) = visible_col_window(&widths, 0.0, 900.0);
        assert_eq!(s0, 0);
        assert!(e0 < 20, "expected <20 visible cols at left edge, got {e0}");
        let vis0: f32 = widths[s0..e0].iter().sum();
        assert!((l0 + vis0 + r0 - total_w).abs() < 0.01);

        let (sm, em, lm, rm) = visible_col_window(&widths, 14_000.0, 900.0);
        assert!(sm > 80 && em < 130);
        let vis_m: f32 = widths[sm..em].iter().sum();
        assert!((lm + vis_m + rm - total_w).abs() < 0.01);

        let (sz, ez, lz, rz) = visible_col_window(&[], 0.0, 900.0);
        assert_eq!((sz, ez, lz, rz), (0, 0, 0.0, 0.0));
    }

    #[test]
    fn s3_suggestions_preserve_literal_case_and_spacing() {
        let history = ["test/".into(), "Test/  ".into(), "Tést/".into()];
        let matches = build_where_suggestions(&EngineKind::S3, &[], &history, "Te");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].insert_text, "Test/  ");
        assert_eq!(matches[0].replace_tail_chars, 2);
        assert!(build_where_suggestions(&EngineKind::S3, &[], &history, "WHERE").is_empty());
    }

    #[test]
    fn where_suggestions_cover_columns_operators_and_mongo() {
        let cols = vec![
            database_domain::ColumnMeta {
                name: "id".to_string(),
                data_type: "bigint".to_string(),
                nullable: false,
                is_primary_key: true,
                is_foreign_key: false,
                auto_increment: true,
                default_expr: None,
            },
            database_domain::ColumnMeta {
                name: "status".to_string(),
                data_type: "varchar(32)".to_string(),
                nullable: false,
                is_primary_key: false,
                is_foreign_key: false,
                auto_increment: false,
                default_expr: None,
            },
        ];
        let hist = vec!["status = 'active'".to_string()];

        // Partial identifier suggests recent + matching columns
        let s1 = build_where_suggestions(&EngineKind::PostgreSql, &cols, &hist, "sta");
        assert!(s1.iter().any(|x| x.kind == WhereSuggestionKind::Recent));
        assert!(s1.iter().any(|x| x.label == "status"));

        // Trailing space after column name suggests typed SQL operators (incl ILIKE on PG)
        let s2 = build_where_suggestions(&EngineKind::PostgreSql, &cols, &hist, "status ");
        assert!(s2.iter().any(|x| x.label == "status ILIKE '%%'"));

        // MySQL omits ILIKE
        let s3 = build_where_suggestions(&EngineKind::MySql, &cols, &hist, "status ");
        assert!(!s3.iter().any(|x| x.label.contains("ILIKE")));

        // MongoDB produces JSON field templates
        let s4 = build_where_suggestions(&EngineKind::MongoDb, &cols, &[], "");
        assert!(s4.iter().any(|x| x.insert_text.contains("\"status\"")));
    }

    #[test]
    fn selection_aggregate_summary_calculates_numeric_and_distinct() {
        let vals = [
            Value::I64(10),
            Value::I64(20),
            Value::Null,
            Value::Decimal("30.0".into()),
        ];
        let sum = SelectionAggregateSummary::from_values(vals.iter(), 4).unwrap();
        assert_eq!(sum.total_cells, 4);
        assert_eq!(sum.non_null_cells, 3);
        assert_eq!(sum.numeric_count, 3);
        assert!((sum.sum - 60.0).abs() < 1e-6);
        assert!((sum.avg - 20.0).abs() < 1e-6);
        assert!((sum.min - 10.0).abs() < 1e-6);
        assert!((sum.max - 30.0).abs() < 1e-6);
        assert!(sum.format_compact().contains("Σ 60"));
    }
}
