use std::collections::HashSet;

use database_domain::{
    CatalogSnapshot, ColumnMeta, EngineKind, ForeignKeyInfo, TableInfo, TableRef, Value,
};
use serde_json::{Map, Value as JsonValue, json};

/// Builds explicit declared foreign keys plus logically inferred `<entity>_id` / `<entity>Id`
/// relations across SQL tables and MongoDB collections.
pub fn infer_logical_foreign_keys(
    catalog: &CatalogSnapshot,
    engine: &EngineKind,
    src_table: Option<&TableRef>,
    columns: &[ColumnMeta],
) -> Vec<ForeignKeyInfo> {
    let mut out: Vec<ForeignKeyInfo> = Vec::new();

    if let Some(src) = src_table
        && let Some(t) = catalog.find_table(src.schema.as_deref(), &src.name)
    {
        out.extend(t.foreign_keys.clone());
    }

    for (_, t) in catalog.all_tables() {
        for fk in &t.foreign_keys {
            if columns.iter().any(|c| c.name.eq_ignore_ascii_case(&fk.column))
                && !out.iter().any(|f| f.column.eq_ignore_ascii_case(&fk.column))
            {
                out.push(fk.clone());
            }
        }
    }

    let all_tables: Vec<(Option<&str>, &TableInfo)> = catalog
        .all_tables()
        .into_iter()
        .map(|(sc, t)| (Some(sc), t))
        .collect();

    for col in columns {
        let col_lower = col.name.to_ascii_lowercase();
        if col_lower == "id" || col_lower == "_id" {
            continue;
        }
        if out.iter().any(|f| f.column.eq_ignore_ascii_case(&col.name)) {
            continue;
        }
        let Some(stem) = extract_fk_column_stem(&col.name) else {
            continue;
        };
        let candidates = plural_stem_candidates(&stem);
        if let Some((_, target)) = find_matching_target_table(&all_tables, &candidates, src_table) {
            let ref_column = pick_target_key_column(engine, target);
            out.push(ForeignKeyInfo {
                name: format!("inferred_{}_{}", col.name, target.name),
                column: col.name.clone(),
                ref_schema: target.schema.clone(),
                ref_table: target.name.clone(),
                ref_column,
                on_update: None,
                on_delete: None,
            });
        }
    }

    out
}

fn extract_fk_column_stem(col_name: &str) -> Option<String> {
    let trimmed = col_name.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(stem) = lower.strip_suffix("_id")
        && !stem.is_empty()
    {
        return Some(stem.to_string());
    }
    if trimmed.len() > 2 && trimmed.ends_with("Id") {
        let prefix = &trimmed[..trimmed.len() - 2];
        if prefix.chars().last().is_some_and(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit()) {
            return Some(camel_to_snake(prefix));
        }
    }
    None
}

fn camel_to_snake(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for (i, ch) in s.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch.to_ascii_lowercase());
        }
    }
    out
}

fn plural_stem_candidates(stem: &str) -> Vec<String> {
    let mut out = vec![stem.to_string(), format!("{stem}s"), format!("{stem}es")];
    if let Some(base) = stem.strip_suffix('y')
        && !base.is_empty()
    {
        out.push(format!("{base}ies"));
    }
    out
}

fn find_matching_target_table<'a>(
    tables: &[(Option<&'a str>, &'a TableInfo)],
    candidates: &[String],
    src_table: Option<&TableRef>,
) -> Option<(Option<&'a str>, &'a TableInfo)> {
    let preferred_schema = src_table.and_then(|s| s.schema.as_deref());
    let mut fallback: Option<(Option<&'a str>, &'a TableInfo)> = None;
    for &(sc, tbl) in tables {
        if let Some(src) = src_table
            && tbl.name.eq_ignore_ascii_case(&src.name)
            && tbl.schema == src.schema
        {
            continue;
        }
        let tbl_norm = tbl.name.to_ascii_lowercase();
        let tbl_flat: String = tbl_norm.chars().filter(|&c| c != '_').collect();
        let matches = candidates.iter().any(|cand| {
            let cand_flat: String = cand.chars().filter(|&c| c != '_').collect();
            tbl_norm == *cand || tbl_flat == cand_flat
        });
        if matches {
            if preferred_schema.is_some() && tbl.schema.as_deref() == preferred_schema {
                return Some((sc, tbl));
            }
            if fallback.is_none() {
                fallback = Some((sc, tbl));
            }
        }
    }
    fallback
}

fn pick_target_key_column(engine: &EngineKind, target: &TableInfo) -> String {
    if matches!(engine, EngineKind::MongoDb) {
        if let Some(id_col) = target.columns.iter().find(|c| c.name == "_id") {
            return id_col.name.clone();
        }
        return "_id".to_string();
    }
    if let Some(pk) = target.columns.iter().find(|c| c.is_primary_key) {
        return pk.name.clone();
    }
    if let Some(id_col) = target
        .columns
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case("id"))
    {
        return id_col.name.clone();
    }
    target
        .columns
        .first()
        .map(|c| c.name.clone())
        .unwrap_or_else(|| "id".to_string())
}

/// Builds a `col = literal` or `col IN (lit1, lit2, ...)` SQL predicate for non-null values.
pub fn build_fk_where_clause(quoted_col: &str, values: &[Value]) -> Option<String> {
    let literals = unique_non_null_sql_literals(values);
    match literals.len() {
        0 => None,
        1 => Some(format!("{quoted_col} = {}", literals[0])),
        _ => Some(format!("{quoted_col} IN ({})", literals.join(", "))),
    }
}

/// Formats selected non-null grid values as `col IN (...)` or `(v1, v2, ...)`.
pub fn format_sql_in_list(quoted_col: Option<&str>, values: &[Value]) -> Option<String> {
    let literals = unique_non_null_sql_literals(values);
    if literals.is_empty() {
        return None;
    }
    let list = format!("({})", literals.join(", "));
    Some(match quoted_col {
        Some(col) => format!("{col} IN {list}"),
        None => list,
    })
}

fn unique_non_null_sql_literals(values: &[Value]) -> Vec<String> {
    let mut literals = Vec::new();
    for v in values {
        if v.is_null() {
            continue;
        }
        let lit = v.to_sql_literal();
        if !literals.contains(&lit) {
            literals.push(lit);
        }
    }
    literals
}

/// Builds an Extended JSON MongoDB `find` command for navigating single or multi-row relations,
/// preserving 24-hex `ObjectId` values as `{"$oid": "..."}`.
pub fn build_mongodb_relation_query(
    collection: &str,
    field: &str,
    values: &[Value],
    limit: usize,
) -> String {
    let mut seen = HashSet::new();
    let mut encoded = Vec::new();
    for v in values {
        if v.is_null() {
            continue;
        }
        let jv = value_to_mongo_extjson(v);
        let key = jv.to_string();
        if seen.insert(key) {
            encoded.push(jv);
        }
    }

    let mut filter = Map::new();
    match encoded.len() {
        0 => {}
        1 => {
            filter.insert(field.to_string(), encoded.into_iter().next().unwrap());
        }
        _ => {
            filter.insert(field.to_string(), json!({ "$in": encoded }));
        }
    }

    let doc = json!({
        "find": collection,
        "filter": JsonValue::Object(filter),
        "limit": limit.max(1)
    });
    serde_json::to_string_pretty(&doc).unwrap_or_else(|_| doc.to_string())
}

fn value_to_mongo_extjson(v: &Value) -> JsonValue {
    match v {
        Value::Null => JsonValue::Null,
        Value::Bool(b) => JsonValue::Bool(*b),
        Value::I64(n) => json!(*n),
        Value::F64(f) => json!(*f),
        Value::Text(s) => {
            let trimmed = s.trim();
            let hex = if let Some(inner) = trimmed
                .strip_prefix("ObjectId(\"")
                .and_then(|r| r.strip_suffix("\")"))
            {
                inner
            } else {
                trimmed
            };
            if hex.len() == 24 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                json!({ "$oid": hex })
            } else {
                JsonValue::String(s.to_string())
            }
        }
        other => JsonValue::String(other.display_full()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use database_domain::{ColumnInfo, DatabaseInfo, SchemaInfo};

    #[test]
    fn build_fk_and_sql_in_list_handle_single_multi_and_nulls() {
        assert_eq!(build_fk_where_clause("\"customer_id\"", &[]), None);
        assert_eq!(
            build_fk_where_clause("\"customer_id\"", &[Value::Null]),
            None
        );
        assert_eq!(
            build_fk_where_clause("\"customer_id\"", &[Value::I64(42)]),
            Some("\"customer_id\" = 42".to_string())
        );
        assert_eq!(
            build_fk_where_clause(
                "\"customer_id\"",
                &[Value::I64(42), Value::Null, Value::I64(42), Value::I64(7)]
            ),
            Some("\"customer_id\" IN (42, 7)".to_string())
        );
        assert_eq!(
            format_sql_in_list(Some("`user_id`"), &[Value::I64(1), Value::I64(2), Value::I64(1)]),
            Some("`user_id` IN (1, 2)".to_string())
        );
        assert_eq!(
            format_sql_in_list(None, &[Value::Text("alpha".into())]),
            Some("('alpha')".to_string())
        );
    }

    #[test]
    fn mongodb_relation_query_wraps_object_ids_and_uses_in() {
        let q1 = build_mongodb_relation_query(
            "clients",
            "_id",
            &[Value::Text("65b2f8c1e4b01a23456789ab".into())],
            100,
        );
        let parsed1: JsonValue = serde_json::from_str(&q1).unwrap();
        assert_eq!(parsed1["find"], "clients");
        assert_eq!(parsed1["filter"]["_id"]["$oid"], "65b2f8c1e4b01a23456789ab");

        let q_multi = build_mongodb_relation_query(
            "clients",
            "_id",
            &[
                Value::Text("65b2f8c1e4b01a23456789ab".into()),
                Value::Text("65b2f8c1e4b01a23456789ac".into()),
            ],
            50,
        );
        let parsed_multi: JsonValue = serde_json::from_str(&q_multi).unwrap();
        assert_eq!(parsed_multi["filter"]["_id"]["$in"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn infer_logical_foreign_keys_matches_sql_and_mongodb_collections() {
        let mk_col = |name: &str, pk: bool| ColumnInfo {
            name: name.to_string(),
            data_type: "ObjectId".to_string(),
            nullable: false,
            default_value: None,
            is_primary_key: pk,
            is_unique: pk,
            auto_increment: false,
            comment: None,
        };
        let orders_tbl = TableInfo {
            schema: Some("assist".into()),
            name: "orders".into(),
            kind: database_domain::TableKind::Table,
            columns: vec![
                mk_col("_id", true),
                mk_col("clientId", false),
                mk_col("workshop_id", false),
            ],
            foreign_keys: vec![],
            indexes: vec![],
            triggers: vec![],
            row_count_estimate: None,
            ddl: None,
        };
        let clients_tbl = TableInfo {
            schema: Some("assist".into()),
            name: "clients".into(),
            kind: database_domain::TableKind::Collection,
            columns: vec![mk_col("_id", true)],
            foreign_keys: vec![],
            indexes: vec![],
            triggers: vec![],
            row_count_estimate: None,
            ddl: None,
        };
        let workshops_tbl = TableInfo {
            schema: Some("assist".into()),
            name: "workshops".into(),
            kind: database_domain::TableKind::Collection,
            columns: vec![mk_col("_id", true)],
            foreign_keys: vec![],
            indexes: vec![],
            triggers: vec![],
            row_count_estimate: None,
            ddl: None,
        };

        let cat = CatalogSnapshot {
            server_version: "7.0".to_string(),
            server_product: "MongoDB".to_string(),
            databases: vec![DatabaseInfo {
                name: "assist".into(),
                schemas: vec![SchemaInfo {
                    name: "assist".into(),
                    tables: vec![orders_tbl, clients_tbl, workshops_tbl],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            roles: vec![],
        };

        let cols = vec![
            ColumnMeta::simple("_id", "ObjectId"),
            ColumnMeta::simple("clientId", "ObjectId"),
            ColumnMeta::simple("workshop_id", "ObjectId"),
        ];
        let fks = infer_logical_foreign_keys(
            &cat,
            &EngineKind::MongoDb,
            Some(&TableRef {
                schema: Some("assist".into()),
                name: "orders".into(),
            }),
            &cols,
        );
        assert_eq!(fks.len(), 2);
        assert_eq!(fks[0].column, "clientId");
        assert_eq!(fks[0].ref_table, "clients");
        assert_eq!(fks[0].ref_column, "_id");
        assert_eq!(fks[1].column, "workshop_id");
        assert_eq!(fks[1].ref_table, "workshops");
        assert_eq!(fks[1].ref_column, "_id");
    }
}
