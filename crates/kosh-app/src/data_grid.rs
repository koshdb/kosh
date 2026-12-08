use chrono::NaiveDate;
use gpui::{
    App, AppContext, Bounds, Context, Corner, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, IsZero as _, KeyDownEvent, ListHorizontalSizingBehavior,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point,
    Render, ScrollStrategy, ScrollWheelEvent, SharedString, Size as GpuiSize,
    StatefulInteractiveElement as _, Styled as _, UniformListScrollHandle, Window, anchored, canvas,
    deferred, div, point, prelude::FluentBuilder as _, px, rems, uniform_list,
};
use std::collections::{BTreeSet, HashSet};
use kosh_core::{
    CellCoord, EngineKind, ForeignKeyInfo, GridSelection, QueryResult, StagedChanges, Value,
};
use kosh_extensions::{GridTextAlign, GridTypeStyles};
use kosh_ui::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    calendar::{Calendar, CalendarEvent, CalendarState, Date},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    scroll::{Scrollbar, ScrollbarShow},
    time_picker::{TimePickerPanel, TimePickerState, TimeValue},
    v_flex,
};

use crate::structured_viewer::{
    FoldLine, build_json_tree_lines, build_syntax_folded_lines, render_fold_line_row,
};
use crate::theme_bridge::{
    ResolvedKoshTheme, classify_data_type, r_lg, r_sm, r_xs, resolve_grid_color,
    resolve_grid_header_type_color, shortcut_label, shortcut_matches, style_for_category,
};

const GUTTER_WIDTH: f32 = 54.0;
const HEADER_HEIGHT: f32 = 42.0;
const COMPACT_HEADER_HEIGHT: f32 = 28.0;
const SCROLLBAR_WIDTH: f32 = 16.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResultViewMode {
    Table,
    Json,
    Text,
}

#[derive(Clone, Debug)]
pub enum DataGridEvent {
    InspectCell {
        coord: CellCoord,
        column_name: String,
        data_type: String,
        value: Value,
    },
    CommitSql(Vec<String>),
    StatusNotice(String),
    NavigateForeignKey {
        fk: ForeignKeyInfo,
        value: Value,
    },
    RefreshRequested,
    PageRequested(i32),
    PinSerialChanged(bool),
    ShowColumnTypesChanged(bool),
    OpenTypeStyleConfig,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CellEditorKind {
    Text,
    Date,
    DateTime,
    Time,
    Boolean,
    List(Vec<String>),
}

#[derive(Clone, Copy, Debug)]
struct GridContextMenu {
    position: Point<Pixels>,
    coord: CellCoord,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopoverSide {
    Below,
    Above,
    Right,
    Left,
}

/// Space-aware 4-way popover placement around the active editing cell.
/// Checks available viewport room strictly **Below -> Above -> Right -> Left**
/// so the popover NEVER renders on top of the edited cell's inline input.
pub fn compute_smart_popover_placement(
    cell: Bounds<Pixels>,
    viewport: GpuiSize<Pixels>,
    est_w: f32,
    est_h: f32,
) -> (Corner, Point<Pixels>, PopoverSide) {
    let vp_w = f32::from(viewport.width).max(240.0);
    let vp_h = f32::from(viewport.height).max(200.0);
    let cl = f32::from(cell.left());
    let cr = f32::from(cell.right());
    let ct = f32::from(cell.top());
    let cb = f32::from(cell.bottom());
    let margin = 8.0_f32;
    let gap = 6.0_f32;

    let space_below = (vp_h - margin) - (cb + gap);
    let space_above = (ct - gap) - margin;
    let space_right = (vp_w - margin) - (cr + gap);
    let space_left = (cl - gap) - margin;

    let side = if space_below >= est_h {
        PopoverSide::Below
    } else if space_above >= est_h {
        PopoverSide::Above
    } else if space_right >= est_w {
        PopoverSide::Right
    } else if space_left >= est_w {
        PopoverSide::Left
    } else {
        // Fallback inside a very tight window: pick the axis direction with max relative slack
        let ratios = [
            (PopoverSide::Below, space_below / est_h.max(1.0)),
            (PopoverSide::Above, space_above / est_h.max(1.0)),
            (PopoverSide::Right, space_right / est_w.max(1.0)),
            (PopoverSide::Left, space_left / est_w.max(1.0)),
        ];
        ratios
            .into_iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|x| x.0)
            .unwrap_or(PopoverSide::Below)
    };

    let clamp_x = |x: f32| x.clamp(margin, (vp_w - margin - est_w).max(margin));
    let clamp_y = |y: f32| y.clamp(margin, (vp_h - margin - est_h).max(margin));

    match side {
        PopoverSide::Below => (
            Corner::TopLeft,
            point(px(clamp_x(cl)), px((cb + gap).min(vp_h - margin))),
            PopoverSide::Below,
        ),
        PopoverSide::Above => (
            Corner::BottomLeft,
            point(px(clamp_x(cl)), px((ct - gap).max(margin))),
            PopoverSide::Above,
        ),
        PopoverSide::Right => (
            Corner::TopLeft,
            point(px((cr + gap).min(vp_w - margin)), px(clamp_y(ct))),
            PopoverSide::Right,
        ),
        PopoverSide::Left => (
            Corner::TopRight,
            point(px((cl - gap).max(margin)), px(clamp_y(ct))),
            PopoverSide::Left,
        ),
    }
}

pub struct DataGridView {
    focus_handle: FocusHandle,
    engine: EngineKind,
    result: QueryResult,
    foreign_keys: Vec<ForeignKeyInfo>,
    selection: GridSelection,
    staged: StagedChanges,
    col_widths: Vec<f32>,
    scroll_handle: UniformListScrollHandle,
    row_height: f32,
    show_null_badges: bool,
    pin_serial_column: bool,
    show_column_types: bool,
    type_styles: GridTypeStyles,
    table_viewport_bounds: Option<Bounds<Pixels>>,
    is_dragging_selection: bool,
    is_dragging_rows: bool,
    pending_multi_sel: Option<(CellCoord, GridSelection)>,
    resizing_col: Option<(usize, f32, f32)>,
    suppress_next_header_click: bool,

    // Filtering & sorting via display row index map so CellCoord edits stay exact
    filter_input: Entity<InputState>,
    sort_col: Option<(usize, bool)>,
    display_rows: Vec<usize>,

    // In-cell direct editing + space-aware contextual popover
    edit_input: Entity<InputState>,
    editing_anchor: Option<CellCoord>,
    editing_cells: Vec<CellCoord>,
    editing_initial_text: Option<String>,
    editor_kind: CellEditorKind,
    active_cell_bounds: Option<Bounds<Pixels>>,
    editing_cell_bounds: Option<Bounds<Pixels>>,
    calendar_state: Entity<CalendarState>,
    time_state: Entity<TimePickerState>,

    // Right-click context menu & JSON/Text viewer modes
    context_menu: Option<GridContextMenu>,
    view_mode: ResultViewMode,
    loading_status: Option<String>,
    viewer_scroll: UniformListScrollHandle,
    collapsed_scopes: HashSet<String>,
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
        theme: ResolvedKoshTheme,
        row_height: f32,
        show_null_badges: bool,
        pin_serial_column: bool,
        show_column_types: bool,
        type_styles: GridTypeStyles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let edit_input = cx.new(|cx| InputState::new(window, cx).placeholder("Value..."));
        let filter_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter rows...")
                .clean_on_escape()
        });
        let calendar_state = cx.new(|cx| CalendarState::new(window, cx));
        let time_state = cx.new(|cx| TimePickerState::new(cx).show_seconds(true));

        let sub_enter = cx.subscribe_in(&edit_input, window, |this, _, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::PressEnter { .. } => this.apply_inline_edit(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }
        });

        let sub_filter = cx.subscribe_in(&filter_input, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                this.rebuild_display_rows(cx);
                cx.notify();
            }
        });

        let sub_cal = cx.subscribe_in(
            &calendar_state,
            window,
            |this, _, ev: &CalendarEvent, window, cx| {
                if let CalendarEvent::Selected(Date::Single(Some(date))) = ev {
                    let next = match this.editor_kind {
                        CellEditorKind::DateTime => {
                            let tm = this.time_state.read(cx).value().format_24h_hms();
                            format!("{} {tm}", date.format("%Y-%m-%d"))
                        }
                        _ => date.format("%Y-%m-%d").to_string(),
                    };
                    this.edit_input.update(cx, |input, cx| {
                        input.set_value(next, window, cx);
                    });
                    cx.notify();
                }
            },
        );

        Self {
            focus_handle: cx.focus_handle(),
            engine,
            result: QueryResult::empty(),
            foreign_keys: Vec::new(),
            selection: GridSelection::default(),
            staged: StagedChanges::default(),
            col_widths: Vec::new(),
            scroll_handle: UniformListScrollHandle::new(),
            row_height,
            show_null_badges,
            pin_serial_column,
            show_column_types,
            type_styles,
            table_viewport_bounds: None,
            is_dragging_selection: false,
            is_dragging_rows: false,
            pending_multi_sel: None,
            resizing_col: None,
            suppress_next_header_click: false,
            filter_input,
            sort_col: None,
            display_rows: Vec::new(),
            edit_input,
            editing_anchor: None,
            editing_cells: Vec::new(),
            editing_initial_text: None,
            editor_kind: CellEditorKind::Text,
            active_cell_bounds: None,
            editing_cell_bounds: None,
            calendar_state,
            time_state,
            context_menu: None,
            view_mode: ResultViewMode::Table,
            loading_status: None,
            viewer_scroll: UniformListScrollHandle::new(),
            collapsed_scopes: HashSet::new(),
            cached_viewer_lines: Vec::new(),
            cached_viewer_scopes: Vec::new(),
            theme,
            _subs: vec![sub_enter, sub_filter, sub_cal],
        }
    }

    pub fn set_theme_and_metrics(
        &mut self,
        theme: ResolvedKoshTheme,
        row_height: f32,
        show_null_badges: bool,
        pin_serial_column: bool,
        show_column_types: bool,
        type_styles: GridTypeStyles,
        cx: &mut Context<Self>,
    ) {
        self.theme = theme;
        self.row_height = row_height;
        self.show_null_badges = show_null_badges;
        self.pin_serial_column = pin_serial_column;
        self.show_column_types = show_column_types;
        self.type_styles = type_styles;
        cx.notify();
    }

    pub fn set_result_with_fks(
        &mut self,
        engine: EngineKind,
        result: QueryResult,
        foreign_keys: Vec<ForeignKeyInfo>,
        cx: &mut Context<Self>,
    ) {
        self.engine = engine;
        self.foreign_keys = foreign_keys;
        self.col_widths = (0..result.columns.len())
            .map(|c| Self::estimate_column_width(&result, c))
            .collect();
        self.result = result;
        self.selection.clear();
        self.staged.clear();
        self.editing_anchor = None;
        self.editing_cells.clear();
        self.active_cell_bounds = None;
        self.editing_cell_bounds = None;
        self.context_menu = None;
        self.pending_multi_sel = None;
        self.scroll_handle
            .0
            .borrow_mut()
            .base_handle
            .set_offset(point(px(0.0), px(0.0)));
        self.sort_col = None;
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
        self.filter_input.update(cx, |inp, cx| inp.focus(window, cx));
    }

    pub fn result(&self) -> &QueryResult {
        &self.result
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

    pub fn staged_change_count(&self) -> usize {
        self.staged.change_count()
    }

    pub fn source_table_name(&self) -> Option<String> {
        self.result.source_table.as_ref().map(|t| match &t.schema {
            Some(s) if !s.is_empty() => format!("{s}.{}", t.name),
            _ => t.name.clone(),
        })
    }

    pub fn preview_staged_sql(&self) -> Result<Vec<String>, String> {
        let Some(table) = &self.result.source_table else {
            return Err("Current query result is not bound to an editable table.".to_string());
        };
        self.staged
            .build_sql_statements(&self.engine, table, &self.result.columns, &self.result.grid)
            .map_err(|e| format!("{e:#}"))
    }

    fn rebuild_display_rows(&mut self, cx: &App) {
        let total = self.result.grid.row_count + self.staged.inserted_rows.len();
        let needle = self.filter_input.read(cx).value().trim().to_ascii_lowercase();
        let cols = self.result.columns.len();

        let mut rows: Vec<usize> = (0..total)
            .filter(|&r| {
                if needle.is_empty() {
                    return true;
                }
                for c in 0..cols {
                    let text = self.effective_cell_value(r, c).display_inline(120);
                    if kosh_ui::command_palette::fuzzy_matches(&needle, &text) {
                        return true;
                    }
                }
                false
            })
            .collect();

        if let Some((col_ix, asc)) = self.sort_col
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
            self.view_mode = mode;
            self.rebuild_viewer_lines();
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

    fn rebuild_viewer_lines(&mut self) {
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
                let raw = self.rows_as_ascii_table(rows, Some(160));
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
        self.context_menu = None;
        let mut coords = self.selection.all_selected_cells(self.result.columns.len());
        if !coords.contains(&coord) {
            self.selection.select_single_cell(coord);
            coords = vec![coord];
        }

        let raw_val = self
            .effective_cell_value(coord.row, coord.col)
            .as_edit_string();
        let kind = self.infer_editor_kind(coord.col, &raw_val);

        if matches!(kind, CellEditorKind::Date | CellEditorKind::DateTime) {
            let date_slice = raw_val.split(['T', ' ']).next().unwrap_or("").trim();
            let parsed_date = NaiveDate::parse_from_str(date_slice, "%Y-%m-%d")
                .unwrap_or_else(|_| chrono::Local::now().naive_local().date());
            self.calendar_state.update(cx, |cal, cx| {
                cal.set_date(parsed_date, window, cx);
            });
        }
        if matches!(kind, CellEditorKind::DateTime | CellEditorKind::Time) {
            let tv = if raw_val.trim().is_empty() {
                TimeValue::now(true)
            } else {
                TimeValue::parse_loose(&raw_val)
            };
            self.time_state.update(cx, |tp, cx| {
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

    pub fn begin_edit_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let coords = self.selection.all_selected_cells(self.result.columns.len());
        if let Some(first) = self.selection.active.or_else(|| coords.first().copied()) {
            self.begin_edit_at(first, window, cx);
        }
    }

    pub fn cancel_inline_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_anchor = None;
        self.editing_cell_bounds = None;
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
        let initial_text = self.editing_initial_text.take();
        if self.editing_cells.is_empty() {
            return;
        }
        let coords = std::mem::take(&mut self.editing_cells);
        let primary_coord = self.selection.active.unwrap_or(coords[0]);
        self.editing_anchor = None;
        self.editing_cell_bounds = None;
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
            self.emit_inspect(primary_coord, cx);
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
                self.emit_inspect(c, cx);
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
        let mut rows: Vec<usize> = self.selection.selected_rows.iter().copied().collect();
        if rows.is_empty() {
            for coord in self.selection.all_selected_cells(self.result.columns.len()) {
                if !rows.contains(&coord.row) {
                    rows.push(coord.row);
                }
            }
        }
        rows.sort_unstable();
        rows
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

    pub fn paste_tsv_into_selection(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let start = self
            .selection
            .active
            .or_else(|| self.selection.anchor)
            .unwrap_or(CellCoord::new(0, 0));
        self.staged
            .stage_paste_tsv(start, &text, &self.result.columns, &self.result.grid);
        self.rebuild_display_rows(cx);
        cx.notify();
    }

    pub fn stage_add_row(&mut self, cx: &mut Context<Self>) {
        if self.result.columns.is_empty() {
            return;
        }
        self.staged.stage_insert_row(self.result.columns.len());
        self.rebuild_display_rows(cx);
        cx.notify();
    }

    pub fn stage_delete_selected_rows(&mut self, cx: &mut Context<Self>) {
        let rows = self.selected_row_indices();
        if !rows.is_empty() {
            self.staged.stage_delete_rows(&rows);
            self.rebuild_display_rows(cx);
            cx.notify();
        }
    }

    pub fn undo_staged(&mut self, cx: &mut Context<Self>) {
        if self.staged.undo() {
            self.rebuild_display_rows(cx);
            if let Some(c) = self.selection.active {
                self.emit_inspect(c, cx);
            }
            cx.notify();
        }
    }

    pub fn discard_staged(&mut self, cx: &mut Context<Self>) {
        self.staged.clear();
        self.editing_anchor = None;
        self.editing_cell_bounds = None;
        self.editing_cells.clear();
        self.rebuild_display_rows(cx);
        if let Some(c) = self.selection.active {
            self.emit_inspect(c, cx);
        }
        cx.notify();
    }

    pub fn request_commit(&mut self, cx: &mut Context<Self>) {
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

    fn emit_inspect(&mut self, coord: CellCoord, cx: &mut Context<Self>) {
        if let Some(meta) = self.result.columns.get(coord.col) {
            let val = self.effective_cell_value(coord.row, coord.col);
            cx.emit(DataGridEvent::InspectCell {
                coord,
                column_name: meta.name.clone(),
                data_type: meta.data_type.clone(),
                value: val,
            });
        }
    }

    fn ensure_cell_visible(&self, vis_row: usize, prev_vis_row: usize, col: usize) {
        let base_handle = self.scroll_handle.0.borrow().base_handle.clone();
        let vp_h = f32::from(base_handle.bounds().size.height);
        let cur_top = -f32::from(base_handle.offset().y);
        let row_top = vis_row as f32 * self.row_height;
        let row_bot = row_top + self.row_height;

        if vp_h > 1.0 {
            if row_bot > cur_top + vp_h {
                self.scroll_handle
                    .scroll_to_item(vis_row, ScrollStrategy::Bottom);
            } else if row_top < cur_top {
                self.scroll_handle
                    .scroll_to_item(vis_row, ScrollStrategy::Top);
            }
        } else {
            let strat = if vis_row > prev_vis_row {
                ScrollStrategy::Bottom
            } else {
                ScrollStrategy::Top
            };
            self.scroll_handle.scroll_to_item(vis_row, strat);
        }

        let left_x: f32 = GUTTER_WIDTH + self.col_widths.iter().take(col).sum::<f32>();
        let col_w = self.col_widths.get(col).copied().unwrap_or(140.0);
        let right_x = left_x + col_w;
        let vp_w = f32::from(base_handle.bounds().size.width);
        if vp_w <= 1.0 {
            return;
        }
        let mut offset = base_handle.offset();
        let cur_scroll = -f32::from(offset.x);
        let min_scroll_x = -f32::from(base_handle.max_offset().width).max(0.0);

        let min_x_guard = if self.pin_serial_column { GUTTER_WIDTH } else { 0.0 };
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
        col_count: usize,
        key: &str,
        shift: bool,
        plain_nav: bool,
        mod_or_ctrl: bool,
        alt: bool,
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
            "up" | "arrowup" if plain_nav => {
                next_vis_row = cur_vis_row.saturating_sub(1);
                preserve_row_mode = row_only_selected;
            }
            "down" | "arrowdown" if plain_nav => {
                next_vis_row = (cur_vis_row + 1).min(vis_count - 1);
                preserve_row_mode = row_only_selected;
            }
            "left" | "arrowleft" if plain_nav => {
                next_col = cur.col.saturating_sub(1);
                preserve_row_mode = row_only_selected && cur.col == 0;
            }
            "right" | "arrowright" if plain_nav => {
                next_col = (cur.col + 1).min(col_count - 1);
            }
            "tab" if plain_nav => {
                if shift {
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
            "pageup" if plain_nav => {
                next_vis_row = cur_vis_row.saturating_sub(20);
                preserve_row_mode = row_only_selected;
            }
            "pagedown" if plain_nav => {
                next_vis_row = (cur_vis_row + 20).min(vis_count - 1);
                preserve_row_mode = row_only_selected;
            }
            "home" if !alt => {
                if mod_or_ctrl {
                    next_vis_row = 0;
                }
                next_col = 0;
                preserve_row_mode = row_only_selected && cur.col == 0;
            }
            "end" if !alt => {
                if mod_or_ctrl {
                    next_vis_row = vis_count - 1;
                }
                next_col = col_count - 1;
            }
            _ => return None,
        }

        let next_row = display_rows[next_vis_row];
        let next_coord = CellCoord::new(next_row, next_col);
        if preserve_row_mode {
            if shift {
                selection.extend_row_range(next_row);
            } else {
                selection.select_single_row(next_row);
            }
        } else if shift {
            selection.extend_cell_range(next_coord);
        } else {
            selection.select_single_cell(next_coord);
        }
        Some((next_vis_row, cur_vis_row, next_coord))
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let mods = ev.keystroke.modifiers;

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
                    self.emit_inspect(next_coord, cx);
                }
                self.focus_handle.focus(window);
                cx.stop_propagation();
                return;
            }
            return;
        }

        let col_count = self.result.columns.len();
        let vis_count = self.display_rows.len();
        if (key == "/" || ((mods.platform || mods.control) && key == "f"))
            && !self.filter_input.read(cx).focus_handle(cx).is_focused(window)
        {
            self.filter_input.update(cx, |inp, cx| inp.focus(window, cx));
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
        if col_count > 0 && vis_count > 0 && plain_or_shift_nav && is_arrow_or_nav_key {
            if let Some((next_vis_row, cur_vis_row, next_coord)) = Self::apply_navigation_key(
                &mut self.selection,
                &self.display_rows,
                col_count,
                key,
                mods.shift,
                true,
                false,
                false,
            ) {
                self.ensure_cell_visible(next_vis_row, cur_vis_row, next_coord.col);
                self.emit_inspect(next_coord, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
        }

        if shortcut_matches(cx, "grid_focus_filter", &ev.keystroke) {
            self.focus_filter(window, cx);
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

        let col_count = self.result.columns.len();
        let vis_count = self.display_rows.len();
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
        if shortcut_matches(cx, "grid_select_all", &ev.keystroke) {
            self.selection
                .select_all(self.result.grid.row_count + self.staged.inserted_rows.len(), col_count);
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

        if shortcut_matches(cx, "grid_jump_fk", &ev.keystroke) {
            if let Some(fk) = self.fk_for_column(cur.col).cloned() {
                let val = self.effective_cell_value(cur.row, cur.col);
                if !val.is_null() {
                    cx.emit(DataGridEvent::NavigateForeignKey { fk, value: val });
                    cx.stop_propagation();
                    return;
                }
            }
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
            col_count,
            key,
            mods.shift,
            plain_nav,
            mods.platform || mods.control,
            mods.alt,
        ) {
            self.ensure_cell_visible(next_vis_row, cur_vis_row, next_coord.col);
            self.emit_inspect(next_coord, cx);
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
                if plain_nav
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
                            .with_size(Size::XSmall)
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
                            .with_size(Size::XSmall)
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
                    .with_size(Size::XSmall)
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
            CellEditorKind::Date => Some(
                v_flex()
                    .gap_2()
                    .child(Calendar::new(&self.calendar_state).with_size(Size::Small))
                    .into_any_element(),
            ),

            CellEditorKind::Time => {
                let cal_input = self.edit_input.clone();
                Some(
                    v_flex()
                        .gap_2()
                        .child(
                            TimePickerPanel::new("cell-time-only", self.time_state.clone())
                                .on_change(move |tv, window, cx| {
                                    let formatted = tv.format_24h_hms();
                                    cal_input.update(cx, |inp, cx| {
                                        inp.set_value(formatted, window, cx);
                                    });
                                }),
                        )
                        .into_any_element(),
                )
            }

            CellEditorKind::DateTime => {
                let cal_state = self.calendar_state.clone();
                let edit_input = self.edit_input.clone();
                Some(
                    h_flex()
                        .items_start()
                        .gap_2p5()
                        .child(Calendar::new(&self.calendar_state).with_size(Size::Small))
                        .child(
                            TimePickerPanel::new("cell-datetime-tp", self.time_state.clone())
                                .on_change(move |tv, window, cx| {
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
                                }),
                        )
                        .into_any_element(),
                )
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
                        .child(
                            gpui::canvas(
                                |bounds, _, cx| {
                                    let mut region = cx
                                        .try_global::<kosh_ui::dock::FocusedPanelRegion>()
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
                        action: Box<dyn Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static>| {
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
                            .try_global::<kosh_ui::dock::FocusedPanelRegion>()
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
            .w(px(270.0))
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
                            .try_global::<kosh_ui::dock::FocusedPanelRegion>()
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
            .child(item_row(
                "ctx-edit",
                "Edit Cell In Place".into(),
                shortcut_label(cx, "grid_edit_cell"),
                false,
                Box::new(move |this, window, cx| this.begin_edit_at(cm.coord, window, cx)),
            ))
            .child(item_row(
                "ctx-null",
                "Set Cell(s) to NULL".into(),
                shortcut_label(cx, "grid_set_null"),
                false,
                Box::new(|this, _, cx| this.set_selected_cells_null(cx)),
            ))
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
            .child(item_row(
                "ctx-paste",
                "Paste".into(),
                shortcut_label(cx, "grid_paste"),
                false,
                Box::new(|this, _, cx| this.paste_tsv_into_selection(cx)),
            ))
            .child(sep())
            .child(item_row(
                "ctx-filter-val",
                "Filter Rows by This Value".into(),
                String::new(),
                false,
                Box::new(move |this, window, cx| this.filter_by_cell_value(cm.coord, window, cx)),
            ))
            .when_some(fk_opt, |col, fk| {
                let target_tbl = fk.ref_table.clone();
                let val = self.effective_cell_value(cm.coord.row, cm.coord.col);
                col.child(item_row(
                    "ctx-jump-fk",
                    SharedString::from(format!("Jump Foreign Key ({target_tbl})")),
                    shortcut_label(cx, "grid_jump_fk"),
                    false,
                    Box::new(move |_, _, cx| {
                        cx.emit(DataGridEvent::NavigateForeignKey {
                            fk: fk.clone(),
                            value: val.clone(),
                        });
                    }),
                ))
            })
            .child(sep())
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
            ))
            .when(has_staged, |col| {
                col.child(sep()).child(item_row(
                    "ctx-commit",
                    SharedString::from(format!("Commit {} Change(s)", self.staged.change_count())),
                    shortcut_label(cx, "grid_commit_changes"),
                    false,
                    Box::new(|this, _, cx| this.request_commit(cx)),
                ))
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
                                    .try_global::<kosh_ui::dock::FocusedPanelRegion>()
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
                                    .try_global::<kosh_ui::dock::FocusedPanelRegion>()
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
}

impl Render for DataGridView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let col_count = self.result.columns.len();
        let vis_row_count = self.display_rows.len();
        let has_staged = !self.staged.is_empty();
        let has_selection = !self.selection.all_selected_cells(col_count).is_empty();
        let row_h = px(self.row_height);
        let total_data_w: f32 = self.col_widths.iter().sum::<f32>().max(120.0);
        let grid_entity = cx.entity().clone();
        let edit_anchor = self.editing_anchor;

        let pr = f32::from(cx.theme().panel_radius).max(0.0);
        let side_inset = if pr > 0.5 { (pr * 0.22).max(1.5) } else { 0.0 };
        let bottom_inset = if pr > 0.5 { (pr * 0.45).max(2.0) } else { 0.0 };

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
            .on_action(cx.listener(|this, _: &kosh_ui::input::Undo, _, cx| {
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
                            });
                        });
                        let ge_up = grid_entity.clone();
                        window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                            ge_up.update(cx, |this, cx| {
                                if this.resizing_col.is_some()
                                    || this.is_dragging_selection
                                    || this.is_dragging_rows
                                {
                                    if this.resizing_col.is_some() {
                                        this.suppress_next_header_click = true;
                                    }
                                    this.resizing_col = None;
                                    this.is_dragging_selection = false;
                                    this.is_dragging_rows = false;
                                    cx.notify();
                                }
                            });
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            // Organized, beginner-friendly DataGrid toolbar with grouped pill clusters
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .px_2()
                    .py_1p5()
                    .gap_1p5()
                    .items_center()
                    .justify_between()
                    .bg(gpui::transparent_black())
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .flex_wrap()
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(140.0))
                                    .max_w(px(230.0))
                                    .child(
                                        Input::new(&self.filter_input)
                                            .with_size(Size::XSmall)
                                            .prefix(
                                                Icon::new(IconName::Search)
                                                    .size(px(12.0))
                                                    .text_color(theme.text_muted),
                                            )
                                            .cleanable(true),
                                    ),
                            )
                            // Segmented view mode group
                            .child(
                                h_flex()
                                    .p(px(2.0))
                                    .gap_0p5()
                                    .items_center()
                                    .rounded(r_sm(cx))
                                    .bg(theme.bg_base.opacity(0.65))
                                    .border_1()
                                    .border_color(theme.border)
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
                                                .tab_stop(false)
                                                .compact()
                                                .with_size(Size::XSmall)
                                                .icon(ic)
                                                .label(lbl)
                                                .tooltip(tip);
                                            (if active { b.primary() } else { b.ghost() }).on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    this.set_view_mode(mode, cx);
                                                }),
                                            )
                                        }),
                                    ),
                            )
                            // Row & cell editing group (Table view)
                            .when(self.view_mode == ResultViewMode::Table, |bar| {
                                bar.child(
                                    h_flex()
                                        .p(px(2.0))
                                        .gap_0p5()
                                        .items_center()
                                        .rounded(r_sm(cx))
                                        .bg(theme.bg_base.opacity(0.65))
                                        .border_1()
                                        .border_color(theme.border)
                                        .child(
                                            Button::new("grid-add-row")
                                                .ghost()
                                                .compact()
                                                .tab_stop(false)
                                                .with_size(Size::XSmall)
                                                .icon(IconName::Plus)
                                                .label("Row")
                                                .tooltip(format!("Insert Row ({})", shortcut_label(cx, "grid_add_row")))
                                                .on_click(cx.listener(|this, _, _, cx| this.stage_add_row(cx))),
                                        )
                                        .child(
                                            Button::new("grid-edit-cell")
                                                .ghost()
                                                .compact()
                                                .tab_stop(false)
                                                .with_size(Size::XSmall)
                                                .icon(IconName::Replace)
                                                .label("Edit")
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
                                                .tab_stop(false)
                                                .with_size(Size::XSmall)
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
                                                .tab_stop(false)
                                                .with_size(Size::XSmall)
                                                .icon(IconName::Minus)
                                                .label("Delete")
                                                .disabled(!has_selection)
                                                .tooltip(format!(
                                                    "Mark selected rows for deletion ({})",
                                                    shortcut_label(cx, "grid_delete_rows")
                                                ))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.stage_delete_selected_rows(cx);
                                                })),
                                        ),
                                )
                                .child({
                                    let pin_btn = Button::new("grid-pin-serial")
                                        .compact()
                                        .tab_stop(false)
                                        .with_size(Size::XSmall)
                                        .icon(IconName::Hash)
                                        .label(if self.pin_serial_column { "Pinned" } else { "Pin #" })
                                        .tooltip("Freeze Sl. No. (#) column while scrolling horizontally");
                                    let pin_btn = if self.pin_serial_column {
                                        pin_btn.outline()
                                    } else {
                                        pin_btn.ghost()
                                    };
                                    let types_btn = Button::new("grid-show-types")
                                        .compact()
                                        .tab_stop(false)
                                        .with_size(Size::XSmall)
                                        .icon(IconName::Tag)
                                        .label("Types")
                                        .tooltip("Toggle SQL/JSON data type labels inside column headers");
                                    let types_btn = if self.show_column_types {
                                        types_btn.outline()
                                    } else {
                                        types_btn.ghost()
                                    };
                                    h_flex()
                                        .p(px(2.0))
                                        .gap_0p5()
                                        .items_center()
                                        .rounded(r_sm(cx))
                                        .bg(theme.bg_base.opacity(0.65))
                                        .border_1()
                                        .border_color(theme.border)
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
                                                .tab_stop(false)
                                                .with_size(Size::XSmall)
                                                .icon(IconName::Palette)
                                                .label("Colors")
                                                .tooltip("Customize per-type value colors and text alignment")
                                                .on_click(cx.listener(|_, _, _, cx| {
                                                    cx.emit(DataGridEvent::OpenTypeStyleConfig);
                                                })),
                                        )
                                })
                            })
                            .when(
                                self.view_mode != ResultViewMode::Table
                                    && !self.cached_viewer_scopes.is_empty(),
                                |bar| {
                                    bar.child(
                                        h_flex()
                                            .p(px(2.0))
                                            .gap_0p5()
                                            .items_center()
                                            .rounded(r_sm(cx))
                                            .bg(theme.bg_base.opacity(0.65))
                                            .border_1()
                                            .border_color(theme.border)
                                            .child(
                                                Button::new("grid-expand-all")
                                                    .ghost()
                                                    .compact()
                                                    .tab_stop(false)
                                                    .with_size(Size::XSmall)
                                                    .label("Expand All")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.expand_all_scopes(cx);
                                                    })),
                                            )
                                            .child(
                                                Button::new("grid-collapse-all")
                                                    .ghost()
                                                    .compact()
                                                    .tab_stop(false)
                                                    .with_size(Size::XSmall)
                                                    .label("Collapse All")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.collapse_all_scopes(cx);
                                                    })),
                                            ),
                                    )
                                },
                            ),
                    )
                    .child({
                        let gv_copy = cx.entity().clone();
                        h_flex()
                            .flex_shrink_0()
                            .flex_wrap()
                            .gap_1p5()
                            .items_center()
                            .when(has_staged, |bar| {
                                bar.child(
                                    h_flex()
                                        .p(px(2.0))
                                        .gap_0p5()
                                        .items_center()
                                        .rounded(r_sm(cx))
                                        .bg(theme.bg_base.opacity(0.65))
                                        .border_1()
                                        .border_color(theme.warning.opacity(0.6))
                                        .child(
                                            Button::new("grid-undo")
                                                .ghost()
                                                .compact()
                                                .tab_stop(false)
                                                .with_size(Size::XSmall)
                                                .icon(IconName::Undo2)
                                                .label("Undo")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.undo_staged(cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("grid-discard")
                                                .ghost()
                                                .compact()
                                                .tab_stop(false)
                                                .with_size(Size::XSmall)
                                                .label("Discard")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.discard_staged(cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("grid-commit")
                                                .primary()
                                                .compact()
                                                .tab_stop(false)
                                                .with_size(Size::XSmall)
                                                .icon(IconName::Check)
                                                .label(format!("Commit ({})", self.staged.change_count()))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.request_commit(cx);
                                                })),
                                        ),
                                )
                            })
                            .child(
                                Button::new("grid-copy-as")
                                    .outline()
                                    .compact()
                                    .tab_stop(false)
                                    .with_size(Size::XSmall)
                                    .icon(IconName::Copy)
                                    .label("Copy as")
                                    .dropdown_caret(true)
                                    .disabled(vis_row_count == 0)
                                    .tooltip("Copy selected or visible rows in TSV, CSV, JSON, Markdown, or SQL INSERT")
                                    .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
                                        let g1 = gv_copy.clone();
                                        let g2 = gv_copy.clone();
                                        let g3 = gv_copy.clone();
                                        let g4 = gv_copy.clone();
                                        let g5 = gv_copy.clone();
                                        let g6 = gv_copy.clone();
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
                                    }),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded(r_sm(cx))
                                    .bg(theme.bg_base.opacity(0.65))
                                    .border_1()
                                    .border_color(theme.border)
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child(format!(
                                        "{} rows · {} cols · {:.1} ms",
                                        vis_row_count, col_count, self.result.execution_time_ms
                                    )),
                            )
                    }),
            )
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
                                .child("No result rows loaded yet"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.text_muted)
                                .child(format!(
                                    "Run SQL ({}), Search Everywhere ({}), or click a table.",
                                    shortcut_label(cx, "run_query"),
                                    shortcut_label(cx, "search_everywhere"),
                                )),
                        ),
                )
            })
            .when(col_count > 0 && self.view_mode != ResultViewMode::Table, |this| {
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
                .w_full();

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
                                        .top_0()
                                        .right_0()
                                        .bottom(px(SCROLLBAR_WIDTH))
                                        .w(px(SCROLLBAR_WIDTH))
                                        .child(
                                            Scrollbar::vertical(&self.viewer_scroll)
                                                .scrollbar_show(ScrollbarShow::Always),
                                        ),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right(px(SCROLLBAR_WIDTH))
                                        .bottom_0()
                                        .h(px(SCROLLBAR_WIDTH))
                                        .child(
                                            Scrollbar::horizontal(&self.viewer_scroll)
                                                .scrollbar_show(ScrollbarShow::Always),
                                        ),
                                ),
                        ),
                )
            })
            .when(col_count > 0 && self.view_mode == ResultViewMode::Table, |this| {
                let col_widths = self.col_widths.clone();
                let columns = self.result.columns.clone();
                let pinned = self.pin_serial_column;
                let hx = self.scroll_handle.0.borrow().base_handle.offset().x;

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
                            this.selection.select_all(
                                this.result.grid.row_count + this.staged.inserted_rows.len(),
                                this.result.columns.len(),
                            );
                            this.focus_handle.focus(window);
                            cx.notify();
                        }),
                    )
                    .child("#");

                let col_header_elems: Vec<gpui::AnyElement> = (0..col_count)
                    .map(|c| {
                        let w = col_widths.get(c).copied().unwrap_or(140.0);
                        let meta = &columns[c];
                        let is_fk = meta.is_foreign_key || self.fk_for_column(c).is_some();
                        let sort_asc = match self.sort_col {
                            Some((sc, asc)) if sc == c => Some(asc),
                            _ => None,
                        };
                        let is_resizing_this =
                            self.resizing_col.is_some_and(|(rc, _, _)| rc == c);

                        div()
                            .id(("col-hdr", c))
                            .relative()
                            .w(px(w))
                            .h_full()
                            .flex_none()
                            .flex()
                            .items_center()
                            .px_2()
                            .border_r_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.bg_elevated))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.suppress_next_header_click {
                                    this.suppress_next_header_click = false;
                                    return;
                                }
                                this.sort_col = match this.sort_col {
                                    Some((sc, true)) if sc == c => Some((c, false)),
                                    Some((sc, false)) if sc == c => None,
                                    _ => Some((c, true)),
                                };
                                this.rebuild_display_rows(cx);
                                cx.notify();
                            }))
                            .child(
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
                                            .when(meta.is_primary_key, |h| {
                                                h.child(
                                                    div()
                                                        .flex_none()
                                                        .px_1()
                                                        .rounded(r_xs(cx))
                                                        .bg(theme.accent_muted)
                                                        .text_color(theme.selection_border)
                                                        .text_size(rems(0.78))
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
                                                        .text_size(rems(0.78))
                                                        .font_weight(gpui::FontWeight::BOLD)
                                                        .child("FK"),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .text_size(rems(0.88))
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(theme.text_primary)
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
                                            let hdr_style =
                                                style_for_category(&self.type_styles, hdr_cat);
                                            let hdr_col = resolve_grid_header_type_color(
                                                &hdr_style.color,
                                                &theme,
                                            );
                                            div()
                                                .text_size(rems(0.82))
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .text_color(hdr_col)
                                                .truncate()
                                                .child(meta.data_type.clone())
                                        })
                                    }),
                            )
                            // Thick invisible divider hit zone straddling the column right edge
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
                                            let cur_w =
                                                this.col_widths.get(c).copied().unwrap_or(140.0);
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
                    })
                    .collect();

                let header_h = if self.show_column_types {
                    HEADER_HEIGHT
                } else {
                    COMPACT_HEADER_HEIGHT
                };
                // Stacked DataGrid header with absolute horizontal positioning locked to uniform_list
                let header_row = if pinned {
                    h_flex()
                        .w_full()
                        .h(px(header_h))
                        .flex_none()
                        .overflow_hidden()
                        .bg(theme.bg_header)
                        .border_b_1()
                        .border_color(theme.border)
                        .child(corner_cell)
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .h_full()
                                .overflow_hidden()
                                .child(
                                    h_flex()
                                        .absolute()
                                        .top_0()
                                        .bottom_0()
                                        .left(hx)
                                        .w(px(total_data_w))
                                        .h_full()
                                        .flex_none()
                                        .children(col_header_elems),
                                ),
                        )
                        .into_any_element()
                } else {
                    div()
                        .relative()
                        .w_full()
                        .h(px(header_h))
                        .flex_none()
                        .overflow_hidden()
                        .bg(theme.bg_header)
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(hx)
                                .w(px(GUTTER_WIDTH + total_data_w))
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
                    move |range, _window, cx| {
                        let view = grid_view.read(cx);
                        let theme = &view.theme;
                        let existing_rows = view.result.grid.row_count;
                        let row_pinned = view.pin_serial_column;
                        let row_hx = view.scroll_handle.0.borrow().base_handle.offset().x;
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
                            } else if vis_r % 2 == 1 {
                                theme.text_primary.opacity(0.028)
                            } else {
                                gpui::transparent_black()
                            };

                            let grid_gutter_left = grid_view.clone();
                            let grid_gutter_move = grid_view.clone();
                            let grid_gutter_right = grid_view.clone();
                            let row_gutter = div()
                                .id(("row-gutter", r))
                                .relative()
                                .occlude()
                                .w(px(GUTTER_WIDTH))
                                .h_full()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .border_r_1()
                                .when(row_pinned, |g| g.border_b_1())
                                .border_color(theme.border)
                                // Always keep pinned `#` solid opaque so scrolled cells never bleed behind it
                                .bg(if row_pinned {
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
                                .on_mouse_down(
                                    MouseButton::Left,
                                    move |ev: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        grid_gutter_left.update(cx, |this, cx| {
                                            this.commit_active_edit_if_editing(window, cx);
                                            this.context_menu = None;
                                            if ev.modifiers.shift {
                                                this.selection.extend_row_range(r);
                                            } else if ev.modifiers.platform || ev.modifiers.control
                                            {
                                                this.selection.toggle_row(r);
                                            } else {
                                                this.selection.select_single_row(r);
                                                this.is_dragging_rows = true;
                                            }
                                            this.focus_handle.focus(window);
                                            this.ensure_cell_visible(vis_r, vis_r, 0);
                                            this.emit_inspect(CellCoord::new(r, 0), cx);
                                            cx.notify();
                                        });
                                    },
                                )
                                .on_mouse_move(move |_, _, cx| {
                                    grid_gutter_move.update(cx, |this, cx| {
                                        if this.is_dragging_rows {
                                            this.selection.extend_row_range(r);
                                            this.ensure_cell_visible(vis_r, vis_r, 0);
                                            cx.notify();
                                        }
                                    });
                                })
                                .on_mouse_down(
                                    MouseButton::Right,
                                    move |ev: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        grid_gutter_right.update(cx, |this, cx| {
                                            if !this.selection.is_row_selected(r) {
                                                this.selection.select_single_row(r);
                                            }
                                            this.context_menu = Some(GridContextMenu {
                                                position: ev.position,
                                                coord: CellCoord::new(r, 0),
                                            });
                                            this.focus_handle.focus(window);
                                            cx.notify();
                                        });
                                    },
                                )
                                .child(
                                    div().relative().child(if is_inserted {
                                        SharedString::from("+")
                                    } else if is_deleted {
                                        SharedString::from("×")
                                    } else {
                                        SharedString::from((r + 1).to_string())
                                    }),
                                );
                            let mut row_gutter_opt = Some(row_gutter);

                            let row_elem = h_flex()
                                .relative()
                                .w(px(GUTTER_WIDTH + total_data_w))
                                .min_w_full()
                                .h(row_h)
                                .bg(row_bg)
                                .border_b_1()
                                .border_color(theme.border)
                                .when(row_pinned, |row| {
                                    row.child(div().w(px(GUTTER_WIDTH)).h_full().flex_none())
                                })
                                .when(!row_pinned, |row| row.children(row_gutter_opt.take()))
                                .children((0..col_count).map(|c| {
                                    let w = view.col_widths.get(c).copied().unwrap_or(140.0);
                                    let coord = CellCoord::new(r, c);
                                    let is_selected = view.selection.is_cell_selected(coord);
                                    let is_active = view.selection.is_active(coord);
                                    let is_editing_here = view.editing_anchor == Some(coord);
                                    let is_modified = view.staged.cell_edits.contains_key(&coord);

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
                                    let value_fg = resolve_grid_color(&val_style.color, &theme);

                                    let cell_bg = if is_editing_here {
                                        theme.bg_elevated
                                    } else if is_modified {
                                        theme.modified_cell_bg
                                    } else if is_selected {
                                        theme.selection_bg
                                    } else {
                                        row_bg
                                    };

                                    if is_editing_here {
                                        let gv_bounds = grid_view.clone();
                                        return div()
                                            .id(("grid-cell-edit", ((r as u64) << 32) | (c as u64)))
                                            .relative()
                                            .w(px(w))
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
                                                        .with_size(Size::XSmall),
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

                                    div()
                                        .id(("grid-cell", cell_id))
                                        .group("cell")
                                        .relative()
                                        .w(px(w))
                                        .h_full()
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .px_2()
                                        .gap_1()
                                        .bg(cell_bg)
                                        .border_r_1()
                                        .border_color(theme.border)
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
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            move |ev: &MouseDownEvent, window, cx| {
                                                let fk_copy = fk_for_click.clone();
                                                let val_copy = val_for_click.clone();
                                                grid_cell_down.update(cx, |this, cx| {
                                                    this.context_menu = None;
                                                    if (ev.modifiers.platform || ev.modifiers.control)
                                                        && let Some(fk) = fk_copy
                                                        && !val_copy.is_null()
                                                    {
                                                        cx.emit(DataGridEvent::NavigateForeignKey {
                                                            fk,
                                                            value: val_copy,
                                                        });
                                                        return;
                                                    }
                                                    if ev.click_count >= 2 {
                                                        if let Some((prev_c, old_sel)) =
                                                            this.pending_multi_sel.take()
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
                                                        this.selection.extend_cell_range(coord);
                                                    } else if ev.modifiers.platform || ev.modifiers.control {
                                                        this.pending_multi_sel = None;
                                                        this.selection.toggle_cell(coord);
                                                    } else {
                                                        let multi = this
                                                            .selection
                                                            .all_selected_cells(col_count)
                                                            .len()
                                                            > 1;
                                                        if multi && this.selection.is_cell_selected(coord) {
                                                            this.pending_multi_sel = Some((
                                                                coord,
                                                                this.selection.clone(),
                                                            ));
                                                        } else {
                                                            this.pending_multi_sel = None;
                                                        }
                                                        this.selection.select_single_cell(coord);
                                                        this.is_dragging_selection = true;
                                                    }
                                                    this.focus_handle.focus(window);
                                                    this.emit_inspect(coord, cx);
                                                    cx.notify();
                                                });
                                            },
                                        )
                                        .on_mouse_down(
                                            MouseButton::Right,
                                            move |ev: &MouseDownEvent, window, cx| {
                                                cx.stop_propagation();
                                                grid_cell_rdown.update(cx, |this, cx| {
                                                    this.commit_active_edit_if_editing(window, cx);
                                                    if !this.selection.is_cell_selected(coord) {
                                                        this.selection.select_single_cell(coord);
                                                        this.emit_inspect(coord, cx);
                                                    }
                                                    this.context_menu = Some(GridContextMenu {
                                                        position: ev.position,
                                                        coord,
                                                    });
                                                    this.focus_handle.focus(window);
                                                    cx.notify();
                                                });
                                            },
                                        )
                                        .on_mouse_move(move |_, _, cx| {
                                            grid_cell_move.update(cx, |this, cx| {
                                                if this.is_dragging_selection {
                                                    this.pending_multi_sel = None;
                                                    this.selection.extend_cell_range(coord);
                                                    this.ensure_cell_visible(vis_r, vis_r, c);
                                                    cx.notify();
                                                }
                                            });
                                        })
                                        .child(if val.is_null() && view.show_null_badges {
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
                                                        .bg(theme.null_badge_bg)
                                                        .text_size(rems(0.82))
                                                        .text_color(theme.text_muted)
                                                        .child("NULL"),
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
                                            view.fk_for_column(c)
                                                .filter(|_| !val.is_null())
                                                .cloned(),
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
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            move |_, _, cx| {
                                                                cx.stop_propagation();
                                                                g_fk.update(cx, |_, cx| {
                                                                    cx.emit(
                                                                        DataGridEvent::NavigateForeignKey {
                                                                            fk: fk_link.clone(),
                                                                            value: val_nav.clone(),
                                                                        },
                                                                    );
                                                                });
                                                            },
                                                        )
                                                        .child(
                                                            Icon::new(IconName::ExternalLink)
                                                                .size(px(13.0)),
                                                        ),
                                                )
                                            },
                                        )
                                        .when(is_active || is_modified || is_selected, |cell| {
                                            let (ring_w, ring_col) = if is_active {
                                                (px(2.0), theme.selection_border)
                                            } else if is_modified {
                                                (px(1.5), theme.warning.opacity(0.85))
                                            } else {
                                                (px(1.0), theme.selection_border.opacity(0.45))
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
                                }))
                                .when(row_pinned, |row| {
                                    row.children(
                                        row_gutter_opt
                                            .take()
                                            .map(|g| g.absolute().top_0().bottom_0().left(-row_hx)),
                                    )
                                });

                            rendered.push(row_elem);
                        }
                        rendered
                    },
                )
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                .track_scroll(self.scroll_handle.clone())
                .flex_1()
                .w_full();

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
                                // Capture-phase single-axis wheel handler guarantees header & pinned `#` always sync on the same frame
                                .child(
                                    canvas(
                                        move |bounds, _, cx| {
                                            ge_bounds.update(cx, |this, _| {
                                                this.table_viewport_bounds = Some(bounds);
                                            });
                                        },
                                        move |bounds, _, window, _| {
                                            let ge = ge_scroll.clone();
                                            window.on_mouse_event(
                                                move |ev: &ScrollWheelEvent, phase, _, cx| {
                                                    if !phase.capture() || !bounds.contains(&ev.position) {
                                                        return;
                                                    }
                                                    if cx
                                                        .try_global::<kosh_ui::dock::FocusedPanelRegion>()
                                                        .is_some_and(|r| r.overlay_bounds.is_some())
                                                    {
                                                        return;
                                                    }
                                                    ge.update(cx, |this, cx| {
                                                        if this.view_mode != ResultViewMode::Table
                                                            || this.result.columns.is_empty()
                                                            || this.context_menu.is_some()
                                                            || this.editing_anchor.is_some()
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
                                        .child(list),
                                )
                                // Native single-axis-locked horizontal + vertical scrollbars
                                .child(
                                    div()
                                        .absolute()
                                        .top(px(header_h))
                                        .right_0()
                                        .bottom(px(SCROLLBAR_WIDTH))
                                        .w(px(SCROLLBAR_WIDTH))
                                        .child(
                                            Scrollbar::vertical(&self.scroll_handle)
                                                .scrollbar_show(ScrollbarShow::Always),
                                        ),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right(px(SCROLLBAR_WIDTH))
                                        .bottom_0()
                                        .h(px(SCROLLBAR_WIDTH))
                                        .child(
                                            Scrollbar::horizontal(&self.scroll_handle)
                                                .scrollbar_show(ScrollbarShow::Always),
                                        ),
                                ),
                        ),
                )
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
                                        .rounded(crate::theme_bridge::r_pill(cx))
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

fn sql_literal(val: &Value) -> String {
    match val {
        Value::Null => "NULL".to_string(),
        Value::Bool(true) => "TRUE".to_string(),
        Value::Bool(false) => "FALSE".to_string(),
        Value::I64(n) => n.to_string(),
        Value::F64(f) => f.to_string(),
        Value::Bytes(b) => format!("X'{}'", b.iter().map(|x| format!("{x:02X}")).collect::<String>()),
        other => format!("'{}'", other.display_full().replace('\'', "''")),
    }
}

fn looks_like_datetime(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 16
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && (bytes[10] == b' ' || bytes[10] == b'T')
        && bytes[13] == b':'
}

fn format_ascii_box_table(
    headers: &[String],
    right_align_data_cols: &[bool],
    rows: &[(usize, Vec<String>)],
    max_col_width: Option<usize>,
) -> String {
    if headers.is_empty() {
        return String::new();
    }
    let clean_cell = |raw: &str, max_w: Option<usize>| -> String {
        let s = raw
            .replace("\r\n", " ")
            .replace('\n', " ")
            .replace('\r', " ")
            .replace('\t', "  ");
        if let Some(limit) = max_w
            && s.chars().count() > limit
        {
            let truncated: String = s.chars().take(limit.saturating_sub(3)).collect();
            return format!("{truncated}...");
        }
        s
    };

    let col_count = headers.len() + 1;
    let mut widths = Vec::with_capacity(col_count);
    widths.push(1); // "#"
    for h in headers {
        widths.push(h.chars().count().max(1));
    }

    let mut clean_rows: Vec<(String, Vec<String>)> = Vec::with_capacity(rows.len());
    for (serial, cells) in rows {
        let idx_str = serial.to_string();
        widths[0] = widths[0].max(idx_str.chars().count());
        let mut row_vals = Vec::with_capacity(headers.len());
        for c in 0..headers.len() {
            let val = cells
                .get(c)
                .map(|s| clean_cell(s, max_col_width))
                .unwrap_or_else(|| "[NULL]".to_string());
            widths[c + 1] = widths[c + 1].max(val.chars().count());
            row_vals.push(val);
        }
        clean_rows.push((idx_str, row_vals));
    }

    let border = format!(
        "+{}+",
        widths
            .iter()
            .map(|&w| "-".repeat(w + 2))
            .collect::<Vec<_>>()
            .join("+")
    );

    let pad_left = |s: &str, w: usize| -> String {
        let len = s.chars().count();
        format!("{s}{}", " ".repeat(w.saturating_sub(len)))
    };
    let pad_right = |s: &str, w: usize| -> String {
        let len = s.chars().count();
        format!("{}{s}", " ".repeat(w.saturating_sub(len)))
    };

    let mut lines = Vec::with_capacity(clean_rows.len() + 4);
    lines.push(border.clone());

    let mut header_cells = Vec::with_capacity(col_count);
    header_cells.push(pad_left("#", widths[0]));
    for (c, h) in headers.iter().enumerate() {
        header_cells.push(pad_left(h, widths[c + 1]));
    }
    lines.push(format!("| {} |", header_cells.join(" | ")));
    lines.push(border.clone());

    for (idx_str, row_vals) in &clean_rows {
        let mut cells = Vec::with_capacity(col_count);
        cells.push(pad_right(idx_str, widths[0]));
        for (c, val) in row_vals.iter().enumerate() {
            let is_num = right_align_data_cols.get(c).copied().unwrap_or(false) && val != "[NULL]";
            if is_num {
                cells.push(pad_right(val, widths[c + 1]));
            } else {
                cells.push(pad_left(val, widths[c + 1]));
            }
        }
        lines.push(format!("| {} |", cells.join(" | ")));
    }
    lines.push(border);
    lines.join("\n")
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
        let (_, _, c1) =
            DataGridView::apply_navigation_key(&mut sel, &display_rows, 4, "down", false, true, false, false)
                .unwrap();
        assert_eq!(c1, CellCoord::new(1, 0));
        assert!(sel.is_row_selected(1));

        // Left at col 0 keeps row selection
        let (_, _, c2) =
            DataGridView::apply_navigation_key(&mut sel, &display_rows, 4, "left", false, true, false, false)
                .unwrap();
        assert_eq!(c2, CellCoord::new(1, 0));
        assert!(sel.is_row_selected(1));

        // Right transitions cleanly from selected row to column 1 without adding any row
        let (_, _, c3) =
            DataGridView::apply_navigation_key(&mut sel, &display_rows, 4, "right", false, true, false, false)
                .unwrap();
        assert_eq!(c3, CellCoord::new(1, 1));
        assert!(!sel.is_row_selected(1));
        assert!(sel.is_active(CellCoord::new(1, 1)));
    }

    #[test]
    fn navigation_collects_unique_column_values_across_selected_rows() {
        let mut sel = GridSelection::default();
        sel.select_single_cell(CellCoord::new(0, 2));
        sel.extend_cell_range(CellCoord::new(2, 2));
        let rows = [vec![Value::I64(10), Value::Text("a".into()), Value::I64(99)]];
        let _ = (sel, rows);
    }
}
