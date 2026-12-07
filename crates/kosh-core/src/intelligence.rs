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
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
            && let Ok(pretty) = serde_json::to_string_pretty(&val)
        {
            return pretty;
        }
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
                if two_word == "LEFT JOIN"
                    || two_word == "RIGHT JOIN"
                    || two_word == "INNER JOIN"
                    || two_word == "FULL JOIN"
                    || two_word == "CROSS JOIN"
                {
                    out.push_str(&two_word);
                } else {
                    out.push_str(&two_word);
                }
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
        QueryLanguage::MongoJson => match serde_json::from_str::<serde_json::Value>(trimmed) {
            Ok(_) => SqlDiagnostic {
                valid: true,
                summary: "Valid JSON command".to_string(),
            },
            Err(err) => SqlDiagnostic {
                valid: false,
                summary: format!("JSON syntax error: {err}"),
            },
        },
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
                    summary: format!("{} statement(s) parsed", stmts.len()),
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
            for &(key, snippet, desc) in MONGO_OPERATORS {
                if prefix_lower.is_empty() || key.to_ascii_lowercase().contains(&prefix_lower) {
                    items.push(SuggestionItem {
                        label: key.to_string(),
                        insert_text: snippet.to_string(),
                        detail: "MongoDB operator".to_string(),
                        documentation: Some(desc.to_string()),
                        kind: SuggestionKind::Snippet,
                        score: 90,
                    });
                }
            }
            if let Some(cat) = catalog {
                for (_, table) in cat.all_tables() {
                    if prefix_lower.is_empty()
                        || table.name.to_ascii_lowercase().contains(&prefix_lower)
                    {
                        items.push(SuggestionItem {
                            label: table.name.clone(),
                            insert_text: table.name.clone(),
                            detail: "Collection".to_string(),
                            documentation: None,
                            kind: SuggestionKind::Table,
                            score: 88,
                        });
                    }
                }
            }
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
        if tokens[i].eq_ignore_ascii_case("FROM") || tokens[i].eq_ignore_ascii_case("JOIN") {
            if let Some(&raw_table) = tokens.get(i + 1) {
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
        "{\n  \"find\": \"collection_name\",\n  \"filter\": {},\n  \"limit\": 50\n}",
        "Query documents in a collection",
    ),
    (
        "aggregate",
        "{\n  \"aggregate\": \"collection_name\",\n  \"pipeline\": [\n    { \"$match\": {} },\n    { \"$limit\": 50 }\n  ]\n}",
        "Run an aggregation pipeline",
    ),
    (
        "insert",
        "{\n  \"insert\": \"collection_name\",\n  \"documents\": [{ \"name\": \"kosh\" }]\n}",
        "Insert documents",
    ),
    ("$match", "\"$match\": { \"field\": \"value\" }", "Filter stage"),
    ("$group", "\"$group\": { \"_id\": \"$field\", \"count\": { \"$sum\": 1 } }", "Group aggregation stage"),
    ("$sort", "\"$sort\": { \"created_at\": -1 }", "Sort stage"),
    ("$limit", "\"$limit\": 100", "Limit documents"),
];
