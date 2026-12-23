use std::collections::HashSet;
use gpui::{Bounds, Corner, Pixels, Point, Size as GpuiSize, point, px};
use database_domain::{
    CellCoord, ColumnMeta, EngineKind, ForeignKeyInfo, Value,
};
use extension_runtime::GridTypeStyles;
use ui_components::Size;

use crate::theme_and_preferences_bridge::{ResolvedKoshTheme, classify_data_type, DataTypeCategory};

pub(super) const GUTTER_WIDTH: f32 = 54.0;
pub(super) const HEADER_HEIGHT: f32 = 42.0;
pub(super) const COMPACT_HEADER_HEIGHT: f32 = 28.0;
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
        explicit: bool,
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
    OpenTableSql,
    PreviewS3Object(String),
    PageRequested(i32),
    TableRequested(super::TableView),
    TableMode(bool),
    WhereSubmitted(String),
    LoadMoreRequested,
    TransposedChanged(bool),
    TransposedMetricsChanged {
        field_width: f32,
        record_width: f32,
        row_height: f32,
    },
    PinSerialChanged(bool),
    PinColumnsChanged(usize),
    ShowColumnTypesChanged(bool),
    TablePresetChanged(String),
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
    pub(super) header_col: Option<usize>,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum WhereSuggestionKind {
    Recent,
    Column,
    Operator,
    Keyword,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WhereSuggestion {
    pub(super) label: String,
    pub(super) detail: String,
    pub(super) insert_text: String,
    pub(super) replace_tail_chars: usize,
    pub(super) kind: WhereSuggestionKind,
    pub(super) data_type: String,
}

pub(crate) fn validate_sql_where_clause(clause: &str) -> Result<(), &'static str> {
    let trimmed = clause.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if database_drivers::split_sql_statements(trimmed).len() != 1 {
        return Err("Enter one filter expression. Run separate statements in the SQL editor.");
    }
    let upper = trimmed.to_ascii_uppercase();
    for bad_prefix in [
        "= ", "!= ", "<> ", "> ", ">= ", "< ", "<= ", "LIKE ", "ILIKE ", "IN ", "AND ", "OR ",
        "=", "!=", "<>",
    ] {
        if upper == bad_prefix.trim() || upper.starts_with(bad_prefix) {
            return Err("WHERE clause cannot start with an operator; begin with a column name (e.g. id = 1) or ORDER BY.");
        }
    }
    Ok(())
}

pub(super) fn build_where_suggestions(
    engine: &EngineKind,
    columns: &[ColumnMeta],
    history: &[String],
    raw_input: &str,
) -> Vec<WhereSuggestion> {
    let mut out = Vec::new();
    let trimmed_end = raw_input.trim_end();
    let has_trailing_space = raw_input.len() > trimmed_end.len();

    if *engine == EngineKind::S3 {
        return history.iter().filter(|prefix| prefix.starts_with(raw_input))
            .take(10)
            .map(|prefix| WhereSuggestion {
                label: prefix.clone(),
                detail: "Recent prefix".into(),
                insert_text: prefix.clone(),
                replace_tail_chars: raw_input.chars().count(),
                kind: WhereSuggestionKind::Recent,
                data_type: String::new(),
            })
            .collect();
    }
    if *engine == EngineKind::MongoDb {
        let trimmed = raw_input.trim();
        if trimmed.is_empty() || trimmed == "{}" {
            for h in history.iter().take(4) {
                out.push(WhereSuggestion {
                    label: h.clone(),
                    detail: "Recent filter".to_string(),
                    insert_text: h.clone(),
                    replace_tail_chars: raw_input.chars().count(),
                    kind: WhereSuggestionKind::Recent,
                    data_type: "JSON".to_string(),
                });
            }
            for col in columns.iter().take(12) {
                out.push(WhereSuggestion {
                    label: format!("{{ \"{}\": ... }}", col.name),
                    detail: col.data_type.clone(),
                    insert_text: format!("{{ \"{}\": \"\" }}", col.name),
                    replace_tail_chars: raw_input.chars().count(),
                    kind: WhereSuggestionKind::Column,
                    data_type: col.data_type.clone(),
                });
            }
            return out;
        }
        let after_colon = trimmed_end.ends_with(':');
        if after_colon {
            for (op, desc) in [
                ("{ \"$eq\":  }", "Equals"),
                ("{ \"$ne\":  }", "Not equals"),
                ("{ \"$gt\":  }", "Greater than"),
                ("{ \"$gte\":  }", "Greater or equal"),
                ("{ \"$lt\":  }", "Less than"),
                ("{ \"$in\": [] }", "In array"),
                ("{ \"$regex\": \"\", \"$options\": \"i\" }", "Regex match"),
                ("{ \"$exists\": true }", "Field exists"),
            ] {
                out.push(WhereSuggestion {
                    label: op.to_string(),
                    detail: desc.to_string(),
                    insert_text: if has_trailing_space {
                        op.to_string()
                    } else {
                        format!(" {op}")
                    },
                    replace_tail_chars: 0,
                    kind: WhereSuggestionKind::Operator,
                    data_type: String::new(),
                });
            }
            return out;
        }
        let tail = raw_input
            .rsplit(['{', ',', ' ', '\t', '"'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        for col in columns {
            if tail.is_empty() || col.name.to_ascii_lowercase().contains(&tail) {
                out.push(WhereSuggestion {
                    label: col.name.clone(),
                    detail: col.data_type.clone(),
                    insert_text: format!("\"{}\": ", col.name),
                    replace_tail_chars: tail.chars().count(),
                    kind: WhereSuggestionKind::Column,
                    data_type: col.data_type.clone(),
                });
                if out.len() >= 14 {
                    break;
                }
            }
        }
        return out;
    }

    // SQL WHERE predicate assistant
    if trimmed_end.is_empty() {
        for h in history.iter().take(4) {
            out.push(WhereSuggestion {
                label: h.clone(),
                detail: "Recent WHERE filter".to_string(),
                insert_text: h.clone(),
                replace_tail_chars: raw_input.chars().count(),
                kind: WhereSuggestionKind::Recent,
                data_type: String::new(),
            });
        }
        for col in columns.iter().take(12) {
            let role = if col.is_primary_key { "PK · " } else { "" };
            out.push(WhereSuggestion {
                label: col.name.clone(),
                detail: format!("{role}{}", col.data_type),
                insert_text: format!("{} ", col.name),
                replace_tail_chars: raw_input.chars().count(),
                kind: WhereSuggestionKind::Column,
                data_type: col.data_type.clone(),
            });
        }
        return out;
    }

    let last_token = trimmed_end
        .rsplit(|c: char| c.is_whitespace() || matches!(c, '(' | ','))
        .next()
        .unwrap_or("");
    let clean_last_ident = last_token.trim_matches(|c| matches!(c, '"' | '`' | '[' | ']'));
    let matched_col = columns
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(clean_last_ident));

    if has_trailing_space {
        if let Some(col) = matched_col {
            let cat = classify_data_type(&col.data_type, None);
            let mut ops: Vec<(&str, &str)> = match cat {
                DataTypeCategory::Boolean => vec![
                    ("= TRUE", "Is true"),
                    ("= FALSE", "Is false"),
                    ("IS NULL", "Is SQL NULL"),
                    ("IS NOT NULL", "Is not NULL"),
                ],
                DataTypeCategory::Numeric | DataTypeCategory::Temporal => vec![
                    ("= ", "Equals"),
                    ("!= ", "Not equal"),
                    ("> ", "Greater than"),
                    (">= ", "Greater or equal"),
                    ("< ", "Less than"),
                    ("<= ", "Less or equal"),
                    ("BETWEEN  AND ", "Range inclusive"),
                    ("IN ()", "Match list"),
                    ("IS NULL", "Is SQL NULL"),
                    ("IS NOT NULL", "Is not NULL"),
                ],
                _ => vec![
                    ("= ''", "Equals text"),
                    ("LIKE '%%'", "Pattern match"),
                    ("ILIKE '%%'", "Case-insensitive match"),
                    ("IN ('')", "Match list"),
                    ("!= ''", "Not equal"),
                    ("IS NULL", "Is SQL NULL"),
                    ("IS NOT NULL", "Is not NULL"),
                ],
            };
            if *engine != EngineKind::PostgreSql {
                ops.retain(|(op, _)| !op.starts_with("ILIKE"));
            }
            for (op, desc) in ops {
                out.push(WhereSuggestion {
                    label: format!("{} {op}", col.name),
                    detail: desc.to_string(),
                    insert_text: format!("{op} "),
                    replace_tail_chars: 0,
                    kind: WhereSuggestionKind::Operator,
                    data_type: col.data_type.clone(),
                });
            }
            return out;
        }

        let upper_last = last_token.to_ascii_uppercase();
        if matches!(
            upper_last.as_str(),
            "LIKE" | "ILIKE" | "=" | "!=" | "<>" | ">" | ">=" | "<" | "<=" | "IN"
        ) {
            let val_hints: Vec<(&str, &str)> = match upper_last.as_str() {
                "LIKE" | "ILIKE" => vec![
                    ("'%'", "Pattern wildcard"),
                    ("'%text%'", "Contains text"),
                ],
                "IN" => vec![("(1, 2)", "Numeric IN list"), ("('a', 'b')", "Text IN list")],
                _ => vec![("''", "String literal"), ("0", "Numeric literal"), ("TRUE", "Boolean literal")],
            };
            for (ins, desc) in val_hints {
                out.push(WhereSuggestion {
                    label: ins.to_string(),
                    detail: desc.to_string(),
                    insert_text: format!("{ins} "),
                    replace_tail_chars: 0,
                    kind: WhereSuggestionKind::Operator,
                    data_type: String::new(),
                });
            }
            return out;
        }
        let expects_column = matches!(upper_last.as_str(), "AND" | "OR" | "NOT" | "WHERE" | "(");
        if !expects_column {
            for (kw, desc) in [
                ("AND ", "Logical AND predicate"),
                ("OR ", "Logical OR predicate"),
                ("ORDER BY ", "Sort server query results"),
            ] {
                out.push(WhereSuggestion {
                    label: kw.trim().to_string(),
                    detail: desc.to_string(),
                    insert_text: kw.to_string(),
                    replace_tail_chars: 0,
                    kind: WhereSuggestionKind::Keyword,
                    data_type: String::new(),
                });
            }
            for col in columns.iter().take(6) {
                out.push(WhereSuggestion {
                    label: format!("AND {}", col.name),
                    detail: col.data_type.clone(),
                    insert_text: format!("AND {} ", col.name),
                    replace_tail_chars: 0,
                    kind: WhereSuggestionKind::Column,
                    data_type: col.data_type.clone(),
                });
            }
            return out;
        }
    }

    let needle = if has_trailing_space {
        String::new()
    } else {
        clean_last_ident.to_ascii_lowercase()
    };
    let replace_len = if has_trailing_space {
        0
    } else {
        last_token.chars().count()
    };

    for h in history {
        if !needle.is_empty() && h.to_ascii_lowercase().contains(&needle) {
            out.push(WhereSuggestion {
                label: h.clone(),
                detail: "Recent WHERE".to_string(),
                insert_text: h.clone(),
                replace_tail_chars: raw_input.chars().count(),
                kind: WhereSuggestionKind::Recent,
                data_type: String::new(),
            });
            if out.len() >= 3 {
                break;
            }
        }
    }

    let mut ranked: Vec<(i32, &ColumnMeta)> = columns
        .iter()
        .filter_map(|col| {
            let lower = col.name.to_ascii_lowercase();
            if needle.is_empty() {
                Some((0, col))
            } else if lower.starts_with(&needle) {
                Some((2, col))
            } else if lower.contains(&needle) {
                Some((1, col))
            } else {
                None
            }
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.name.cmp(&b.1.name)));

    for (_, col) in ranked.into_iter().take(12) {
        let role = if col.is_primary_key { "PK · " } else { "" };
        out.push(WhereSuggestion {
            label: col.name.clone(),
            detail: format!("{role}{}", col.data_type),
            insert_text: format!("{} ", col.name),
            replace_tail_chars: replace_len,
            kind: WhereSuggestionKind::Column,
            data_type: col.data_type.clone(),
        });
    }

    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectionAggregateSummary {
    pub total_cells: usize,
    pub non_null_cells: usize,
    pub distinct_values: usize,
    pub numeric_count: usize,
    pub sum: f64,
    pub avg: f64,
    pub min: f64,
    pub max: f64,
    pub sampled: bool,
}

impl SelectionAggregateSummary {
    pub fn from_values<'a>(iter: impl Iterator<Item = &'a Value>, total_cells: usize) -> Option<Self> {
        if total_cells == 0 {
            return None;
        }
        const SAMPLE_CAP: usize = 5000;
        let mut non_null_cells = 0usize;
        let mut distinct: HashSet<String> = HashSet::new();
        let mut numeric_count = 0usize;
        let mut sum = 0.0_f64;
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        let mut sampled = total_cells > SAMPLE_CAP;

        for (seen, val) in iter.enumerate() {
            if seen >= SAMPLE_CAP {
                sampled = true;
                break;
            }
            if !val.is_null() {
                non_null_cells += 1;
                if distinct.len() < 1000 {
                    distinct.insert(val.display_inline(96));
                }
                let num = match val {
                    Value::I64(n) => Some(*n as f64),
                    Value::F64(f) if f.is_finite() => Some(*f),
                    Value::Decimal(s) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
                    _ => None,
                };
                if let Some(n) = num {
                    numeric_count += 1;
                    sum += n;
                    min = min.min(n);
                    max = max.max(n);
                }
            }
        }

        let avg = if numeric_count > 0 {
            sum / numeric_count as f64
        } else {
            0.0
        };
        Some(Self {
            total_cells,
            non_null_cells,
            distinct_values: distinct.len(),
            numeric_count,
            sum,
            avg,
            min: if numeric_count > 0 { min } else { 0.0 },
            max: if numeric_count > 0 { max } else { 0.0 },
            sampled,
        })
    }

    pub fn format_compact(&self) -> String {
        if self.total_cells <= 1 {
            return String::new();
        }
        let label = if self.sampled { "Sample of" } else { "Sel" };
        if self.numeric_count > 0 {
            let sum_s = format_compact_num(self.sum);
            let avg_s = format_compact_num(self.avg);
            format!("{label} {} · Σ {sum_s} · μ {avg_s}", self.total_cells)
        } else {
            format!(
                "{label} {} · {} non-null · {} distinct",
                self.total_cells, self.non_null_cells, self.distinct_values
            )
        }
    }

    pub fn format_tooltip(&self) -> String {
        let mut lines = vec![
            format!("Selected cells: {}", self.total_cells),
            format!("Non-null values: {}", self.non_null_cells),
            format!(
                "Distinct values: {}{}",
                self.distinct_values,
                if self.distinct_values >= 1000 { "+" } else { "" }
            ),
        ];
        if self.numeric_count > 0 {
            lines.push(format!("Numeric count: {}", self.numeric_count));
            lines.push(format!("Sum: {}", format_compact_num(self.sum)));
            lines.push(format!("Average: {}", format_compact_num(self.avg)));
            lines.push(format!(
                "Range: {} .. {}",
                format_compact_num(self.min),
                format_compact_num(self.max)
            ));
        }
        if self.sampled {
            lines.push("(Computed over first 5,000 selected cells for speed)".to_string());
        }
        lines.join("\n")
    }
}

fn format_compact_num(n: f64) -> String {
    if (n - n.round()).abs() < 1e-6 && n.abs() < 1e14 {
        format!("{:.0}", n.round())
    } else {
        let s = format!("{n:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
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
    pub table_preset: String,
    pub grid_lines_mode: String,
    pub zebra_striping: bool,
    pub null_display: String,
    pub bool_style: String,
    pub active_cell_outline: bool,
    pub pinned_data_cols: usize,
    pub transposed_field_width: f32,
    pub transposed_record_width: f32,
    pub transposed_row_height: f32,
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

#[cfg(test)]
mod where_validation_tests {
    use super::validate_sql_where_clause;

    #[test]
    fn rejects_leading_operator_fragments_while_allowing_valid_clauses() {
        assert!(validate_sql_where_clause("").is_ok());
        assert!(validate_sql_where_clause("id = 52").is_ok());
        assert!(validate_sql_where_clause("name = 'a;b';").is_ok());
        assert!(validate_sql_where_clause("id = 1; SELECT 2").is_err());
        assert!(validate_sql_where_clause("ORDER BY id DESC").is_ok());
        assert!(validate_sql_where_clause("= 52").is_err());
        assert!(validate_sql_where_clause("LIKE '%rating%'").is_err());
        assert!(validate_sql_where_clause("AND id = 1").is_err());
    }
}

