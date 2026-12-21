pub mod catalog;
pub mod connection;
pub mod ddl;
pub mod diagram;
pub mod engine;
pub mod intelligence;
pub mod mutation;
pub mod preview;
pub mod result;
mod table_preview;
pub mod value;

pub use catalog::*;
pub use connection::*;
pub use ddl::*;
pub use diagram::*;
pub use engine::*;
pub use intelligence::*;
pub use mutation::*;
pub use preview::*;
pub use result::*;
pub use table_preview::table_preview_sql;
pub use value::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_connection_uris_across_engines() {
        let pg = EngineKind::parse_connection_uri("postgres://alice:secret@db.local:5433/prod")
            .expect("pg uri");
        assert_eq!(pg.engine, EngineKind::PostgreSql);
        assert_eq!(pg.host, "db.local");
        assert_eq!(pg.port, Some(5433));
        assert_eq!(pg.database, "prod");
        assert_eq!(pg.username, "alice");
        assert_eq!(pg.password, "secret");

        let valkey = EngineKind::parse_connection_uri("valkeys://cache.internal:6379/2")
            .expect("valkey uri");
        assert_eq!(valkey.engine, EngineKind::Valkey);
        assert_eq!(valkey.tls_mode, TlsMode::Require);
        assert_eq!(valkey.database, "2");
    }

    #[test]
    fn staged_multi_cell_and_multi_row_edits_generate_valid_sql() {
        let cols = vec![
            ColumnMeta {
                name: "id".to_string(),
                data_type: "INTEGER".to_string(),
                nullable: false,
                is_primary_key: true,
                is_foreign_key: false,
                auto_increment: true,
                default_expr: None,
            },
            ColumnMeta::simple("status", "TEXT"),
            ColumnMeta::simple("score", "INTEGER"),
        ];
        let mut grid = GridData::new(3);
        grid.push_row(vec![Value::I64(1), Value::Text("draft".into()), Value::I64(10)]);
        grid.push_row(vec![Value::I64(2), Value::Text("draft".into()), Value::I64(20)]);
        grid.push_row(vec![Value::I64(3), Value::Text("archived".into()), Value::I64(30)]);

        let mut selection = GridSelection::default();
        selection.select_single_cell(CellCoord::new(0, 1));
        selection.extend_cell_range(CellCoord::new(1, 1));
        let coords = selection.all_selected_cells(3);
        assert_eq!(coords.len(), 2);

        let mut staged = StagedChanges::default();
        staged.stage_batch_edit(&coords, Value::Text("active".into()));
        staged.stage_delete_rows(&[2]);

        let sqls = staged
            .build_sql_statements(
                &EngineKind::PostgreSql,
                &TableRef::new(Some("public".into()), "items"),
                &cols,
                &grid,
            )
            .expect("sql statements");

        assert_eq!(sqls.len(), 3);
        assert_eq!(
            sqls[0],
            "UPDATE \"public\".\"items\" SET \"status\" = 'active' WHERE \"id\" = 1;"
        );
        assert_eq!(
            sqls[1],
            "UPDATE \"public\".\"items\" SET \"status\" = 'active' WHERE \"id\" = 2;"
        );
        assert_eq!(sqls[2], "DELETE FROM \"public\".\"items\" WHERE \"id\" = 3;");
    }

    #[test]
    fn sql_autocomplete_resolves_table_aliases() {
        let cat = CatalogSnapshot {
            server_version: "16.2".into(),
            server_product: "PostgreSQL".into(),
            databases: vec![DatabaseInfo {
                name: "app".into(),
                schemas: vec![SchemaInfo {
                    name: "public".into(),
                    tables: vec![TableInfo {
                        schema: Some("public".into()),
                        name: "users".into(),
                        kind: TableKind::Table,
                        row_count_estimate: Some(100),
                        columns: vec![
                            ColumnInfo {
                                name: "id".into(),
                                data_type: "bigint".into(),
                                nullable: false,
                                default_value: None,
                                is_primary_key: true,
                                is_unique: true,
                                auto_increment: true,
                                comment: None,
                            },
                            ColumnInfo {
                                name: "email".into(),
                                data_type: "text".into(),
                                nullable: false,
                                default_value: None,
                                is_primary_key: false,
                                is_unique: true,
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
            ..Default::default()
        };

        let query = "SELECT u.em FROM users u";
        let items = suggest_completions(
            &EngineKind::PostgreSql,
            Some(&cat),
            query,
            "SELECT u.em".len(),
            &[],
        );
        assert!(items.iter().any(|item| item.label == "email"));
    }

    #[test]
    fn sql_autocomplete_resolves_backtick_qualified_table_and_ranks_columns_first() {
        let cat = CatalogSnapshot {
            server_version: "8.0".into(),
            server_product: "MySQL".into(),
            databases: vec![DatabaseInfo {
                name: "galaxy".into(),
                schemas: vec![SchemaInfo {
                    name: "galaxy".into(),
                    tables: vec![
                        TableInfo {
                            schema: Some("galaxy".into()),
                            name: "admin".into(),
                            kind: TableKind::Table,
                            row_count_estimate: Some(12),
                            columns: vec![
                                ColumnInfo {
                                    name: "currentMobileNo".into(),
                                    data_type: "varchar(20)".into(),
                                    nullable: true,
                                    default_value: None,
                                    is_primary_key: false,
                                    is_unique: false,
                                    auto_increment: false,
                                    comment: None,
                                },
                                ColumnInfo {
                                    name: "newMobileNo".into(),
                                    data_type: "varchar(20)".into(),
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
                        },
                        TableInfo {
                            schema: Some("galaxy".into()),
                            name: "mobile_number_changes".into(),
                            kind: TableKind::Table,
                            row_count_estimate: Some(100),
                            columns: vec![],
                            indexes: vec![],
                            foreign_keys: vec![],
                            triggers: vec![],
                            ddl: None,
                        },
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };

        let query = "SELECT * FROM `galaxy`.`admin` where mobile LIMIT 500;";
        let cursor = "SELECT * FROM `galaxy`.`admin` where mobile".len();
        let items = suggest_completions(&EngineKind::MySql, Some(&cat), query, cursor, &[]);
        let top_labels: Vec<&str> = items.iter().take(3).map(|i| i.label.as_str()).collect();
        assert!(
            top_labels[0] == "currentMobileNo" || top_labels[0] == "newMobileNo",
            "expected admin columns ahead of unrelated tables, got {top_labels:?}"
        );
        assert!(top_labels.contains(&"currentMobileNo"));
        assert!(top_labels.contains(&"newMobileNo"));
    }

    #[test]
    fn sql_formatter_and_fk_relations_work() {
        let formatted = format_sql_pretty(
            "select id, full_name from customers left join orders on orders.customer_id = customers.id where tier = 'pro' order by id desc limit 10;",
        );
        assert!(formatted.contains("SELECT"));
        assert!(formatted.contains("LEFT JOIN"));
        assert!(formatted.contains("ORDER BY"));

        let cat = CatalogSnapshot {
            databases: vec![DatabaseInfo {
                name: "db".into(),
                schemas: vec![SchemaInfo {
                    name: "main".into(),
                    tables: vec![TableInfo {
                        schema: Some("main".into()),
                        name: "orders".into(),
                        kind: TableKind::Table,
                        row_count_estimate: Some(10),
                        columns: vec![],
                        indexes: vec![],
                        foreign_keys: vec![ForeignKeyInfo {
                            name: "fk_orders_cust".into(),
                            column: "customer_id".into(),
                            ref_schema: Some("main".into()),
                            ref_table: "customers".into(),
                            ref_column: "id".into(),
                            on_update: None,
                            on_delete: Some("CASCADE".into()),
                        }],
                        triggers: vec![],
                        ddl: None,
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let inbound = cat.inbound_foreign_keys(Some("main"), "customers");
        assert_eq!(inbound.len(), 1);
        assert_eq!(inbound[0].0, "main.orders");
        assert_eq!(inbound[0].1.column, "customer_id");
    }

    #[test]
    fn staged_edit_unstage_and_semantic_equality_preserve_clean_state() {
        let j1 = Value::Json("{\"a\":1,\"b\":\"ok\"}".into());
        let j2 = Value::Json("{\n  \"b\": \"ok\",\n  \"a\": 1\n}".into());
        assert!(j1.semantically_eq(&j2));
        assert!(Value::F64(42.0).semantically_eq(&Value::F64(42.0)));
        assert!(!Value::Null.semantically_eq(&Value::Text("".into())));

        let mut staged = StagedChanges::default();
        let coord = CellCoord::new(0, 1);
        staged.stage_cell_edit(coord, Value::Text("edited".into()));
        assert_eq!(staged.change_count(), 1);
        staged.unstage_cell_edit(coord);
        assert_eq!(staged.change_count(), 0);
        assert!(staged.is_empty());
        assert!(staged.undo());
        assert_eq!(staged.change_count(), 1);
    }

    #[test]
    fn legacy_catalog_snapshot_json_deserializes_with_defaults() {
        let legacy_json = r#"{
            "server_version": "16.0",
            "server_product": "PostgreSQL",
            "databases": [{
                "name": "app",
                "schemas": [{
                    "name": "public",
                    "tables": [],
                    "views": [],
                    "routines": [],
                    "sequences": [],
                    "key_namespaces": []
                }]
            }]
        }"#;
        let parsed: CatalogSnapshot = serde_json::from_str(legacy_json).expect("legacy catalog");
        assert_eq!(parsed.databases.len(), 1);
        assert!(parsed.roles.is_empty());
        assert!(parsed.databases[0].extensions.is_empty());
        assert!(parsed.databases[0].schemas[0].data_types.is_empty());
    }
}
