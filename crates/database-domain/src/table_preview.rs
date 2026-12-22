//! Keep plain table reads from transferring every row to a bounded grid.
use crate::EngineKind;
use sqlparser::{
    dialect::{Dialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect},
    keywords::Keyword,
    tokenizer::{Token, Tokenizer, Whitespace},
};
use std::borrow::Cow;

/// Only the simple form SELECT columns FROM [schema.]table is eligible.
/// Never regenerate user SQL from a parsed tree or alter expressions, locking
/// reads, execution hints, explicit limits, writes, or multi-statement scripts.
pub fn table_preview_sql<'a>(engine: &EngineKind, sql: &'a str, rows: usize) -> Cow<'a, str> {
    let original = Cow::Borrowed(sql);
    if sql.len() > 8192
        || !sql
            .get(..6)
            .is_some_and(|s| s.eq_ignore_ascii_case("select"))
    {
        return original;
    }
    let dialect: &dyn Dialect = match engine {
        EngineKind::MySql | EngineKind::MariaDb => &MySqlDialect {},
        EngineKind::PostgreSql => &PostgreSqlDialect {},
        EngineKind::LibSql => &SQLiteDialect {},
        _ => return original,
    };
    let body = sql.strip_suffix(';').unwrap_or(sql);
    let Ok(mut tokens) = Tokenizer::new(dialect, body).tokenize() else {
        return original;
    };
    tokens.retain(|t| {
        !matches!(
            t,
            Token::Whitespace(Whitespace::Space | Whitespace::Newline | Whitespace::Tab)
        )
    });
    let Some((select, tail)) = tokens.split_first() else {
        return original;
    };
    if !matches!(select, Token::Word(w) if w.keyword == Keyword::SELECT) {
        return original;
    }
    let Some(from) = tail
        .iter()
        .position(|t| matches!(t, Token::Word(w) if w.keyword == Keyword::FROM))
    else {
        return original;
    };
    let columns = &tail[..from];
    if !identifier(&tail[from + 1..])
        || !(matches!(columns, [Token::Mul])
            || columns.split(|t| *t == Token::Comma).all(identifier))
    {
        return original;
    }
    Cow::Owned(format!("{body} LIMIT {}", rows.saturating_add(1)))
}

fn identifier(tokens: &[Token]) -> bool {
    matches!(
        tokens,
        [Token::Word(_)] | [Token::Word(_), Token::Period, Token::Word(_)]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_spelling_and_requests_one_extra_row() {
        for (engine, sql) in [
            (EngineKind::MySql, "SELECT * FROM orders"),
            (
                EngineKind::MariaDb,
                "select id, total from `my shop`.`orders`",
            ),
            (EngineKind::PostgreSql, "Select o.id FROM public.o"),
            (EngineKind::LibSql, "SELECT\n* FROM \"FROM\";"),
        ] {
            assert_eq!(
                table_preview_sql(&engine, sql, 100),
                format!("{} LIMIT 101", sql.trim_end_matches(';'))
            );
        }
    }

    #[test]
    fn leaves_other_queries_and_dialects_alone() {
        for sql in [
            "SELECT * FROM orders LIMIT 300",
            "SELECT * FROM orders FOR UPDATE",
            "SELECT * INTO copy FROM orders",
            "SELECT * FROM orders WHERE paid",
            "SELECT * FROM orders; DELETE FROM orders",
            "SELECT SQL_CALC_FOUND_ROWS * FROM orders",
            "SELECT nextval('seq') FROM orders",
            "SELECT * FROM orders /* hint */",
            "SELECT * FROM orders -- comment",
            "SELECT * FROM orders JOIN items USING(id)",
            "WITH x AS (DELETE FROM t RETURNING *) SELECT * FROM x",
            "SELECT * FROM (SELECT * FROM t) a",
            "INSERT INTO a SELECT * FROM b",
        ] {
            assert_eq!(table_preview_sql(&EngineKind::PostgreSql, sql, 100), sql);
        }
        let sql = "SELECT * FROM orders";
        assert_eq!(table_preview_sql(&EngineKind::SqlServer, sql, 100), sql);
    }
}
