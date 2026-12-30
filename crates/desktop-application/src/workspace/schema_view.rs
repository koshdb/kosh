mod layout;
mod view;
pub(super) use view::Chart;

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
    [db, if schema == db { "" } else { schema }, table]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn catalog() -> CatalogSnapshot {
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

#[cfg(test)]
mod layout_tests {
    use super::{layout::*, *};
    use database_domain::ColumnInfo;

    fn model() -> CatalogSnapshot {
        let mut c = super::tests::catalog();
        for db in &mut c.databases {
            for t in &mut db.schemas[0].tables {
                t.columns = (0..20)
                    .map(|i| ColumnInfo {
                        name: match i {
                            0 => "id".into(),
                            19 => "owner".into(),
                            _ => format!("col_{i}"),
                        },
                        data_type: "INT".into(),
                        nullable: false,
                        default_value: None,
                        is_primary_key: i == 0,
                        is_unique: false,
                        auto_increment: false,
                        comment: None,
                    })
                    .collect();
            }
        }
        c
    }

    #[test]
    fn references_resolve_both_directions_and_pin_columns_in_wide_tables() {
        let graph = Diagram::new(Uuid::nil(), Arc::new(model()));
        let index = Index::new(&graph);
        assert_eq!(index.matches("WEST.shop"), [2, 3]);
        let row = index.start(
            &graph,
            Some(&(graph.connection, Some("shop".into()), "users".into())),
        );
        assert_eq!(row, 1);
        let layout = Layout::new(&graph, &index, row);
        assert_eq!(layout.cards.len(), 2);
        assert_eq!(layout.edges.len(), 1);
        let [a, _, _, b] = layout.route(&layout.edges[0]);
        assert_eq!(a.y, layout.cards[1].anchor(Some(19)));
        assert_eq!(b.y, layout.cards[0].anchor(Some(0)));
        assert!(a.x < b.x);
        assert!(layout.cards[1].fields.contains(&19));
        assert_eq!(layout.cards[1].hidden, 12);
        assert_eq!(index.rows[2].target, Some(3));
    }

    #[test]
    fn cross_schema_and_missing_targets_never_fall_back_to_wrong_table() {
        let mut c = model();
        let db = &mut c.databases[0];
        let mut schema = db.schemas[0].clone();
        schema.name = "other".into();
        let keys = &mut db.schemas[0].tables[0].foreign_keys;
        keys[0].ref_schema = Some("other".into());
        keys.push(keys[0].clone());
        keys[1].ref_schema = Some("missing".into());
        db.schemas.push(schema);
        let graph = Diagram::new(Uuid::nil(), Arc::new(c));
        let index = Index::new(&graph);
        assert_eq!(index.next_key(0, true), 1);
        assert_eq!(index.next_key(1, false), 0);
        assert_eq!(index.rows[0].target, Some(3));
        assert!(index.rows[1].target.is_none());
        let layout = Layout::new(&graph, &index, 0);
        assert!(layout.cards.iter().all(|c| c.id != 1));
    }

    #[test]
    fn many_foreign_keys_prioritize_selected_link_and_fit_bounds() {
        let mut c = model();
        let tables = &mut c.databases[0].schemas[0].tables;
        for i in 0..80 {
            let mut t = tables[1].clone();
            t.name = format!("users_{i}");
            let mut fk = tables[0].foreign_keys[0].clone();
            fk.ref_table = t.name.clone();
            tables[0].foreign_keys.push(fk);
            tables.push(t);
        }
        let graph = Diagram::new(Uuid::nil(), Arc::new(c));
        let index = Index::new(&graph);
        let layout = Layout::new(&graph, &index, 80);
        assert_eq!(layout.edges[0].row, 80);
        assert_eq!(layout.cards[1].id, 81);
        assert_eq!(layout.cards[0].center().y, layout.cards[1].center().y);
        assert!(layout.cards.len() < 80);
        let vp = Pt { x: 800., y: 600. };
        let mut cam = layout.fit(vp);
        for (i, card) in layout.cards.iter().enumerate() {
            let a = cam.project(card.origin, vp);
            let b = cam.project(card.origin.offset(WIDTH, card.height()), vp);
            assert!(a.x >= 0. && a.y >= 0. && b.x <= vp.x && b.y <= vp.y);
            for other in &layout.cards[..i] {
                assert!(
                    (card.origin.x - other.origin.x).abs() >= WIDTH
                        || card.origin.y >= other.origin.y + other.height()
                        || other.origin.y >= card.origin.y + card.height()
                );
            }
        }
        let p = layout.cards[1].center();
        let anchor = cam.project(p, vp);
        cam.zoom(2., anchor, vp);
        let next = cam.project(p, vp);
        assert!((anchor.x - next.x).abs() < 0.001 && (anchor.y - next.y).abs() < 0.001);
    }

    #[test]
    fn unrelated_tables_share_a_grid_without_synthetic_edges() {
        let mut c = model();
        c.databases[0].schemas[0].tables[0].foreign_keys.clear();
        let graph = Diagram::new(Uuid::nil(), Arc::new(c));
        let layout = Layout::new(&graph, &Index::new(&graph), 1);
        assert_eq!(layout.cards.len(), 2);
        assert_ne!(layout.cards[0].origin.x, layout.cards[1].origin.x);
        assert!(layout.edges.is_empty());
    }

    #[test]
    fn recursive_links_and_saturated_graphs_remain_navigable() {
        let mut c = model();
        let keys = &mut c.databases[0].schemas[0].tables[0].foreign_keys;
        keys[0].ref_table = "orders".into();
        keys[0].ref_column = "owner".into();
        keys.resize(150, keys[0].clone());
        let graph = Diagram::new(Uuid::nil(), Arc::new(c));
        let index = Index::new(&graph);
        let layout = Layout::new(&graph, &index, 149);
        assert_eq!(layout.cards.len(), 1);
        assert!(layout.clipped);
        assert_eq!(layout.edges.len(), 96);
        assert_eq!(layout.edges[0].row, 149);
        let [a, b, _, d] = layout.route(&layout.edges[0]);
        assert!(b.x > a.x && a.y != d.y);
        assert_eq!(index.matches("  EAST.shop.orders "), [0]);
        assert_eq!(index.next_key(149, false), 0);
    }

    #[test]
    fn empty_and_duplicate_catalog_entries_have_no_phantom_targets() {
        let graph = Diagram::new(Uuid::nil(), Arc::default());
        let index = Index::new(&graph);
        assert!(Layout::new(&graph, &index, 0).cards.is_empty());

        let mut c = model();
        let tables = &mut c.databases[0].schemas[0].tables;
        tables.push(tables[1].clone());
        let graph = Diagram::new(Uuid::nil(), Arc::new(c));
        let index = Index::new(&graph);
        assert!(index.rows[0].target.is_none());
        assert!(Layout::new(&graph, &index, 0).edges.is_empty());
    }
}
