use database_domain::{CatalogSnapshot, DatabaseInfo, ForeignKeyInfo, SchemaInfo, TableInfo};
use std::sync::Arc;
use uuid::Uuid;

// Keep a stable view if a background refresh replaces the active catalog.
// Only coordinates are retained. Names and column metadata stay in the snapshot.
const ROW_LIMIT: usize = 8192;

struct Position {
    db: usize,
    schema: usize,
    table: usize,
    key: usize,
}

pub(super) struct Diagram {
    pub connection: Uuid,
    pub snapshot: Arc<CatalogSnapshot>,
    positions: Vec<Position>,
    pub truncated: bool,
}

pub(super) struct Relationship<'a> {
    pub db: &'a DatabaseInfo,
    pub schema: &'a SchemaInfo,
    pub table: &'a TableInfo,
    pub key: Option<&'a ForeignKeyInfo>,
}

impl Diagram {
    pub fn new(connection: Uuid, snapshot: Arc<CatalogSnapshot>) -> Self {
        let mut positions = Vec::new();
        let mut truncated = false;
        'catalog: for (db, database) in snapshot.databases.iter().enumerate() {
            for (schema, namespace) in database.schemas.iter().enumerate() {
                for (table, source) in namespace.tables.iter().enumerate() {
                    for key in 0..source.foreign_keys.len().max(1) {
                        if positions.len() == ROW_LIMIT {
                            truncated = true;
                            break 'catalog;
                        }
                        positions.push(Position {
                            db,
                            schema,
                            table,
                            key,
                        });
                    }
                }
            }
        }
        Self {
            connection,
            snapshot,
            positions,
            truncated,
        }
    }

    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn get(&self, index: usize) -> Option<Relationship<'_>> {
        let pos = self.positions.get(index)?;
        let db = &self.snapshot.databases[pos.db];
        let schema = &db.schemas[pos.schema];
        let table = &schema.tables[pos.table];
        Some(Relationship {
            db,
            schema,
            table,
            key: table.foreign_keys.get(pos.key),
        })
    }
}

impl<'a> Relationship<'a> {
    pub fn source_label(&self) -> String {
        qualify(&self.db.name, &self.schema.name, &self.table.name)
    }

    fn target_schema(&self, fk: &'a ForeignKeyInfo) -> &'a str {
        fk.ref_schema
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.schema.name)
    }

    pub fn target_label(&self, fk: &'a ForeignKeyInfo) -> String {
        qualify(&self.db.name, self.target_schema(fk), &fk.ref_table)
    }

    pub fn target(&self) -> Option<&'a TableInfo> {
        let fk = self.key?;
        self.db
            .schemas
            .iter()
            .find(|s| s.name == self.target_schema(fk))?
            .tables
            .iter()
            .find(|t| t.name == fk.ref_table)
    }
}

fn qualify(db: &str, schema: &str, table: &str) -> String {
    [db, schema, table]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> CatalogSnapshot {
        let schema: SchemaInfo = serde_json::from_value(serde_json::json!({
            "name":"shop","tables":[
                {"name":"orders","kind":"Table","columns":[],"triggers":[],"indexes":[],
                 "foreign_keys":[{"name":"fk","column":"owner","ref_schema":"","ref_table":"users","ref_column":"id"}]},
                {"name":"users","kind":"Table","columns":[],"triggers":[],"indexes":[],"foreign_keys":[]}
            ],"views":[],"routines":[],"sequences":[],"key_namespaces":[]
        })).unwrap();
        let mut db = DatabaseInfo {
            name: "east".into(),
            schemas: vec![schema],
            ..Default::default()
        };
        let mut databases = vec![db.clone()];
        db.name = "west".into();
        db.schemas[0].tables[1].ddl = Some("west users".into());
        databases.push(db);
        CatalogSnapshot {
            databases,
            ..Default::default()
        }
    }

    #[test]
    fn same_named_tables_stay_in_their_database() {
        let graph = Diagram::new(Uuid::nil(), Arc::new(catalog()));
        assert_eq!(graph.len(), 4);
        let west = graph.get(2).unwrap();
        assert_eq!(west.source_label(), "west.shop.orders");
        assert_eq!(west.target().unwrap().ddl.as_deref(), Some("west users"));
        assert!(graph.get(3).unwrap().key.is_none());
        assert!(graph.get(4).is_none());
    }

    #[test]
    fn unresolved_links_and_large_catalogs_are_bounded() {
        let mut cat = catalog();
        let tables = &mut cat.databases[0].schemas[0].tables;
        tables.pop();
        let keys = &mut tables[0].foreign_keys;
        keys.resize(ROW_LIMIT + 1, keys[0].clone());
        let graph = Diagram::new(Uuid::nil(), Arc::new(cat));
        assert!(graph.get(0).unwrap().target().is_none());
        assert!(graph.truncated);
        assert_eq!(graph.len(), ROW_LIMIT);
    }
}
