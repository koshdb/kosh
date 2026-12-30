use sqlparser::dialect::{
    ClickHouseDialect, DuckDbDialect, GenericDialect, MsSqlDialect, MySqlDialect,
    PostgreSqlDialect, SQLiteDialect,
};
use sqlparser::parser::Parser;
use std::collections::HashMap;

use crate::catalog::CatalogSnapshot;
use crate::engine::{EngineKind, QueryLanguage};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionKind {
    Keyword,
    Function,
    Table,
    View,
    Column,
    Routine,
    Snippet,
    Command,
}

#[derive(Debug, Clone)]
pub struct SuggestionItem {
    pub label: String,
    pub insert_text: String,
    pub detail: String,
    pub documentation: Option<String>,
    pub kind: SuggestionKind,
    pub score: i32,
}

#[derive(Debug, Clone)]
pub struct SqlDiagnostic {
    pub valid: bool,
    pub summary: String,
}

/// Clean, clause-aware SQL formatter that uppercase-normalizes SQL keywords
/// and inserts structured line breaks outside string literals and comments.
pub fn format_sql_pretty(sql: &str) -> String {
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Ok(pretty) = serde_json::to_string_pretty(&val)
    {
        return pretty;
    }

    const BREAK_BEFORE: &[&str] = &[
        "SELECT",
        "FROM",
        "WHERE",
        "LEFT JOIN",
        "RIGHT JOIN",
        "INNER JOIN",
        "FULL JOIN",
        "CROSS JOIN",
        "JOIN",
        "ON",
        "GROUP BY",
        "HAVING",
        "ORDER BY",
        "LIMIT",
        "OFFSET",
        "UNION ALL",
        "UNION",
        "VALUES",
        "SET",
        "RETURNING",
    ];
    const UPPER_KW: &[&str] = &[
        "SELECT", "DISTINCT", "FROM", "WHERE", "AND", "OR", "NOT", "IN", "IS", "NULL", "AS",
        "LEFT", "RIGHT", "INNER", "OUTER", "FULL", "CROSS", "JOIN", "ON", "GROUP", "BY",
        "HAVING", "ORDER", "ASC", "DESC", "LIMIT", "OFFSET", "UNION", "ALL", "INSERT", "INTO",
        "VALUES", "UPDATE", "SET", "DELETE", "CREATE", "TABLE", "VIEW", "INDEX", "IF", "EXISTS",
        "PRIMARY", "KEY", "REFERENCES", "FOREIGN", "RETURNING", "CASE", "WHEN", "THEN", "ELSE",
        "END", "WITH", "EXPLAIN", "ANALYZE",
    ];

    let mut out = String::with_capacity(trimmed.len() + 32);
    let chars: Vec<char> = trimmed.chars().collect();
    let mut i = 0;
    let mut in_sq = false;
    let mut in_dq = false;
    let mut in_line_comment = false;

    while i < chars.len() {
        let ch = chars[i];
        if in_line_comment {
            out.push(ch);
            if ch == '\n' {
                in_line_comment = false;
            }
            i += 1;
            continue;
        }
        if !in_sq && !in_dq && ch == '-' && chars.get(i + 1) == Some(&'-') {
            in_line_comment = true;
            out.push('-');
            out.push('-');
            i += 2;
            continue;
        }
        if ch == '\'' && !in_dq {
            in_sq = !in_sq;
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == '"' && !in_sq {
            in_dq = !in_dq;
            out.push(ch);
            i += 1;
            continue;
        }
        if in_sq || in_dq {
            out.push(ch);
            i += 1;
            continue;
        }

        if ch.is_whitespace() {
            if !out.ends_with([' ', '\n']) {
                out.push(' ');
            }
            i += 1;
            continue;
        }

        if ch == ',' {
            out.push_str(",\n    ");
            i += 1;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            continue;
        }

        if ch == ';' {
            out.push_str(";\n\n");
            i += 1;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            continue;
        }

        if ch.is_ascii_alphabetic() || ch == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let upper = word.to_ascii_uppercase();

            // Peek for 2-word clause like GROUP BY, ORDER BY, LEFT JOIN, UNION ALL
            let mut j = i;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            let mut j2 = j;
            while j2 < chars.len() && (chars[j2].is_ascii_alphanumeric() || chars[j2] == '_') {
                j2 += 1;
            }
            let next_upper: String = chars[j..j2].iter().collect::<String>().to_ascii_uppercase();
            let two_word = format!("{upper} {next_upper}");

            if !next_upper.is_empty() && BREAK_BEFORE.contains(&two_word.as_str()) {
                let trim_len = out.trim_end().len();
                out.truncate(trim_len);
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(&two_word);
                i = j2;
                continue;
            }

            if BREAK_BEFORE.contains(&upper.as_str()) {
                let trim_len = out.trim_end().len();
                out.truncate(trim_len);
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                if upper == "ON" {
                    out.push_str("    ON");
                } else {
                    out.push_str(&upper);
                }
                continue;
            }

            if UPPER_KW.contains(&upper.as_str()) {
                if matches!(upper.as_str(), "AND" | "OR") && !out.ends_with('\n') {
                    let trim_len = out.trim_end().len();
                    out.truncate(trim_len);
                    out.push_str("\n    ");
                }
                out.push_str(&upper);
            } else {
                out.push_str(&word);
            }
            continue;
        }

        out.push(ch);
        i += 1;
    }

    out.trim().to_string()
}

pub fn validate_query_syntax(engine: &EngineKind, query: &str) -> SqlDiagnostic {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return SqlDiagnostic {
            valid: true,
            summary: "Ready".to_string(),
        };
    }

    match engine.query_language() {
        QueryLanguage::MongoJson => {
            let trimmed_lower = trimmed.to_ascii_lowercase();
            if trimmed_lower.starts_with("use ")
                || trimmed_lower == "show collections"
                || trimmed_lower == "show tables"
                || trimmed_lower == "show dbs"
                || trimmed_lower == "show databases"
            {
                SqlDiagnostic {
                    valid: true,
                    summary: "MongoDB shell helper ready".to_string(),
                }
            } else if trimmed.starts_with("db.") {
                let open = trimmed.matches('(').count();
                let close = trimmed.matches(')').count();
                let b_open = trimmed.matches('{').count();
                let b_close = trimmed.matches('}').count();
                if open != close || b_open != b_close {
                    SqlDiagnostic {
                        valid: false,
                        summary: format!(
                            "Unbalanced delimiters in MongoDB expression ('(' {open}/{close}, '{{' {b_open}/{b_close})"
                        ),
                    }
                } else {
                    SqlDiagnostic {
                        valid: true,
                        summary: "MongoDB shell command ready".to_string(),
                    }
                }
            } else {
                match serde_json::from_str::<serde_json::Value>(trimmed) {
                    Ok(_) => SqlDiagnostic {
                        valid: true,
                        summary: "Valid JSON command".to_string(),
                    },
                    Err(err) => SqlDiagnostic {
                        valid: false,
                        summary: format!("MongoDB syntax error: {err}"),
                    },
                }
            }
        }
        QueryLanguage::S3 => {
            let mut parts = trimmed.splitn(2, char::is_whitespace);
            let verb = parts.next().unwrap_or_default();
            let argument = parts.next().unwrap_or_default().trim();
            let valid = (verb.eq_ignore_ascii_case("LIST")
                || (verb.eq_ignore_ascii_case("GET") && !argument.is_empty()))
                && !trimmed.contains(['\r', '\n']);
            SqlDiagnostic {
                valid,
                summary: if valid { "S3 command ready" } else { "Use LIST [prefix] or GET <key>" }.into(),
            }
        }
        QueryLanguage::Service => {
            let valid = engine.service_collection(trimmed).is_some();
            SqlDiagnostic {
                valid,
                summary: if valid {
                    "Read-only command ready".into()
                } else {
                    format!("Use LIST followed by {}", engine.service_collections().join(" or "))
                },
            }
        }
        QueryLanguage::RedisCommand => SqlDiagnostic {
            valid: true,
            summary: "Redis/Valkey command ready".to_string(),
        },
        QueryLanguage::Sql => {
            let res = match engine {
                EngineKind::PostgreSql => Parser::parse_sql(&PostgreSqlDialect {}, trimmed),
                EngineKind::MySql | EngineKind::MariaDb => {
                    Parser::parse_sql(&MySqlDialect {}, trimmed)
                }
                EngineKind::Sqlite | EngineKind::LibSql => {
                    Parser::parse_sql(&SQLiteDialect {}, trimmed)
                }
                EngineKind::DuckDb => Parser::parse_sql(&DuckDbDialect {}, trimmed),
                EngineKind::ClickHouse => Parser::parse_sql(&ClickHouseDialect {}, trimmed),
                EngineKind::SqlServer => Parser::parse_sql(&MsSqlDialect {}, trimmed),
                _ => Parser::parse_sql(&GenericDialect {}, trimmed),
            };
            match res {
                Ok(stmts) => SqlDiagnostic {
                    valid: true,
                    summary: match stmts.len() {
                        1 => "1 statement".to_string(),
                        n => format!("{n} statements"),
                    },
                },
                Err(err) => SqlDiagnostic {
                    valid: false,
                    summary: err.to_string(),
                },
            }
        }
    }
}

pub fn suggest_completions(
    engine: &EngineKind,
    catalog: Option<&CatalogSnapshot>,
    full_text: &str,
    cursor_offset: usize,
    extra_snippets: &[(String, String, String)],
) -> Vec<SuggestionItem> {
    let safe_offset = cursor_offset.min(full_text.len());
    let text_before_cursor = &full_text[..safe_offset];
    let prefix = extract_identifier_prefix(text_before_cursor);
    let prefix_lower = prefix.to_ascii_lowercase();
    let qualifier = extract_dot_qualifier(text_before_cursor);
    let mut items = Vec::new();

    match engine.query_language() {
        QueryLanguage::S3 => {
            if text_before_cursor.trim_start() == prefix {
                for (verb, usage, hint) in [
                    ("LIST", "LIST [prefix]", "List objects under the connection prefix"),
                    ("GET", "GET <key>", "Preview one object by its full key"),
                ] {
                    if verb.to_ascii_lowercase().starts_with(&prefix_lower) {
                        items.push(SuggestionItem {
                            label: verb.into(),
                            insert_text: format!("{verb} "),
                            detail: usage.into(),
                            documentation: Some(hint.into()),
                            kind: SuggestionKind::Command,
                            score: 95,
                        });
                    }
                }
            }
            return items;
        }
        QueryLanguage::Service => {
            let before = text_before_cursor.trim_start();
            let arguments = before != prefix;
            if arguments && !before.strip_suffix(prefix.as_str()).unwrap_or_default().trim().eq_ignore_ascii_case("list") {
                return items;
            }
            for resource in engine.service_collections() {
                let label = format!("LIST {resource}");
                let insert = if arguments { *resource } else { label.as_str() };
                if insert.to_ascii_lowercase().starts_with(&prefix_lower) {
                    items.push(SuggestionItem {
                        insert_text: insert.into(),
                        label,
                        detail: engine.display_name().to_owned(),
                        documentation: Some(format!("Browse {resource} (read-only)")),
                        kind: SuggestionKind::Command,
                        score: 95,
                    });
                }
            }
            return items;
        }
        QueryLanguage::RedisCommand => {
            for &(cmd, args, doc) in REDIS_VALKEY_COMMANDS {
                if prefix_lower.is_empty() || cmd.to_ascii_lowercase().starts_with(&prefix_lower) {
                    items.push(SuggestionItem {
                        label: cmd.to_string(),
                        insert_text: format!("{cmd} "),
                        detail: args.to_string(),
                        documentation: Some(doc.to_string()),
                        kind: SuggestionKind::Command,
                        score: 95,
                    });
                }
            }
            if let Some(cat) = catalog {
                for db in &cat.databases {
                    for s in &db.schemas {
                        for ns in &s.key_namespaces {
                            for key in &ns.sample_keys {
                                if prefix_lower.is_empty()
                                    || key.to_ascii_lowercase().contains(&prefix_lower)
                                {
                                    items.push(SuggestionItem {
                                        label: key.clone(),
                                        insert_text: key.clone(),
                                        detail: format!("Key ({})", ns.prefix),
                                        documentation: None,
                                        kind: SuggestionKind::Table,
                                        score: 80,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        QueryLanguage::MongoJson => {
            suggest_mongo_completions(
                catalog,
                text_before_cursor,
                full_text,
                &prefix,
                &prefix_lower,
                &mut items,
            );
        }
        QueryLanguage::Sql => {
            let aliases = extract_table_aliases(full_text);
            let clause = detect_sql_clause(text_before_cursor);

            // 1. Qualified completion: `alias.col` or `table.col` or `schema.table`
            if let Some(qual) = qualifier {
                let (schema_hint, table_name_hint) = if let Some((sc, tbl)) =
                    aliases.get(&qual.to_ascii_lowercase())
                {
                    (sc.as_deref(), tbl.as_str())
                } else {
                    (None, qual.as_str())
                };

                if let Some(cat) = catalog {
                    if let Some(table) = find_table_flexible(cat, schema_hint, table_name_hint) {
                        for col in &table.columns {
                            if let Some(bonus) = prefix_match_bonus(&col.name, &prefix_lower) {
                                items.push(SuggestionItem {
                                    label: col.name.clone(),
                                    insert_text: col.name.clone(),
                                    detail: format!("{}.{} ({})", table.name, col.name, col.data_type),
                                    documentation: col.comment.clone(),
                                    kind: SuggestionKind::Column,
                                    score: 150 + bonus,
                                });
                            }
                        }
                    }
                    // Also check if `qual` matches a schema or database name
                    for db in &cat.databases {
                        let db_matches = db.name.eq_ignore_ascii_case(&qual);
                        for s in &db.schemas {
                            if s.name.eq_ignore_ascii_case(&qual) || db_matches {
                                for t in s.tables.iter().chain(s.views.iter()) {
                                    if let Some(bonus) = prefix_match_bonus(&t.name, &prefix_lower) {
                                        items.push(SuggestionItem {
                                            label: t.name.clone(),
                                            insert_text: t.name.clone(),
                                            detail: format!("{}.{}", s.name, t.name),
                                            documentation: None,
                                            kind: SuggestionKind::Table,
                                            score: 140 + bonus,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                items.sort_by(|a, b| b.score.cmp(&a.score).then(a.label.cmp(&b.label)));
                return items;
            }

            // 2. Columns from tables referenced in FROM / JOIN clauses
            let col_base = match clause {
                SqlClause::Column => 145,
                SqlClause::Table => 70,
                SqlClause::General => 118,
            };
            let tbl_base = match clause {
                SqlClause::Table => 145,
                SqlClause::Column => 84,
                SqlClause::General => 100,
            };

            if let Some(cat) = catalog {
                let mut seen_cols: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                for (schema_opt, table_name) in aliases.values() {
                    if let Some(table) =
                        find_table_flexible(cat, schema_opt.as_deref(), table_name)
                    {
                        for col in &table.columns {
                            if let Some(bonus) = prefix_match_bonus(&col.name, &prefix_lower)
                                && seen_cols.insert(format!(
                                    "{}.{}",
                                    table.name.to_ascii_lowercase(),
                                    col.name.to_ascii_lowercase()
                                ))
                            {
                                items.push(SuggestionItem {
                                    label: col.name.clone(),
                                    insert_text: col.name.clone(),
                                    detail: format!("{} ({})", table.name, col.data_type),
                                    documentation: col.comment.clone(),
                                    kind: SuggestionKind::Column,
                                    score: col_base + bonus,
                                });
                            }
                        }
                    }
                }

                // 3. All Tables & Views & Routines in active catalog
                for (schema, table) in cat.all_tables() {
                    if let Some(bonus) = prefix_match_bonus(&table.name, &prefix_lower) {
                        let col_preview: Vec<&str> =
                            table.columns.iter().take(6).map(|c| c.name.as_str()).collect();
                        items.push(SuggestionItem {
                            label: table.name.clone(),
                            insert_text: table.name.clone(),
                            detail: if schema.is_empty() {
                                "Table".to_string()
                            } else {
                                format!("{schema} · Table")
                            },
                            documentation: if col_preview.is_empty() {
                                None
                            } else {
                                Some(format!("Columns: {}", col_preview.join(", ")))
                            },
                            kind: SuggestionKind::Table,
                            score: tbl_base + bonus,
                        });
                    }
                }

                for (schema, routine) in cat.all_routines() {
                    if let Some(bonus) = prefix_match_bonus(&routine.name, &prefix_lower) {
                        let sig = routine
                            .params
                            .iter()
                            .map(|p| format!("{} {}", p.name, p.data_type))
                            .collect::<Vec<_>>()
                            .join(", ");
                        items.push(SuggestionItem {
                            label: routine.name.clone(),
                            insert_text: format!("{}()", routine.name),
                            detail: format!("{schema} · {}", routine.kind.label()),
                            documentation: Some(format!("Parameters: ({sig})")),
                            kind: SuggestionKind::Routine,
                            score: 92 + bonus,
                        });
                    }
                }
            }

            // 4. SQL Keywords + Functions + Dialect Extensions + Beginner Snippets
            for &kw in SQL_KEYWORDS {
                if let Some(bonus) = prefix_match_bonus(kw, &prefix_lower) {
                    items.push(SuggestionItem {
                        label: kw.to_string(),
                        insert_text: kw.to_string(),
                        detail: format!("{} keyword", engine.short_badge()),
                        documentation: None,
                        kind: SuggestionKind::Keyword,
                        score: 70 + bonus,
                    });
                }
            }

            for &(func, sig, doc) in dialect_functions(engine) {
                if let Some(bonus) = prefix_match_bonus(func, &prefix_lower) {
                    items.push(SuggestionItem {
                        label: func.to_string(),
                        insert_text: format!("{func}()"),
                        detail: sig.to_string(),
                        documentation: Some(doc.to_string()),
                        kind: SuggestionKind::Function,
                        score: 78 + bonus,
                    });
                }
            }

            for &(label, body, doc) in SQL_SNIPPETS {
                if let Some(bonus) = prefix_match_bonus(label, &prefix_lower) {
                    items.push(SuggestionItem {
                        label: label.to_string(),
                        insert_text: body.to_string(),
                        detail: "Snippet".to_string(),
                        documentation: Some(doc.to_string()),
                        kind: SuggestionKind::Snippet,
                        score: 65 + bonus,
                    });
                }
            }
        }
    }

    // Community / Rhai extension snippets
    for (trigger, label, body) in extra_snippets {
        if matches_prefix(trigger, &prefix_lower) || matches_prefix(label, &prefix_lower) {
            items.push(SuggestionItem {
                label: label.clone(),
                insert_text: body.clone(),
                detail: "Extension snippet".to_string(),
                documentation: Some(format!("Trigger: {trigger}")),
                kind: SuggestionKind::Snippet,
                score: 85,
            });
        }
    }

    items.sort_by(|a, b| b.score.cmp(&a.score).then(a.label.cmp(&b.label)));
    items.truncate(40);
    items
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SqlClause {
    Table,
    Column,
    General,
}

fn detect_sql_clause(text_before_cursor: &str) -> SqlClause {
    let prefix = extract_identifier_prefix(text_before_cursor);
    let before_prefix = &text_before_cursor[..text_before_cursor.len() - prefix.len()];
    let tokens: Vec<&str> = before_prefix
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ';'))
        .filter(|t| !t.is_empty())
        .collect();
    for tok in tokens.iter().rev() {
        let up = tok.trim_end_matches(',').to_ascii_uppercase();
        match up.as_str() {
            "FROM" | "JOIN" | "INTO" | "UPDATE" | "TABLE" => return SqlClause::Table,
            "SELECT" | "WHERE" | "AND" | "OR" | "ON" | "SET" | "HAVING" | "BY" => {
                return SqlClause::Column;
            }
            _ => {}
        }
    }
    SqlClause::General
}

fn find_table_flexible<'a>(
    cat: &'a CatalogSnapshot,
    schema_opt: Option<&str>,
    table_name: &str,
) -> Option<&'a crate::catalog::TableInfo> {
    if let Some(sc) = schema_opt
        && !sc.is_empty()
    {
        if let Some(found) = cat.find_table(Some(sc), table_name) {
            return Some(found);
        }
        // Fallback when `sc` matches database name rather than schema name
        for db in &cat.databases {
            if db.name.eq_ignore_ascii_case(sc) {
                for s in &db.schemas {
                    if let Some(t) = s.tables.iter().find(|t| t.name.eq_ignore_ascii_case(table_name))
                    {
                        return Some(t);
                    }
                    if let Some(v) = s.views.iter().find(|v| v.name.eq_ignore_ascii_case(table_name))
                    {
                        return Some(v);
                    }
                }
            }
        }
    }
    cat.find_table(None, table_name)
}

fn prefix_match_bonus(candidate: &str, prefix_lower: &str) -> Option<i32> {
    if prefix_lower.is_empty() {
        return Some(0);
    }
    let cand_lower = candidate.to_ascii_lowercase();
    if cand_lower == prefix_lower {
        Some(28)
    } else if cand_lower.starts_with(prefix_lower) {
        Some(18)
    } else if cand_lower.contains(prefix_lower) {
        Some(0)
    } else {
        None
    }
}

fn matches_prefix(candidate: &str, prefix_lower: &str) -> bool {
    prefix_match_bonus(candidate, prefix_lower).is_some()
}

pub fn extract_identifier_prefix(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut start = bytes.len();
    while start > 0 {
        let ch = bytes[start - 1];
        if ch.is_ascii_alphanumeric() || ch == b'_' || ch == b'$' {
            start -= 1;
        } else {
            break;
        }
    }
    text[start..].to_string()
}

fn strip_ident_quotes(segment: &str) -> String {
    segment
        .trim()
        .trim_matches(|c| matches!(c, '"' | '`' | '[' | ']'))
        .to_string()
}

fn parse_table_identifier(raw_table: &str) -> (Option<String>, String) {
    let parts: Vec<String> = raw_table
        .split('.')
        .map(strip_ident_quotes)
        .filter(|s| !s.is_empty())
        .collect();
    match parts.as_slice() {
        [] => (None, String::new()),
        [tbl] => (None, tbl.clone()),
        [.., schema, tbl] => (Some(schema.clone()), tbl.clone()),
    }
}

fn extract_dot_qualifier(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = bytes.len();
    while i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_' || bytes[i - 1] == b'$') {
        i -= 1;
    }
    if i > 0 && bytes[i - 1] == b'.' {
        let mut end = i - 1;
        while end > 0 && matches!(bytes[end - 1], b'"' | b'`' | b']') {
            end -= 1;
        }
        let mut start = end;
        while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_' || bytes[start - 1] == b'$') {
            start -= 1;
        }
        if start < end {
            return Some(text[start..end].to_string());
        }
    }
    None
}

fn extract_table_aliases(sql: &str) -> HashMap<String, (Option<String>, String)> {
    let mut map = HashMap::new();
    let tokens: Vec<&str> = sql
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | ';'))
        .filter(|t| !t.is_empty())
        .collect();

    let mut i = 0;
    while i < tokens.len() {
        if (tokens[i].eq_ignore_ascii_case("FROM") || tokens[i].eq_ignore_ascii_case("JOIN"))
            && let Some(&raw_table) = tokens.get(i + 1)
        {
            let (schema_opt, clean_table) = parse_table_identifier(raw_table);
            if !clean_table.is_empty() {
                let target = (schema_opt, clean_table.clone());
                map.insert(clean_table.to_ascii_lowercase(), target.clone());

                if let Some(&maybe_as) = tokens.get(i + 2) {
                    if maybe_as.eq_ignore_ascii_case("AS") {
                        if let Some(&alias) = tokens.get(i + 3) {
                            let clean_alias = strip_ident_quotes(alias);
                            if !clean_alias.is_empty() {
                                map.insert(clean_alias.to_ascii_lowercase(), target);
                            }
                        }
                    } else if !SQL_CLAUSE_STOPS
                        .iter()
                        .any(|kw| kw.eq_ignore_ascii_case(maybe_as))
                    {
                        let clean_alias = strip_ident_quotes(maybe_as);
                        if !clean_alias.is_empty() {
                            map.insert(clean_alias.to_ascii_lowercase(), target);
                        }
                    }
                }
            }
        }
        i += 1;
    }
    map
}

const SQL_CLAUSE_STOPS: &[&str] = &[
    "WHERE", "JOIN", "INNER", "LEFT", "RIGHT", "FULL", "CROSS", "ON", "GROUP", "ORDER", "LIMIT",
    "HAVING", "UNION", "SET", "VALUES",
];

const SQL_KEYWORDS: &[&str] = &[
    "SELECT", "FROM", "WHERE", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE", "CREATE",
    "ALTER", "DROP", "TABLE", "VIEW", "INDEX", "PROCEDURE", "FUNCTION", "TRIGGER", "JOIN",
    "INNER JOIN", "LEFT JOIN", "RIGHT JOIN", "FULL OUTER JOIN", "ON", "GROUP BY", "HAVING",
    "ORDER BY", "ASC", "DESC", "LIMIT", "OFFSET", "DISTINCT", "AS", "WITH", "UNION", "UNION ALL",
    "CASE", "WHEN", "THEN", "ELSE", "END", "AND", "OR", "NOT", "IN", "IS NULL", "IS NOT NULL",
    "BETWEEN", "LIKE", "ILIKE", "EXISTS", "EXPLAIN", "BEGIN", "COMMIT", "ROLLBACK", "TRUNCATE",
    "PRAGMA", "CALL", "EXEC",
];

fn dialect_functions(engine: &EngineKind) -> &'static [(&'static str, &'static str, &'static str)] {
    match engine {
        EngineKind::PostgreSql => &[
            ("COALESCE", "COALESCE(a, b, ...)", "Return first non-null value"),
            ("JSONB_BUILD_OBJECT", "JSONB_BUILD_OBJECT(k, v, ...)", "Construct JSONB object"),
            ("DATE_TRUNC", "DATE_TRUNC(unit, ts)", "Truncate timestamp to precision"),
            ("STRING_AGG", "STRING_AGG(expr, delim)", "Concatenate group values"),
            ("NOW", "NOW()", "Current transaction timestamp"),
            ("PG_GET_VIEWDEF", "PG_GET_VIEWDEF(oid)", "Extract PostgreSQL view DDL"),
        ],
        EngineKind::DuckDb => &[
            ("READ_PARQUET", "READ_PARQUET('path/*.parquet')", "Query Parquet files directly"),
            ("READ_CSV_AUTO", "READ_CSV_AUTO('path.csv')", "Query CSV with automatic schema inference"),
            ("SUMMARIZE", "SUMMARIZE table", "Quick profile stats for columns"),
            ("LIST_AGG", "LIST_AGG(expr)", "Aggregate values into a list"),
            ("STRFTIME", "STRFTIME(ts, fmt)", "Format timestamp"),
        ],
        EngineKind::ClickHouse => &[
            ("toDateTime", "toDateTime(expr)", "Convert to DateTime"),
            ("uniqExact", "uniqExact(x)", "Exact distinct count"),
            ("quantile", "quantile(0.95)(x)", "Approximate quantile"),
            ("formatReadableSize", "formatReadableSize(bytes)", "Human-readable byte size"),
        ],
        _ => &[
            ("COUNT", "COUNT(*)", "Count rows"),
            ("SUM", "SUM(expr)", "Sum numeric values"),
            ("AVG", "AVG(expr)", "Average numeric values"),
            ("MIN", "MIN(expr)", "Minimum value"),
            ("MAX", "MAX(expr)", "Maximum value"),
            ("COALESCE", "COALESCE(a, b)", "First non-null value"),
            ("ROW_NUMBER", "ROW_NUMBER() OVER (...)", "Window row numbering"),
            ("JSON_EXTRACT", "JSON_EXTRACT(doc, path)", "Extract JSON value"),
        ],
    }
}

const SQL_SNIPPETS: &[(&str, &str, &str)] = &[
    (
        "sel*",
        "SELECT * FROM table_name LIMIT 100;",
        "Quick preview query for beginners",
    ),
    (
        "cte",
        "WITH cte_name AS (\n    SELECT *\n    FROM table_name\n)\nSELECT * FROM cte_name;",
        "Common Table Expression (WITH)",
    ),
    (
        "ctbl",
        "CREATE TABLE IF NOT EXISTS table_name (\n    id INTEGER PRIMARY KEY,\n    name TEXT NOT NULL,\n    created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP\n);",
        "Create a new table with primary key",
    ),
    (
        "upsert",
        "INSERT INTO table_name (id, name)\nVALUES (1, 'example')\nON CONFLICT(id) DO UPDATE SET name = excluded.name;",
        "Insert or update on conflict",
    ),
    (
        "agg",
        "SELECT group_col, COUNT(*) AS total\nFROM table_name\nGROUP BY group_col\nORDER BY total DESC;",
        "Group and count aggregation",
    ),
];

const REDIS_VALKEY_COMMANDS: &[(&str, &str, &str)] = &[
    ("GET", "key", "Get string value of a key"),
    ("SET", "key value [EX seconds]", "Set key to hold a string value"),
    ("DEL", "key [key ...]", "Delete one or more keys"),
    ("SCAN", "cursor [MATCH pattern] [COUNT count]", "Incrementally iterate keys without blocking"),
    ("TYPE", "key", "Determine type stored at key"),
    ("TTL", "key", "Get remaining time to live in seconds"),
    ("HGETALL", "key", "Get all fields and values in a hash"),
    ("HSET", "key field value", "Set hash field"),
    ("LRANGE", "key start stop", "Get range of elements from a list"),
    ("ZRANGE", "key start stop [WITHSCORES]", "Return sorted set members by index"),
    ("XREAD", "COUNT count STREAMS key id", "Read entries from Redis/Valkey streams"),
    ("INFO", "[section]", "Server metrics and Valkey/Redis info"),
    ("DBSIZE", "", "Count keys in current database"),
    ("CLIENT LIST", "", "List connected clients"),
];

const MONGO_OPERATORS: &[(&str, &str, &str)] = &[
    (
        "find",
        "{\n  \"find\": \"collection_name\",\n  \"filter\": {},\n  \"sort\": { \"_id\": -1 },\n  \"limit\": 50\n}",
        "Query documents in a collection",
    ),
    (
        "aggregate",
        "{\n  \"aggregate\": \"collection_name\",\n  \"pipeline\": [\n    { \"$match\": {} },\n    { \"$limit\": 50 }\n  ]\n}",
        "Run an aggregation pipeline",
    ),
    (
        "count",
        "{\n  \"count\": \"collection_name\",\n  \"query\": {}\n}",
        "Count matching documents",
    ),
    (
        "insert",
        "{\n  \"insert\": \"collection_name\",\n  \"documents\": [{ \"name\": \"sample\" }]\n}",
        "Insert documents",
    ),
    (
        "db.find",
        "db.collection_name.find({}).limit(50)",
        "Mongosh find helper",
    ),
    (
        "db.aggregate",
        "db.collection_name.aggregate([\n  { \"$match\": {} },\n  { \"$limit\": 50 }\n])",
        "Mongosh aggregate helper",
    ),
    ("$match", "$match\": { \"field\": \"value\" }", "Aggregation filter stage"),
    ("$group", "$group\": { \"_id\": \"$field\", \"count\": { \"$sum\": 1 } }", "Group aggregation stage"),
    ("$project", "$project\": { \"_id\": 1, \"field\": 1 }", "Shape projected fields"),
    ("$sort", "$sort\": { \"created_at\": -1 }", "Sort stage"),
    ("$limit", "$limit\": 100", "Limit documents"),
    ("$skip", "$skip\": 0", "Skip N documents"),
    ("$unwind", "$unwind\": \"$array_field\"", "Flatten array field"),
    (
        "$lookup",
        "$lookup\": { \"from\": \"target_coll\", \"localField\": \"_id\", \"foreignField\": \"ref_id\", \"as\": \"joined\" }",
        "Left outer join with another collection",
    ),
    ("$addFields", "$addFields\": { \"computed\": \"$field\" }", "Append computed fields"),
    ("$count", "$count\": \"total\"", "Count pipeline documents"),
    ("$eq", "$eq\": \"value\"", "Equal comparison"),
    ("$ne", "$ne\": \"value\"", "Not equal comparison"),
    ("$gt", "$gt\": 0", "Greater than"),
    ("$gte", "$gte\": 0", "Greater than or equal"),
    ("$lt", "$lt\": 100", "Less than"),
    ("$lte", "$lte\": 100", "Less than or equal"),
    ("$in", "$in\": []", "Match any value in array"),
    ("$nin", "$nin\": []", "Exclude values in array"),
    ("$and", "$and\": [{}]", "Logical AND conditions"),
    ("$or", "$or\": [{}]", "Logical OR conditions"),
    ("$exists", "$exists\": true", "Field presence check"),
    ("$regex", "$regex\": \"pattern\"", "Regular expression match"),
    ("$elemMatch", "$elemMatch\": {}", "Match array element criteria"),
    ("$sum", "$sum\": 1", "Accumulator sum"),
    ("$avg", "$avg\": \"$field\"", "Accumulator average"),
    ("$min", "$min\": \"$field\"", "Accumulator minimum"),
    ("$max", "$max\": \"$field\"", "Accumulator maximum"),
    ("$set", "$set\": { \"field\": \"value\" }", "Update set fields"),
    ("$oid", "$oid\": \"65b000000000000000000000\"", "MongoDB Extended JSON ObjectId"),
    ("$date", "$date\": \"2026-01-01T00:00:00Z\"", "MongoDB Extended JSON Date"),
];

const MONGO_METHODS: &[(&str, &str, &str)] = &[
    ("find", "find({}).limit(50)", "Find matching documents"),
    ("findOne", "findOne({})", "Find single matching document"),
    (
        "aggregate",
        "aggregate([\n  { \"$match\": {} },\n  { \"$limit\": 50 }\n])",
        "Run aggregation pipeline",
    ),
    ("countDocuments", "countDocuments({})", "Count matching documents"),
    ("insertOne", "insertOne({ \"name\": \"value\" })", "Insert one document"),
    ("sort", "sort({ \"_id\": -1 })", "Sort cursor results"),
    ("limit", "limit(50)", "Cap cursor documents"),
    ("skip", "skip(0)", "Skip N cursor documents"),
    ("projection", "projection({ \"_id\": 1 })", "Select returned fields"),
];

fn detect_active_mongo_collection(text: &str) -> Option<String> {
    // 1. JSON command key: `"find": "users"` / `"aggregate": "orders"` / `"count": "logs"` / `"from": "clients"`
    for needle in ["\"find\"", "\"aggregate\"", "\"count\"", "\"insert\"", "\"from\""] {
        if let Some(pos) = text.rfind(needle) {
            let after = &text[pos + needle.len()..];
            if let Some(colon) = after.find(':') {
                let rhs = after[colon + 1..].trim_start();
                if let Some(quoted) = rhs.strip_prefix('"')
                    && let Some(end_q) = quoted.find('"')
                    && !quoted[..end_q].is_empty()
                {
                    return Some(quoted[..end_q].to_string());
                }
            }
        }
    }
    // 2. Shell form: `db.users.find(...)`
    if let Some(pos) = text.rfind("db.") {
        let after_db = &text[pos + 3..];
        let coll: String = after_db
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if !coll.is_empty() && coll != "getCollection" {
            return Some(coll);
        }
    }
    None
}

fn suggest_mongo_completions(
    catalog: Option<&CatalogSnapshot>,
    text_before_cursor: &str,
    full_text: &str,
    prefix: &str,
    prefix_lower: &str,
    items: &mut Vec<SuggestionItem>,
) {
    let before_prefix = &text_before_cursor[..text_before_cursor.len().saturating_sub(prefix.len())];
    let inside_quotes = before_prefix.ends_with('"') || before_prefix.ends_with('\'');
    let after_db_dot = before_prefix.ends_with("db.");
    let trimmed_before = before_prefix.trim_end();

    // Detect `db.<collection>.<method_prefix>`
    let dot_qualifier = extract_dot_qualifier(text_before_cursor);
    if let Some(qual) = &dot_qualifier
        && qual != "db"
        && full_text.contains(&format!("db.{qual}."))
    {
        for &(method, insert, desc) in MONGO_METHODS {
            if let Some(bonus) = prefix_match_bonus(method, prefix_lower) {
                items.push(SuggestionItem {
                    label: method.to_string(),
                    insert_text: insert.to_string(),
                    detail: format!("db.{qual}.{method}"),
                    documentation: Some(desc.to_string()),
                    kind: SuggestionKind::Function,
                    score: 132 + bonus,
                });
            }
        }
    }

    let expecting_collection_name = after_db_dot
        || trimmed_before.ends_with("\"find\":")
        || trimmed_before.ends_with("\"find\": \"")
        || trimmed_before.ends_with("\"aggregate\":")
        || trimmed_before.ends_with("\"aggregate\": \"")
        || trimmed_before.ends_with("\"count\":")
        || trimmed_before.ends_with("\"count\": \"")
        || trimmed_before.ends_with("\"insert\":")
        || trimmed_before.ends_with("\"insert\": \"")
        || trimmed_before.ends_with("\"from\":")
        || trimmed_before.ends_with("\"from\": \"");

    let active_coll = detect_active_mongo_collection(full_text);

    if let Some(cat) = catalog {
        // 1. Suggest collections (highest priority after `db.` or `"find": "`)
        for (schema, table) in cat.all_tables() {
            if let Some(bonus) = prefix_match_bonus(&table.name, prefix_lower) {
                let fields_preview: Vec<&str> =
                    table.columns.iter().take(6).map(|c| c.name.as_str()).collect();
                items.push(SuggestionItem {
                    label: table.name.clone(),
                    insert_text: if trimmed_before.ends_with(':') {
                        format!(" \"{}\"", table.name)
                    } else {
                        table.name.clone()
                    },
                    detail: if schema.is_empty() {
                        "MongoDB Collection".to_string()
                    } else {
                        format!("{schema} · Collection")
                    },
                    documentation: (!fields_preview.is_empty())
                        .then(|| format!("Fields: {}", fields_preview.join(", "))),
                    kind: SuggestionKind::Table,
                    score: if expecting_collection_name { 140 } else { 95 } + bonus,
                });
            }
        }

        // 2. Suggest collection document fields (`_id`, schema-sampled fields)
        let mut seen_fields = std::collections::HashSet::new();
        for (_, table) in cat.all_tables() {
            let is_active_coll = active_coll
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case(&table.name));
            let base = if is_active_coll { 125 } else { 80 };
            for col in &table.columns {
                if let Some(bonus) = prefix_match_bonus(&col.name, prefix_lower)
                    && seen_fields.insert((table.name.clone(), col.name.clone()))
                {
                    let insert = if inside_quotes {
                        col.name.clone()
                    } else {
                        format!("\"{}\"", col.name)
                    };
                    items.push(SuggestionItem {
                        label: col.name.clone(),
                        insert_text: insert,
                        detail: format!("{} · {}", table.name, col.data_type),
                        documentation: None,
                        kind: SuggestionKind::Column,
                        score: base + bonus,
                    });
                }
            }
        }
    }

    // 3. Operators, pipeline stages, and command templates (quote-aware!)
    for &(key, snippet, desc) in MONGO_OPERATORS {
        if let Some(bonus) = prefix_match_bonus(key, prefix_lower) {
            let insert_text = if key.starts_with('$') {
                if inside_quotes {
                    snippet.to_string()
                } else {
                    format!("\"{snippet}")
                }
            } else {
                snippet.to_string()
            };
            items.push(SuggestionItem {
                label: key.to_string(),
                insert_text,
                detail: if key.starts_with('$') {
                    "MongoDB operator / stage".to_string()
                } else {
                    "MongoDB command".to_string()
                },
                documentation: Some(desc.to_string()),
                kind: if key.starts_with('$') {
                    SuggestionKind::Keyword
                } else {
                    SuggestionKind::Snippet
                },
                score: if prefix_lower.starts_with('$') || key.starts_with('$') {
                    108 + bonus
                } else {
                    88 + bonus
                },
            });
        }
    }
}

#[cfg(test)]
mod completion_tests {
    use super::*;
    use crate::catalog::{CatalogSnapshot, ColumnInfo, DatabaseInfo, SchemaInfo, TableInfo, TableKind};

    #[test]
    fn service_commands_only_offer_registered_read_only_resources() {
        for engine in [EngineKind::RabbitMq, EngineKind::Jenkins, EngineKind::Kubernetes] {
            let sample = engine.sample_query();
            assert!(validate_query_syntax(&engine, sample).valid);
            let commands = suggest_completions(&engine, None, "L", 1, &[]);
            assert_eq!(commands.len(), engine.service_collections().len());
            for resource in engine.service_collections() {
                let command = format!("LIST {resource}");
                assert!(commands.iter().any(|item| item.insert_text == command));
                let prefix = &command[..command.len() - 1];
                let matches = suggest_completions(&engine, None, prefix, prefix.len(), &[]);
                assert!(matches.iter().any(|item| item.insert_text == *resource));
                assert!(validate_query_syntax(&engine, &command.to_lowercase()).valid);
            }
            for invalid in ["DROP jobs", "LIST secrets", "GET /api", "LIST pods; LIST jobs"] {
                assert!(!validate_query_syntax(&engine, invalid).valid);
            }
        }
    }

    #[test]
    fn object_commands_do_not_offer_writes_or_sql() {
        let engine = EngineKind::S3;
        for cmd in ["LIST", "list logs/2026/", "GET reports/my file.csv"] {
            assert!(validate_query_syntax(&engine, cmd).valid);
        }
        for cmd in ["PUT object", "get", "SELECT 1", "LIST\nGET data"] {
            assert!(!validate_query_syntax(&engine, cmd).valid);
        }
        let suggestions = suggest_completions(&engine, None, "g", 1, &[]);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].label, "GET");
        assert!(suggest_completions(&engine, None, "GET ", 4, &[]).is_empty());
    }

    #[test]
    fn mongo_completions_suggest_collections_fields_and_quote_safe_operators() {
        let cat = CatalogSnapshot {
            server_version: "7.0".to_string(),
            server_product: "MongoDB".to_string(),
            databases: vec![DatabaseInfo {
                name: "assist".to_string(),
                schemas: vec![SchemaInfo {
                    name: "assist".to_string(),
                    tables: vec![TableInfo {
                        schema: Some("assist".to_string()),
                        name: "orders".to_string(),
                        kind: TableKind::Collection,
                        row_count_estimate: Some(120),
                        columns: vec![
                            ColumnInfo {
                                name: "_id".to_string(),
                                data_type: "ObjectId".to_string(),
                                nullable: false,
                                default_value: None,
                                is_primary_key: true,
                                is_unique: true,
                                auto_increment: false,
                                comment: None,
                            },
                            ColumnInfo {
                                name: "client_id".to_string(),
                                data_type: "ObjectId".to_string(),
                                nullable: true,
                                default_value: None,
                                is_primary_key: false,
                                is_unique: false,
                                auto_increment: false,
                                comment: None,
                            },
                        ],
                        indexes: vec![],
                        foreign_keys: vec![],
                        triggers: vec![],
                        ddl: None,
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            roles: vec![],
        };

        let after_db = suggest_completions(&EngineKind::MongoDb, Some(&cat), "db.or", 5, &[]);
        assert!(after_db.iter().any(|i| i.label == "orders"));

        let after_field = suggest_completions(
            &EngineKind::MongoDb,
            Some(&cat),
            r#"db.orders.find({"cli"#,
            19,
            &[],
        );
        assert!(after_field.iter().any(|i| i.label == "client_id" && i.insert_text == "client_id"));

        let op_in_quotes = suggest_completions(
            &EngineKind::MongoDb,
            Some(&cat),
            r#"{"aggregate":"orders","pipeline":[{"$ma"#,
            39,
            &[],
        );
        let m = op_in_quotes.iter().find(|i| i.label == "$match").expect("$match");
        assert!(!m.insert_text.starts_with('"'), "should not double-quote inside string");
    }
}
