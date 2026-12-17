//! A bounded Graphviz export of cached schema metadata. Emit numeric node IDs,
//! keep labels quoted, and never include comments, row data or DDL.
use crate::CatalogSnapshot;
use anyhow::{Result, ensure};
use std::{collections::HashMap, fmt::Write};

fn label(value: &str) -> String {
    let mut text = String::new();
    for c in value.chars().take(160) {
        match c {
            '"' | '\\' => {
                text.push('\\');
                text.push(c);
            }
            c if c.is_control() => text.push(' '),
            c => text.push(c),
        }
    }
    text
}

pub fn schema_dot(catalog: &CatalogSnapshot) -> Result<String> {
    let mut nodes = HashMap::new();
    let mut output =
        String::from("digraph schema {\n  rankdir=LR;\n  node [shape=box, style=rounded];\n");
    let mut tables = Vec::new();
    for (db_ix, db) in catalog.databases.iter().enumerate() {
        for schema in &db.schemas {
            for table in &schema.tables {
                let index = tables.len();
                ensure!(
                    index < 500,
                    "Select a smaller catalog to export at most 500 tables"
                );
                nodes.insert((db_ix, schema.name.as_str(), table.name.as_str()), index);
                tables.push((db_ix, schema, table));
                let title = [&db.name, &schema.name, &table.name]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .map(|part| label(part))
                    .collect::<Vec<_>>()
                    .join(".");
                write!(output, "  n{index} [label=\"{title}\\l")?;
                for column in &table.columns {
                    let key = if column.is_primary_key { "PK  " } else { "" };
                    write!(
                        output,
                        "{key}{}  {}\\l",
                        label(&column.name),
                        label(&column.data_type)
                    )?;
                    ensure!(output.len() <= 1024 * 1024, "Diagram exceeds 1 MiB");
                }
                output.push_str("\"];\n");
            }
        }
    }
    ensure!(!tables.is_empty(), "No tables in the current schema");
    for (index, (db_ix, schema, table)) in tables.into_iter().enumerate() {
        for fk in &table.foreign_keys {
            let target_schema = fk
                .ref_schema
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&schema.name);
            if let Some(to) = nodes.get(&(db_ix, target_schema, fk.ref_table.as_str())) {
                writeln!(
                    output,
                    "  n{index} -> n{to} [label=\"{} → {}\"];",
                    label(&fk.column),
                    label(&fk.ref_column)
                )?;
                ensure!(output.len() <= 1024 * 1024, "Diagram exceeds 1 MiB");
            }
        }
    }
    output.push_str("}\n");
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DatabaseInfo, SchemaInfo};
    #[test]
    fn quotes_names_and_resolves_within_database() {
        let schema:SchemaInfo = serde_json::from_value(serde_json::json!({
            "name":"sales","tables":[
                {"name":"orders","kind":"Table","columns":[],"triggers":[],"indexes":[],"ddl":"private text",
                    "foreign_keys":[{"name":"fk","column":"owner","ref_table":"people\"","ref_column":"id"}]},
                {"name":"people\"","kind":"Table","columns":[],"triggers":[],"indexes":[],"foreign_keys":[]}
            ],"views":[],"routines":[],"sequences":[],"key_namespaces":[]
        })).unwrap();
        let db = DatabaseInfo {
            schemas: vec![schema],
            ..Default::default()
        };
        let cat = CatalogSnapshot {
            databases: vec![db.clone(), db],
            ..Default::default()
        };
        let text = schema_dot(&cat).unwrap();
        assert!(text.contains("people\\\""));
        assert!(text.contains("n0 -> n1") && text.contains("n2 -> n3"));
        assert!(!text.contains("private text"));
    }
}
