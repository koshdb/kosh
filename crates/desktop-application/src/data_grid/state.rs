use gpui::{Bounds, Corner, Pixels, Point, Size as GpuiSize, point, px};
use database_domain::{
    CellCoord, ForeignKeyInfo, Value,
};
use extension_runtime::GridTypeStyles;
use ui_components::Size;

use crate::theme_and_preferences_bridge::ResolvedKoshTheme;

pub(super) const GUTTER_WIDTH: f32 = 54.0;
pub(super) const HEADER_HEIGHT: f32 = 42.0;
pub(super) const COMPACT_HEADER_HEIGHT: f32 = 28.0;
pub(super) const TRANSPOSED_FIELD_WIDTH: f32 = 210.0;
pub(super) const TRANSPOSED_RECORD_WIDTH: f32 = 176.0;
pub(super) const MAX_PROGRESSIVE_ROWS: usize = 5000;

/// Compute the visible column window `[start..end)` + spacers for uniform fixed-width record columns
/// in transposed view in O(1) time.
pub(crate) fn visible_uniform_col_window(
    total: usize,
    col_w: f32,
    gutter_w: f32,
    scroll_x: f32,
    viewport_w: f32,
) -> (usize, usize, f32, f32) {
    if total == 0 || col_w <= 1.0 {
        return (0, 0, 0.0, 0.0);
    }
    let overscan = 240.0_f32;
    let sx = scroll_x.max(0.0);
    let win_start = (sx - overscan - gutter_w).max(0.0);
    let win_end = (sx + viewport_w.max(400.0) + overscan - gutter_w).max(0.0);

    let vis_start = ((win_start / col_w).floor() as usize).min(total - 1);
    let vis_end = (((win_end / col_w).ceil() as usize) + 1).min(total);
    let left_spacer = vis_start as f32 * col_w;
    let right_spacer = total.saturating_sub(vis_end) as f32 * col_w;
    (vis_start, vis_end, left_spacer, right_spacer)
}

/// Compute the horizontally visible column range `[start..end)` plus exact left/right
/// pixel spacer widths so total row & header width stays identical without building
/// off-screen GPUI column elements on 100+ column tables.
pub(crate) fn visible_col_window(
    col_widths: &[f32],
    scroll_x: f32,
    viewport_w: f32,
) -> (usize, usize, f32, f32) {
    let total = col_widths.len();
    if total == 0 {
        return (0, 0, 0.0, 0.0);
    }
    let overscan = 240.0_f32;
    let sx = scroll_x.max(0.0);
    let win_start = (sx - overscan).max(0.0);
    let win_end = sx + viewport_w.max(400.0) + overscan;

    let mut x = GUTTER_WIDTH;
    let mut vis_start = total;
    let mut vis_end = 0;
    let mut left_spacer = 0.0_f32;
    let mut right_spacer = 0.0_f32;

    for (c, &w) in col_widths.iter().enumerate() {
        let cell_end = x + w;
        if cell_end >= win_start && x <= win_end {
            if vis_start == total {
                vis_start = c;
            }
            vis_end = c + 1;
        } else if cell_end < win_start {
            left_spacer += w;
        } else {
            right_spacer += w;
        }
        x = cell_end;
    }

    if vis_start >= total {
        vis_start = 0;
        vis_end = total.min(1);
        left_spacer = 0.0;
        right_spacer = col_widths.iter().skip(vis_end).sum();
    }
    (vis_start, vis_end, left_spacer, right_spacer)
}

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
    NavigateForeignKeyValues {
        fk: ForeignKeyInfo,
        values: Vec<Value>,
    },
    RefreshRequested,
    PageRequested(i32),
    WhereSubmitted(String),
    LoadMoreRequested,
    TransposedChanged(bool),
    PinSerialChanged(bool),
    ShowColumnTypesChanged(bool),
    OpenTypeStyleConfig,
}

pub fn parse_result_view_mode(raw: &str) -> ResultViewMode {
    match raw.trim().to_ascii_lowercase().as_str() {
        "json" => ResultViewMode::Json,
        "text" => ResultViewMode::Text,
        _ => ResultViewMode::Table,
    }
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
pub(super) struct GridContextMenu {
    pub(super) position: Point<Pixels>,
    pub(super) coord: CellCoord,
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

#[derive(Clone, Debug)]
pub struct GridMetricsConfig {
    pub theme: ResolvedKoshTheme,
    pub row_height: f32,
    pub header_height: f32,
    pub show_null_badges: bool,
    pub pin_serial_column: bool,
    pub show_column_types: bool,
    pub control_size: Size,
    pub type_styles: GridTypeStyles,
    pub default_view_mode: String,
    pub default_transposed: bool,
    pub show_where_bar: bool,
    pub progressive_page_size: usize,
    pub toolbar_label_mode: String,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct NavKeyFlags {
    pub(super) shift: bool,
    pub(super) plain_nav: bool,
    pub(super) mod_or_ctrl: bool,
    pub(super) alt: bool,
}

pub(super) fn sql_literal(val: &Value) -> String {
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

pub(super) fn looks_like_datetime(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 16
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && (bytes[10] == b' ' || bytes[10] == b'T')
        && bytes[13] == b':'
}

pub(super) fn format_ascii_box_table(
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
            .replace(['\n', '\r'], " ")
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

