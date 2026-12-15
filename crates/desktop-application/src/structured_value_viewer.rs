use gpui::{
    Hsla, InteractiveElement as _, IntoElement, ParentElement as _, SharedString, Styled as _, div,
    prelude::FluentBuilder as _,
};
use std::collections::HashSet;
use ui_components::{Icon, IconName};

use crate::theme_and_preferences_bridge::ResolvedKoshTheme;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TokenKind {
    Plain,
    Key,
    Keyword,
    StringLit,
    NumberLit,
    BoolOrNull,
    Punct,
    TagOrType,
    Comment,
}

#[derive(Clone, Debug)]
pub struct StyledSpan {
    pub text: String,
    pub kind: TokenKind,
}

#[derive(Clone, Debug)]
pub struct FoldLine {
    pub line_number: usize,
    pub indent: usize,
    /// Path identifier when this line opens a collapsible nested scope (`None` if non-foldable).
    pub scope_id: Option<String>,
    /// True when this scope currently hides its inner child lines.
    pub is_collapsed: bool,
    /// Preview badge rendered at the end of a collapsed opening line (e.g. `4 keys }`, `12 lines`).
    pub collapsed_summary: Option<String>,
    pub spans: Vec<StyledSpan>,
}

impl FoldLine {
    /// Check case-insensitively whether the combined line text or summary matches `needle`.
    pub fn matches_filter(&self, needle: &str) -> bool {
        if needle.trim().is_empty() {
            return true;
        }
        let combined: String = self.spans.iter().map(|s| s.text.as_str()).collect();
        ui_components::command_palette::fuzzy_matches(needle, &combined)
            || self
                .collapsed_summary
                .as_deref()
                .is_some_and(|s| ui_components::command_palette::fuzzy_matches(needle, s))
    }
}

/// Detect display syntax language from text heuristics or extension hints.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextSyntaxKind {
    Json,
    Sql,
    XmlHtml,
    KeyValueOrYaml,
    CodeBlock,
}

impl TextSyntaxKind {
    pub fn detect(text: &str, hint: Option<&str>) -> Self {
        if let Some(h) = hint {
            match h.to_ascii_lowercase().as_str() {
                "json" | "jsonc" | "bson" | "mongodb" => return Self::Json,
                "sql" | "postgresql" | "postgres" | "mysql" | "sqlite" | "mssql" | "duckdb"
                | "clickhouse" | "ddl" => return Self::Sql,
                "xml" | "html" | "svg" => return Self::XmlHtml,
                "yaml" | "yml" | "toml" | "ini" => return Self::KeyValueOrYaml,
                _ => {}
            }
        }
        let trimmed = text.trim_start();
        if (trimmed.starts_with('{') && trimmed.contains(':'))
            || (trimmed.starts_with('[') && (trimmed.contains('{') || trimmed.contains('"')))
        {
            return Self::Json;
        }
        if trimmed.starts_with('<') && trimmed.contains('>') {
            return Self::XmlHtml;
        }
        let upper = trimmed
            .chars()
            .take(64)
            .collect::<String>()
            .to_ascii_uppercase();
        if ["SELECT ", "INSERT ", "UPDATE ", "DELETE ", "CREATE ", "WITH ", "EXPLAIN "]
            .iter()
            .any(|kw| upper.starts_with(kw))
        {
            return Self::Sql;
        }
        if trimmed.contains('{') && trimmed.contains('}') {
            return Self::CodeBlock;
        }
        Self::KeyValueOrYaml
    }
}

/// Build interactive, collapsible, syntax-highlighted display lines from any `serde_json::Value`.
pub fn build_json_tree_lines(
    root: &serde_json::Value,
    collapsed: &HashSet<String>,
) -> (Vec<FoldLine>, Vec<String>) {
    let mut lines = Vec::new();
    let mut all_scopes = Vec::new();
    emit_json_node(
        None,
        root,
        0,
        "root",
        false,
        collapsed,
        &mut lines,
        &mut all_scopes,
    );
    (lines, all_scopes)
}

#[allow(clippy::too_many_arguments)]
fn emit_json_node(
    key: Option<&str>,
    val: &serde_json::Value,
    indent: usize,
    path: &str,
    trailing_comma: bool,
    collapsed: &HashSet<String>,
    lines: &mut Vec<FoldLine>,
    all_scopes: &mut Vec<String>,
) {
    let comma = if trailing_comma { "," } else { "" };
    let push_key_prefix = |spans: &mut Vec<StyledSpan>| {
        if let Some(k) = key {
            spans.push(StyledSpan {
                text: format!("\"{k}\""),
                kind: TokenKind::Key,
            });
            spans.push(StyledSpan {
                text: ": ".to_string(),
                kind: TokenKind::Punct,
            });
        }
    };

    match val {
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                let mut spans = Vec::new();
                push_key_prefix(&mut spans);
                spans.push(StyledSpan {
                    text: format!("{{}}{comma}"),
                    kind: TokenKind::Punct,
                });
                lines.push(FoldLine {
                    line_number: lines.len() + 1,
                    indent,
                    scope_id: None,
                    is_collapsed: false,
                    collapsed_summary: None,
                    spans,
                });
                return;
            }
            let scope_id = path.to_string();
            all_scopes.push(scope_id.clone());
            let is_col = collapsed.contains(&scope_id);

            let mut open_spans = Vec::new();
            push_key_prefix(&mut open_spans);
            open_spans.push(StyledSpan {
                text: if is_col {
                    format!("{{ ... }}{comma}")
                } else {
                    "{".to_string()
                },
                kind: TokenKind::Punct,
            });
            lines.push(FoldLine {
                line_number: lines.len() + 1,
                indent,
                scope_id: Some(scope_id),
                is_collapsed: is_col,
                collapsed_summary: if is_col {
                    Some(format!("{} key(s)", map.len()))
                } else {
                    None
                },
                spans: open_spans,
            });

            if !is_col {
                let total = map.len();
                for (ix, (k, child)) in map.iter().enumerate() {
                    let child_path = format!("{path}.{k}");
                    emit_json_node(
                        Some(k),
                        child,
                        indent + 1,
                        &child_path,
                        ix + 1 < total,
                        collapsed,
                        lines,
                        all_scopes,
                    );
                }
                lines.push(FoldLine {
                    line_number: lines.len() + 1,
                    indent,
                    scope_id: None,
                    is_collapsed: false,
                    collapsed_summary: None,
                    spans: vec![StyledSpan {
                        text: format!("}}{comma}"),
                        kind: TokenKind::Punct,
                    }],
                });
            }
        }
        serde_json::Value::Array(arr) => {
            if arr.is_empty() {
                let mut spans = Vec::new();
                push_key_prefix(&mut spans);
                spans.push(StyledSpan {
                    text: format!("[]{comma}"),
                    kind: TokenKind::Punct,
                });
                lines.push(FoldLine {
                    line_number: lines.len() + 1,
                    indent,
                    scope_id: None,
                    is_collapsed: false,
                    collapsed_summary: None,
                    spans,
                });
                return;
            }
            let scope_id = path.to_string();
            all_scopes.push(scope_id.clone());
            let is_col = collapsed.contains(&scope_id);

            let mut open_spans = Vec::new();
            push_key_prefix(&mut open_spans);
            open_spans.push(StyledSpan {
                text: if is_col {
                    format!("[ ... ]{comma}")
                } else {
                    "[".to_string()
                },
                kind: TokenKind::Punct,
            });
            lines.push(FoldLine {
                line_number: lines.len() + 1,
                indent,
                scope_id: Some(scope_id),
                is_collapsed: is_col,
                collapsed_summary: if is_col {
                    Some(format!("{} item(s)", arr.len()))
                } else {
                    None
                },
                spans: open_spans,
            });

            if !is_col {
                let total = arr.len();
                for (ix, child) in arr.iter().enumerate() {
                    let child_path = format!("{path}[{ix}]");
                    emit_json_node(
                        None,
                        child,
                        indent + 1,
                        &child_path,
                        ix + 1 < total,
                        collapsed,
                        lines,
                        all_scopes,
                    );
                }
                lines.push(FoldLine {
                    line_number: lines.len() + 1,
                    indent,
                    scope_id: None,
                    is_collapsed: false,
                    collapsed_summary: None,
                    spans: vec![StyledSpan {
                        text: format!("]{comma}"),
                        kind: TokenKind::Punct,
                    }],
                });
            }
        }
        other => {
            let mut spans = Vec::new();
            push_key_prefix(&mut spans);
            let (text, kind) = match other {
                serde_json::Value::Null => ("null".to_string(), TokenKind::BoolOrNull),
                serde_json::Value::Bool(b) => (b.to_string(), TokenKind::BoolOrNull),
                serde_json::Value::Number(n) => (n.to_string(), TokenKind::NumberLit),
                serde_json::Value::String(s) => (
                    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\"")),
                    TokenKind::StringLit,
                ),
                _ => (String::new(), TokenKind::Plain),
            };
            spans.push(StyledSpan { text, kind });
            if trailing_comma {
                spans.push(StyledSpan {
                    text: ",".to_string(),
                    kind: TokenKind::Punct,
                });
            }
            lines.push(FoldLine {
                line_number: lines.len() + 1,
                indent,
                scope_id: None,
                is_collapsed: false,
                collapsed_summary: None,
                spans,
            });
        }
    }
}

/// Build collapsible syntax-highlighted lines for arbitrary source text (JSON, SQL, XML, YAML, scripts).
pub fn build_syntax_folded_lines(
    text: &str,
    hint: Option<&str>,
    collapsed: &HashSet<String>,
) -> (Vec<FoldLine>, Vec<String>) {
    let syntax = TextSyntaxKind::detect(text, hint);
    if syntax == TextSyntaxKind::Json
        && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text)
    {
        return build_json_tree_lines(&parsed, collapsed);
    }

    let raw_lines: Vec<&str> = text.lines().collect();
    if raw_lines.is_empty() {
        return (Vec::new(), Vec::new());
    }

    // Match brace/paren scopes and indentation-based blocks across arbitrary languages
    let total = raw_lines.len();
    let mut scopes: Vec<(usize, usize, String)> = Vec::new();
    let mut brace_stack: Vec<(usize, char)> = Vec::new();
    for (idx, line) in raw_lines.iter().enumerate() {
        for ch in line.chars() {
            if ch == '{' || ch == '(' {
                brace_stack.push((idx, ch));
            } else if ch == '}' || ch == ')' {
                let want = if ch == '}' { '{' } else { '(' };
                if let Some(pos) = brace_stack.iter().rposition(|(_, c)| *c == want) {
                    let (start, _) = brace_stack.remove(pos);
                    if idx > start {
                        scopes.push((start, idx, format!("blk:{start}")));
                    }
                }
            }
        }
    }
    // Also detect indentation scopes (e.g., YAML / Execution Plan / Markdown sections) when braces aren't dominant
    if scopes.is_empty() {
        let indents: Vec<usize> = raw_lines
            .iter()
            .map(|l| l.chars().take_while(|c| c.is_whitespace()).count())
            .collect();
        for start in 0..total {
            if raw_lines[start].trim().is_empty() {
                continue;
            }
            let base = indents[start];
            let mut end = start;
            for j in (start + 1)..total {
                if raw_lines[j].trim().is_empty() {
                    continue;
                }
                if indents[j] > base {
                    end = j;
                } else {
                    break;
                }
            }
            if end > start {
                scopes.push((start, end, format!("ind:{start}")));
            }
        }
    }

    let mut scope_by_start: std::collections::HashMap<usize, (usize, String)> =
        std::collections::HashMap::new();
    let mut all_scopes = Vec::new();
    for (s, e, id) in scopes {
        scope_by_start.entry(s).or_insert_with(|| {
            all_scopes.push(id.clone());
            (e, id)
        });
    }

    let mut out = Vec::with_capacity(total);
    let mut i = 0;
    while i < total {
        let raw = raw_lines[i];
        let trimmed = raw.trim_start();
        let leading_spaces = raw.len().saturating_sub(trimmed.len());
        let indent = leading_spaces / 2;
        let spans = highlight_line_tokens(trimmed, syntax);

        if let Some((end_idx, scope_id)) = scope_by_start.get(&i) {
            let is_col = collapsed.contains(scope_id);
            let span_lines = end_idx.saturating_sub(i);
            out.push(FoldLine {
                line_number: i + 1,
                indent,
                scope_id: Some(scope_id.clone()),
                is_collapsed: is_col,
                collapsed_summary: if is_col {
                    Some(format!("{span_lines} hidden line(s)"))
                } else {
                    None
                },
                spans,
            });
            if is_col {
                i = *end_idx + 1;
                continue;
            }
        } else {
            out.push(FoldLine {
                line_number: i + 1,
                indent,
                scope_id: None,
                is_collapsed: false,
                collapsed_summary: None,
                spans,
            });
        }
        i += 1;
    }

    (out, all_scopes)
}

/// Lightweight deterministic syntax tokenizer for SQL, JSON, XML/HTML, YAML/INI, and Rhai/script text.
pub fn highlight_line_tokens(line: &str, syntax: TextSyntaxKind) -> Vec<StyledSpan> {
    let trimmed = line.trim_start();
    if (syntax == TextSyntaxKind::Sql && trimmed.starts_with("--"))
        || (syntax != TextSyntaxKind::XmlHtml && trimmed.starts_with("//"))
        || (syntax == TextSyntaxKind::KeyValueOrYaml && trimmed.starts_with('#'))
    {
        return vec![StyledSpan {
            text: line.to_string(),
            kind: TokenKind::Comment,
        }];
    }

    let mut spans = Vec::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    let n = chars.len();

    while i < n {
        let ch = chars[i];
        if ch.is_whitespace() {
            let start = i;
            while i < n && chars[i].is_whitespace() {
                i += 1;
            }
            spans.push(StyledSpan {
                text: chars[start..i].iter().collect(),
                kind: TokenKind::Plain,
            });
            continue;
        }

        if ch == '\'' || ch == '"' || ch == '`' {
            let quote = ch;
            let start = i;
            i += 1;
            while i < n {
                if chars[i] == '\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            // Check whether JSON/object key (followed by whitespace + `:`)
            let mut look = i;
            while look < n && chars[look].is_whitespace() {
                look += 1;
            }
            let kind = if quote == '"' && look < n && chars[look] == ':' {
                TokenKind::Key
            } else {
                TokenKind::StringLit
            };
            spans.push(StyledSpan {
                text: chars[start..i].iter().collect(),
                kind,
            });
            continue;
        }

        if ch == '-' && i + 1 < n && chars[i + 1] == '-' && syntax == TextSyntaxKind::Sql {
            spans.push(StyledSpan {
                text: chars[i..n].iter().collect(),
                kind: TokenKind::Comment,
            });
            break;
        }

        if syntax == TextSyntaxKind::XmlHtml && ch == '<' {
            let start = i;
            while i < n && chars[i] != '>' {
                i += 1;
            }
            if i < n {
                i += 1;
            }
            spans.push(StyledSpan {
                text: chars[start..i].iter().collect(),
                kind: TokenKind::TagOrType,
            });
            continue;
        }

        if ch.is_ascii_digit()
            || (ch == '-' && i + 1 < n && chars[i + 1].is_ascii_digit())
        {
            let start = i;
            i += 1;
            while i < n && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_') {
                i += 1;
            }
            spans.push(StyledSpan {
                text: chars[start..i].iter().collect(),
                kind: TokenKind::NumberLit,
            });
            continue;
        }

        if ch.is_ascii_alphabetic() || ch == '_' {
            let start = i;
            while i < n && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '.') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let upper = word.to_ascii_uppercase();
            let mut look = i;
            while look < n && chars[look].is_whitespace() {
                look += 1;
            }

            let kind = if matches!(upper.as_str(), "TRUE" | "FALSE" | "NULL" | "NONE") {
                TokenKind::BoolOrNull
            } else if syntax == TextSyntaxKind::KeyValueOrYaml && look < n && (chars[look] == ':' || chars[look] == '=') {
                TokenKind::Key
            } else if matches!(
                upper.as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "INSERT"
                    | "INTO"
                    | "VALUES"
                    | "UPDATE"
                    | "SET"
                    | "DELETE"
                    | "CREATE"
                    | "ALTER"
                    | "DROP"
                    | "TABLE"
                    | "VIEW"
                    | "INDEX"
                    | "PRIMARY"
                    | "KEY"
                    | "FOREIGN"
                    | "REFERENCES"
                    | "JOIN"
                    | "LEFT"
                    | "RIGHT"
                    | "INNER"
                    | "ON"
                    | "AND"
                    | "OR"
                    | "NOT"
                    | "IN"
                    | "AS"
                    | "ORDER"
                    | "BY"
                    | "GROUP"
                    | "HAVING"
                    | "LIMIT"
                    | "OFFSET"
                    | "RETURNING"
                    | "WITH"
                    | "EXPLAIN"
                    | "ANALYZE"
                    | "BEGIN"
                    | "COMMIT"
                    | "ROLLBACK"
                    | "CASE"
                    | "WHEN"
                    | "THEN"
                    | "ELSE"
                    | "END"
                    | "FN"
                    | "LET"
                    | "IF"
                    | "FOR"
                    | "RETURN"
            ) {
                TokenKind::Keyword
            } else if matches!(
                upper.as_str(),
                "INT"
                    | "INTEGER"
                    | "BIGINT"
                    | "TEXT"
                    | "VARCHAR"
                    | "BOOLEAN"
                    | "BOOL"
                    | "TIMESTAMP"
                    | "TIMESTAMPTZ"
                    | "DATE"
                    | "JSON"
                    | "JSONB"
                    | "UUID"
                    | "FLOAT"
                    | "DOUBLE"
                    | "REAL"
                    | "NUMERIC"
                    | "DECIMAL"
                    | "BLOB"
            ) {
                TokenKind::TagOrType
            } else {
                TokenKind::Plain
            };
            spans.push(StyledSpan { text: word, kind });
            continue;
        }

        let start = i;
        while i < n
            && !chars[i].is_whitespace()
            && !chars[i].is_ascii_alphanumeric()
            && !matches!(chars[i], '\'' | '"' | '`' | '_')
        {
            if syntax == TextSyntaxKind::XmlHtml && chars[i] == '<' {
                break;
            }
            i += 1;
        }
        spans.push(StyledSpan {
            text: chars[start..i].iter().collect(),
            kind: TokenKind::Punct,
        });
    }

    spans
}

pub fn token_color(kind: TokenKind, theme: &ResolvedKoshTheme) -> Hsla {
    match kind {
        TokenKind::Plain => theme.text_primary,
        TokenKind::Key => theme.accent,
        TokenKind::Keyword => theme.selection_border,
        TokenKind::StringLit => theme.success,
        TokenKind::NumberLit => theme.warning,
        TokenKind::BoolOrNull => theme.danger,
        TokenKind::Punct => theme.text_muted,
        TokenKind::TagOrType => theme.accent,
        TokenKind::Comment => theme.text_muted,
    }
}

/// Render a single `FoldLine` with line number, interactive fold chevron icon, and highlighted spans.
/// Supports both horizontal non-wrapping scroll (`wrap_lines = false`) and wrapped multi-line display.
#[allow(clippy::too_many_arguments)]
pub fn render_fold_line_row_opts(
    line: &FoldLine,
    row_id: usize,
    theme: &ResolvedKoshTheme,
    mono_font: SharedString,
    mono_size: gpui::Pixels,
    badge_radius: gpui::Pixels,
    wrap_lines: bool,
    on_toggle_scope: impl Fn(String, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let scope_opt = line.scope_id.clone();
    let is_collapsed = line.is_collapsed;
    let indent_px = (line.indent as f32) * 16.0;
    let line_num_size = gpui::px((f32::from(mono_size) - 1.5).max(10.0));

    let code_spans = line.spans.iter().map(|sp| {
        div()
            .text_size(mono_size)
            .font_family(mono_font.clone())
            .text_color(token_color(sp.kind, theme))
            .when(!wrap_lines, |s| s.flex_none().whitespace_nowrap())
            .child(sp.text.clone())
    });

    div()
        .id(("fold-line", row_id))
        .when(wrap_lines, |d| d.w_full().min_h(gpui::px(22.0)).py_0p5())
        .when(!wrap_lines, |d| d.min_w_full().flex_shrink_0().h(gpui::px(22.0)))
        .px_2()
        .flex()
        .map(|d| if wrap_lines { d.items_start() } else { d.items_center() })
        .gap_1p5()
        .hover(|s| s.bg(theme.bg_surface))
        .child(
            div()
                .w(gpui::px(38.0))
                .flex_shrink_0()
                .text_right()
                .text_size(line_num_size)
                .font_family(mono_font.clone())
                .text_color(theme.text_muted)
                .child(line.line_number.to_string()),
        )
        .child(
            div()
                .id(("fold-btn", row_id))
                .w(gpui::px(16.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .text_color(if scope_opt.is_some() {
                    theme.accent
                } else {
                    theme.text_muted
                })
                .when_some(scope_opt, |d, sid| {
                    d.cursor_pointer()
                        .on_mouse_down(gpui::MouseButton::Left, move |_, win, cx| {
                            cx.stop_propagation();
                            on_toggle_scope(sid.clone(), win, cx);
                        })
                        .child(
                            Icon::new(if is_collapsed {
                                IconName::ChevronRight
                            } else {
                                IconName::ChevronDown
                            })
                            .size(gpui::px(12.0)),
                        )
                }),
        )
        .child(div().w(gpui::px(indent_px)).flex_shrink_0())
        .map(|row| {
            let summary_badge = line.collapsed_summary.as_ref().map(|summary| {
                div()
                    .ml_2()
                    .px_1p5()
                    .flex_none()
                    .whitespace_nowrap()
                    .rounded(badge_radius)
                    .bg(theme.accent_muted)
                    .text_size(line_num_size)
                    .text_color(theme.selection_border)
                    .child(summary.clone())
            });
            if wrap_lines {
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .children(code_spans)
                        .when_some(summary_badge, |d, b| d.child(b)),
                )
            } else {
                row.children(code_spans)
                    .when_some(summary_badge, |d, b| d.child(b))
            }
        })
}

/// Render a single `FoldLine` with horizontal scrollability by default.
pub fn render_fold_line_row(
    line: &FoldLine,
    row_id: usize,
    theme: &ResolvedKoshTheme,
    mono_font: SharedString,
    mono_size: gpui::Pixels,
    badge_radius: gpui::Pixels,
    on_toggle_scope: impl Fn(String, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    render_fold_line_row_opts(
        line,
        row_id,
        theme,
        mono_font,
        mono_size,
        badge_radius,
        false,
        on_toggle_scope,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_scope_fold_and_expand_all() {
        let sample = serde_json::json!([
            {"id": 1, "meta": {"role": "admin", "active": true}},
            {"id": 2, "meta": {"role": "viewer", "active": false}}
        ]);
        let (expanded, scopes) = build_json_tree_lines(&sample, &HashSet::new());
        assert!(scopes.len() >= 5);
        assert!(expanded.len() > 10);

        let mut collapsed = HashSet::new();
        collapsed.insert("root[0].meta".to_string());
        let (partial, _) = build_json_tree_lines(&sample, &collapsed);
        assert!(partial.len() < expanded.len());

        let collapse_all: HashSet<String> = scopes.into_iter().collect();
        let (min_lines, _) = build_json_tree_lines(&sample, &collapse_all);
        assert_eq!(min_lines.len(), 1);
        assert_eq!(min_lines[0].collapsed_summary.as_deref(), Some("2 item(s)"));
    }

    #[test]
    fn sql_and_xml_highlighting_and_scope_folding_work() {
        let sql = "SELECT id, 'ok' FROM users WHERE active = TRUE;\n-- comment";
        let (lines, _) = build_syntax_folded_lines(sql, Some("sql"), &HashSet::new());
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].spans[0].kind, TokenKind::Keyword);
        assert_eq!(lines[1].spans[0].kind, TokenKind::Comment);

        let code = "fn test() {\n  let x = 42;\n}";
        let mut collapsed = HashSet::new();
        collapsed.insert("blk:0".to_string());
        let (c_lines, c_scopes) = build_syntax_folded_lines(code, Some("rhai"), &collapsed);
        assert_eq!(c_scopes, vec!["blk:0".to_string()]);
        assert_eq!(c_lines.len(), 1);
    }
}
