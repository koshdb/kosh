use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CatalogSnapshot {
    pub server_version: String,
    pub server_product: String,
    pub databases: Vec<DatabaseInfo>,
    #[serde(default)]
    pub roles: Vec<RoleInfo>,
}

impl CatalogSnapshot {
    pub fn find_table(&self, schema: Option<&str>, name: &str) -> Option<&TableInfo> {
        for db in &self.databases {
            for s in &db.schemas {
                if let Some(target_schema) = schema
                    && !target_schema.is_empty()
                    && !s.name.eq_ignore_ascii_case(target_schema)
                {
                    continue;
                }
                if let Some(t) = s.tables.iter().find(|t| t.name.eq_ignore_ascii_case(name)) {
                    return Some(t);
                }
                if let Some(v) = s.views.iter().find(|v| v.name.eq_ignore_ascii_case(name)) {
                    return Some(v);
                }
            }
        }
        None
    }

    pub fn all_tables(&self) -> Vec<(&str, &TableInfo)> {
        let mut out = Vec::new();
        for db in &self.databases {
            for s in &db.schemas {
                for t in &s.tables {
                    out.push((s.name.as_str(), t));
                }
                for v in &s.views {
                    out.push((s.name.as_str(), v));
                }
            }
        }
        out
    }

    pub fn all_routines(&self) -> Vec<(&str, &RoutineInfo)> {
        let mut out = Vec::new();
        for db in &self.databases {
            for s in &db.schemas {
                for r in &s.routines {
                    out.push((s.name.as_str(), r));
                }
            }
        }
        out
    }

    pub fn inbound_foreign_keys(
        &self,
        target_schema: Option<&str>,
        target_table: &str,
    ) -> Vec<(String, ForeignKeyInfo)> {
        let mut out = Vec::new();
        for (schema, t) in self.all_tables() {
            for fk in &t.foreign_keys {
                let table_matches = fk.ref_table.eq_ignore_ascii_case(target_table);
                let schema_matches = match (target_schema, fk.ref_schema.as_deref()) {
                    (Some(ts), Some(rs)) if !ts.is_empty() && !rs.is_empty() => {
                        ts.eq_ignore_ascii_case(rs)
                    }
                    _ => true,
                };
                if table_matches && schema_matches {
                    let src = if schema.is_empty() {
                        t.name.clone()
                    } else {
                        format!("{schema}.{}", t.name)
                    };
                    out.push((src, fk.clone()));
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DatabaseInfo {
    pub name: String,
    pub schemas: Vec<SchemaInfo>,
    #[serde(default)]
    pub extensions: Vec<ExtensionInfo>,
    #[serde(default)]
    pub event_triggers: Vec<EventTriggerInfo>,
    #[serde(default)]
    pub events: Vec<DbEventInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SchemaInfo {
    pub name: String,
    pub tables: Vec<TableInfo>,
    pub views: Vec<TableInfo>,
    pub routines: Vec<RoutineInfo>,
    pub sequences: Vec<SequenceInfo>,
    pub key_namespaces: Vec<KeyNamespaceInfo>,
    #[serde(default)]
    pub data_types: Vec<DataTypeInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TableKind {
    Table,
    View,
    MaterializedView,
    Collection,
    ExternalTable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableInfo {
    pub schema: Option<String>,
    pub name: String,
    pub kind: TableKind,
    pub row_count_estimate: Option<u64>,
    pub columns: Vec<ColumnInfo>,
    pub indexes: Vec<IndexInfo>,
    pub foreign_keys: Vec<ForeignKeyInfo>,
    pub triggers: Vec<TriggerInfo>,
    pub ddl: Option<String>,
}

impl TableInfo {
    pub fn qualified_name(&self) -> String {
        match &self.schema {
            Some(s) if !s.is_empty() => format!("{s}.{}", self.name),
            _ => self.name.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default_value: Option<String>,
    pub is_primary_key: bool,
    pub is_unique: bool,
    pub auto_increment: bool,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    pub index_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForeignKeyInfo {
    pub name: String,
    pub column: String,
    pub ref_schema: Option<String>,
    pub ref_table: String,
    pub ref_column: String,
    pub on_update: Option<String>,
    pub on_delete: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggerInfo {
    pub name: String,
    pub timing: String,
    pub event: String,
    pub definition: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoutineKind {
    Procedure,
    Function,
    Macro,
    Aggregate,
}

impl RoutineKind {
    pub fn label(&self) -> &'static str {
        match self {
            RoutineKind::Procedure => "PROCEDURE",
            RoutineKind::Function => "FUNCTION",
            RoutineKind::Macro => "MACRO",
            RoutineKind::Aggregate => "AGGREGATE",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutineParam {
    pub name: String,
    pub mode: String,
    pub data_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutineInfo {
    pub schema: Option<String>,
    pub name: String,
    pub kind: RoutineKind,
    pub language: Option<String>,
    pub return_type: Option<String>,
    pub params: Vec<RoutineParam>,
    pub definition: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SequenceInfo {
    pub name: String,
    pub data_type: Option<String>,
    pub start_value: Option<i64>,
    pub increment: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyNamespaceInfo {
    pub prefix: String,
    pub sample_keys: Vec<String>,
    pub estimated_count: usize,
    #[serde(default)]
    pub key_types: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ExtensionInfo {
    pub name: String,
    pub version: Option<String>,
    pub schema: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EventTriggerInfo {
    pub name: String,
    pub event: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DbEventInfo {
    pub name: String,
    pub status: Option<String>,
    pub interval: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DataTypeInfo {
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RoleInfo {
    pub name: String,
    pub can_login: bool,
    pub is_superuser: bool,
}
