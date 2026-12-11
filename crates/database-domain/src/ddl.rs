use crate::catalog::{ColumnInfo, IndexInfo, TableInfo, TableKind};
use crate::engine::EngineKind;

fn map_to_bson_type(data_type: &str) -> &'static str {
    let lower = data_type.trim().to_ascii_lowercase();
    if lower.contains("objectid") {
        "objectId"
    } else if lower.contains("int64") || lower.contains("bigint") || lower == "long" {
        "long"
    } else if lower.contains("int") {
        "int"
    } else if lower.contains("double") || lower.contains("float") {
        "double"
    } else if lower.contains("decimal") || lower.contains("numeric") {
        "decimal"
    } else if lower.contains("bool") {
        "bool"
    } else if lower.contains("date") || lower.contains("time") {
        "date"
    } else if lower.contains("array") {
        "array"
    } else if lower.contains("doc") || lower.contains("object") || lower.contains("json") {
        "object"
    } else if lower.contains("bin") {
        "binData"
    } else if lower == "null" {
        "null"
    } else {
        "string"
    }
}

fn json_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{}\"", s.replace('"', "\\\"")))
}

fn format_mongodb_collection_spec(
    schema: Option<&str>,
    name: &str,
    kind: TableKind,
    row_count_estimate: Option<u64>,
    columns: &[ColumnInfo],
    indexes: &[IndexInfo],
) -> String {
    let qualified = match schema {
        Some(s) if !s.trim().is_empty() => format!("{s}.{name}"),
        _ => name.to_string(),
    };
    let kind_label = match kind {
        TableKind::View | TableKind::MaterializedView => "View",
        _ => "Collection",
    };

    let mut out = String::new();
    out.push_str(&format!("// MongoDB {kind_label}: {qualified}\n"));
    if let Some(count) = row_count_estimate {
        out.push_str(&format!("// Estimated documents: {count}\n"));
    }
    out.push_str(&format!(
        "// Sampled fields: {} | Indexes: {}\n\n",
        columns.len(),
        indexes.len()
    ));

    if let Some(db) = schema
        && !db.trim().is_empty()
    {
        out.push_str(&format!("use({});\n\n", json_quote(db)));
    }

    if matches!(kind, TableKind::View | TableKind::MaterializedView) {
        out.push_str(&format!(
            "db.createView({}, \"<source_collection>\", [\n    // Aggregation pipeline stages\n]);",
            json_quote(name)
        ));
        return out;
    }

    if columns.is_empty() {
        out.push_str("// No documents sampled yet to infer document fields.\n");
        out.push_str(&format!("db.createCollection({});", json_quote(name)));
    } else {
        let required: Vec<String> = columns
            .iter()
            .filter(|c| !c.nullable || c.is_primary_key)
            .map(|c| json_quote(&c.name))
            .collect();

        out.push_str(&format!("db.createCollection({}, {{\n", json_quote(name)));
        out.push_str("    validator: {\n");
        out.push_str("        $jsonSchema: {\n");
        out.push_str("            bsonType: \"object\",\n");
        if !required.is_empty() {
            out.push_str(&format!("            required: [{}],\n", required.join(", ")));
        }
        out.push_str("            properties: {\n");
        for (ix, col) in columns.iter().enumerate() {
            let comma = if ix + 1 < columns.len() { "," } else { "" };
            let bson_ty = map_to_bson_type(&col.data_type);
            let comment = col
                .comment
                .as_deref()
                .map(|c| format!(", description: {}", json_quote(c)))
                .unwrap_or_default();
            out.push_str(&format!(
                "                {}: {{ bsonType: {}{} }}{comma}\n",
                json_quote(&col.name),
                json_quote(bson_ty),
                comment
            ));
        }
        out.push_str("            }\n");
        out.push_str("        }\n");
        out.push_str("    }\n");
        out.push_str("});");
    }

    for idx in indexes {
        if idx.name == "_id_" && !idx.columns.is_empty() {
            out.push_str("\n\n// Default primary index: _id_");
            continue;
        }
        let key_entries: Vec<String> = if idx.columns.is_empty() {
            vec!["\"_id\": 1".to_string()]
        } else {
            idx.columns
                .iter()
                .map(|raw| {
                    if let Some((field, dir)) = raw.rsplit_once(':') {
                        let clean_dir = dir.trim();
                        let val = if clean_dir == "1" || clean_dir == "-1" {
                            clean_dir.to_string()
                        } else {
                            json_quote(clean_dir)
                        };
                        format!("{}: {val}", json_quote(field.trim()))
                    } else {
                        format!("{}: 1", json_quote(raw.trim()))
                    }
                })
                .collect()
        };
        let mut opts = vec![format!("name: {}", json_quote(&idx.name))];
        if idx.unique {
            opts.push("unique: true".to_string());
        }
        if let Some(ty) = idx.index_type.as_deref()
            && !ty.eq_ignore_ascii_case("BTREE")
            && !ty.eq_ignore_ascii_case("UNIQUE")
        {
            opts.push(format!("/* indexType: {ty} */"));
        }
        out.push_str(&format!(
            "\n\ndb.getCollection({}).createIndex(\n    {{ {} }},\n    {{ {} }}\n);",
            json_quote(name),
            key_entries.join(", "),
            opts.join(", ")
        ));
    }

    out
}

fn format_redis_keyspace_spec(
    engine: &EngineKind,
    schema: Option<&str>,
    name: &str,
    row_count_estimate: Option<u64>,
    columns: &[ColumnInfo],
) -> String {
    let mut out = format!(
        "# {} Keyspace Pattern: {name}\n# Logical DB: {}\n",
        engine.display_name(),
        schema.unwrap_or("db0")
    );
    if let Some(count) = row_count_estimate {
        out.push_str(&format!("# Sampled matching keys: {count}\n"));
    }
    if !columns.is_empty() {
        let fields: Vec<String> = columns
            .iter()
            .map(|c| format!("{}: {}", c.name, c.data_type))
            .collect();
        out.push_str(&format!("# Observed structure: {}\n", fields.join(", ")));
    }
    out.push_str(&format!(
        "\nSCAN 0 MATCH {name} COUNT 100\nTYPE {name}\nTTL {name}\nMEMORY USAGE {name}"
    ));
    out
}

#[derive(Debug, Clone)]
pub struct TableDesignerDraft {
    pub schema: Option<String>,
    pub name: String,
    pub columns: Vec<ColumnInfo>,
    pub if_not_exists: bool,
}

impl TableDesignerDraft {
    pub fn sample(engine: &EngineKind) -> Self {
        let int_pk = match engine {
            EngineKind::PostgreSql => "BIGSERIAL",
            EngineKind::MySql | EngineKind::MariaDb => "BIGINT AUTO_INCREMENT",
            EngineKind::SqlServer => "BIGINT IDENTITY(1,1)",
            EngineKind::ClickHouse => "UInt64",
            EngineKind::MongoDb => "ObjectId",
            _ => "INTEGER",
        };
        let ts_type = match engine {
            EngineKind::SqlServer => "DATETIME2",
            EngineKind::ClickHouse => "DateTime",
            EngineKind::MongoDb => "DateTime",
            _ => "TIMESTAMP",
        };
        Self {
            schema: if engine.supports_schemas() {
                Some(match engine {
                    EngineKind::SqlServer => "dbo".to_string(),
                    EngineKind::MongoDb => "app".to_string(),
                    _ => "public".to_string(),
                })
            } else {
                None
            },
            name: if matches!(engine, EngineKind::MongoDb) {
                "new_collection".to_string()
            } else {
                "new_table".to_string()
            },
            if_not_exists: !matches!(engine, EngineKind::SqlServer),
            columns: vec![
                ColumnInfo {
                    name: if matches!(engine, EngineKind::MongoDb) {
                        "_id".to_string()
                    } else {
                        "id".to_string()
                    },
                    data_type: int_pk.to_string(),
                    nullable: false,
                    default_value: None,
                    is_primary_key: true,
                    is_unique: true,
                    auto_increment: !matches!(engine, EngineKind::MongoDb),
                    comment: Some("Primary identifier".to_string()),
                },
                ColumnInfo {
                    name: "name".to_string(),
                    data_type: if matches!(engine, EngineKind::MongoDb) {
                        "String".to_string()
                    } else {
                        "VARCHAR(255)".to_string()
                    },
                    nullable: false,
                    default_value: None,
                    is_primary_key: false,
                    is_unique: false,
                    auto_increment: false,
                    comment: None,
                },
                ColumnInfo {
                    name: "created_at".to_string(),
                    data_type: ts_type.to_string(),
                    nullable: false,
                    default_value: Some("CURRENT_TIMESTAMP".to_string()),
                    is_primary_key: false,
                    is_unique: false,
                    auto_increment: false,
                    comment: None,
                },
            ],
        }
    }

    pub fn build_create_table_sql(&self, engine: &EngineKind) -> String {
        if matches!(engine, EngineKind::MongoDb) {
            return format_mongodb_collection_spec(
                self.schema.as_deref(),
                &self.name,
                TableKind::Collection,
                None,
                &self.columns,
                &[],
            );
        }
        if matches!(engine, EngineKind::Redis | EngineKind::Valkey) {
            return format_redis_keyspace_spec(
                engine,
                self.schema.as_deref(),
                &self.name,
                None,
                &self.columns,
            );
        }

        let table_ident = engine.quote_table_ref(self.schema.as_deref(), &self.name);
        let ine = if self.if_not_exists && !matches!(engine, EngineKind::SqlServer) {
            "IF NOT EXISTS "
        } else {
            ""
        };
        let mut lines = Vec::new();
        let mut pks = Vec::new();

        for col in &self.columns {
            let mut def = format!("    {} {}", engine.quote_identifier(&col.name), col.data_type);
            if matches!(engine, EngineKind::Sqlite | EngineKind::LibSql)
                && col.is_primary_key
                && col.auto_increment
            {
                def.push_str(" PRIMARY KEY AUTOINCREMENT");
            } else {
                if !col.nullable {
                    def.push_str(" NOT NULL");
                }
                if let Some(default) = &col.default_value
                    && !default.trim().is_empty()
                {
                    def.push_str(&format!(" DEFAULT {default}"));
                }
                if col.is_unique && !col.is_primary_key {
                    def.push_str(" UNIQUE");
                }
                if col.is_primary_key {
                    pks.push(engine.quote_identifier(&col.name));
                }
            }
            lines.push(def);
        }

        if !pks.is_empty() {
            lines.push(format!("    PRIMARY KEY ({})", pks.join(", ")));
        }

        let body = if lines.is_empty() {
            "    -- No columns introspected for this object".to_string()
        } else {
            lines.join(",\n")
        };

        let mut sql = format!("CREATE TABLE {ine}{table_ident} (\n{body}\n)");
        if matches!(engine, EngineKind::ClickHouse) {
            let order_by = if pks.is_empty() {
                "tuple()".to_string()
            } else {
                pks.join(", ")
            };
            sql.push_str(&format!("\nENGINE = MergeTree()\nORDER BY ({order_by})"));
        }
        sql.push(';');
        sql
    }
}

pub fn synthesize_table_ddl(engine: &EngineKind, table: &TableInfo) -> String {
    if let Some(native_ddl) = &table.ddl
        && !native_ddl.trim().is_empty()
    {
        return native_ddl.clone();
    }
    if matches!(engine, EngineKind::MongoDb) || table.kind == TableKind::Collection {
        return format_mongodb_collection_spec(
            table.schema.as_deref(),
            &table.name,
            table.kind,
            table.row_count_estimate,
            &table.columns,
            &table.indexes,
        );
    }
    if matches!(engine, EngineKind::Redis | EngineKind::Valkey) {
        return format_redis_keyspace_spec(
            engine,
            table.schema.as_deref(),
            &table.name,
            table.row_count_estimate,
            &table.columns,
        );
    }

    let draft = TableDesignerDraft {
        schema: table.schema.clone(),
        name: table.name.clone(),
        columns: table.columns.clone(),
        if_not_exists: true,
    };
    let mut ddl = draft.build_create_table_sql(engine);
    for idx in &table.indexes {
        let uniq = if idx.unique { "UNIQUE " } else { "" };
        let cols: Vec<String> = idx
            .columns
            .iter()
            .map(|c| engine.quote_identifier(c))
            .collect();
        ddl.push_str(&format!(
            "\n\nCREATE {uniq}INDEX {} ON {} ({});",
            engine.quote_identifier(&idx.name),
            engine.quote_table_ref(table.schema.as_deref(), &table.name),
            cols.join(", ")
        ));
    }
    for fk in &table.foreign_keys {
        ddl.push_str(&format!(
            "\n-- FK {}: {} -> {}({})",
            fk.name,
            fk.column,
            engine.quote_table_ref(fk.ref_schema.as_deref(), &fk.ref_table),
            fk.ref_column
        ));
    }
    ddl
}

pub fn routine_template(engine: &EngineKind, name: &str) -> String {
    match engine {
        EngineKind::PostgreSql => format!(
            "CREATE OR REPLACE PROCEDURE public.{name}(IN p_limit INTEGER DEFAULT 50)\n\
             LANGUAGE plpgsql\n\
             AS $$\n\
             BEGIN\n    \
                 RAISE NOTICE 'Running {name} with limit %', p_limit;\n\
             END;\n\
             $$;"
        ),
        EngineKind::MySql | EngineKind::MariaDb => format!(
            "DELIMITER //\n\
             CREATE PROCEDURE `{name}`(IN p_limit INT)\n\
             BEGIN\n    \
                 SELECT p_limit AS active_limit;\n\
             END //\n\
             DELIMITER ;"
        ),
        EngineKind::SqlServer => format!(
            "CREATE OR ALTER PROCEDURE dbo.{name}\n    \
                 @Limit INT = 50\n\
             AS\n\
             BEGIN\n    \
                 SET NOCOUNT ON;\n    \
                 SELECT TOP (@Limit) * FROM sys.tables;\n\
             END;"
        ),
        EngineKind::DuckDb => format!(
            "CREATE OR REPLACE MACRO {name}(x) AS (x * 2);"
        ),
        EngineKind::MongoDb => format!(
            "// MongoDB Aggregation Pipeline Template: {name}\n\
             db.getCollection(\"{name}\").aggregate([\n    \
                 {{ $match: {{}} }},\n    \
                 {{ $limit: 50 }}\n\
             ]);"
        ),
        EngineKind::Redis | EngineKind::Valkey => format!(
            "# {} Command Template: {name}\n\
             SCAN 0 MATCH * COUNT 100"
        , engine.display_name()),
        _ => format!(
            "-- Views & Triggers template for {}\n\
             CREATE VIEW IF NOT EXISTS {name}_view AS\n\
             SELECT 1 AS ok;",
            engine.display_name()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mongodb_empty_collection_emits_valid_create_collection_not_create_table() {
        let table = TableInfo {
            schema: Some("assist".into()),
            name: "bank_ledger_meta".into(),
            kind: TableKind::Collection,
            row_count_estimate: Some(0),
            columns: vec![],
            indexes: vec![IndexInfo {
                name: "_id_".into(),
                columns: vec!["_id:1".into()],
                unique: true,
                index_type: Some("UNIQUE".into()),
            }],
            foreign_keys: vec![],
            triggers: vec![],
            ddl: None,
        };
        let out = synthesize_table_ddl(&EngineKind::MongoDb, &table);
        assert!(!out.contains("CREATE TABLE"), "unexpected SQL DDL: {out}");
        assert!(out.contains("use(\"assist\");"));
        assert!(out.contains("db.createCollection(\"bank_ledger_meta\");"));
        assert!(out.contains("_id_"));
    }

    #[test]
    fn mongodb_sampled_collection_emits_json_schema_and_indexes() {
        let table = TableInfo {
            schema: Some("assist".into()),
            name: "users".into(),
            kind: TableKind::Collection,
            row_count_estimate: Some(42),
            columns: vec![
                ColumnInfo {
                    name: "_id".into(),
                    data_type: "ObjectId".into(),
                    nullable: true,
                    default_value: None,
                    is_primary_key: true,
                    is_unique: true,
                    auto_increment: false,
                    comment: None,
                },
                ColumnInfo {
                    name: "email".into(),
                    data_type: "String".into(),
                    nullable: true,
                    default_value: None,
                    is_primary_key: false,
                    is_unique: false,
                    auto_increment: false,
                    comment: None,
                },
            ],
            indexes: vec![IndexInfo {
                name: "email_unique".into(),
                columns: vec!["email:1".into()],
                unique: true,
                index_type: Some("UNIQUE".into()),
            }],
            foreign_keys: vec![],
            triggers: vec![],
            ddl: None,
        };
        let out = synthesize_table_ddl(&EngineKind::MongoDb, &table);
        assert!(out.contains("$jsonSchema"));
        assert!(out.contains("bsonType: \"objectId\""));
        assert!(out.contains("createIndex("));
        assert!(out.contains("unique: true"));
    }

    #[test]
    fn redis_keyspace_emits_redis_commands_instead_of_create_table() {
        let table = TableInfo {
            schema: Some("db0".into()),
            name: "session:*".into(),
            kind: TableKind::Table,
            row_count_estimate: Some(12),
            columns: vec![],
            indexes: vec![],
            foreign_keys: vec![],
            triggers: vec![],
            ddl: None,
        };
        let out = synthesize_table_ddl(&EngineKind::Redis, &table);
        assert!(!out.contains("CREATE TABLE"));
        assert!(out.contains("SCAN 0 MATCH session:* COUNT 100"));
    }
}
