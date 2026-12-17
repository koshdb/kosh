use serde::{Deserialize, Serialize};
use std::fmt::Write;
use std::sync::Arc;

use crate::engine::EngineKind;
use crate::value::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableRef {
    pub schema: Option<String>,
    pub name: String,
}

impl TableRef {
    pub fn new(schema: Option<String>, name: impl Into<String>) -> Self {
        Self {
            schema,
            name: name.into(),
        }
    }

    pub fn display_name(&self) -> String {
        match &self.schema {
            Some(s) if !s.is_empty() => format!("{s}.{}", self.name),
            _ => self.name.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnMeta {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub is_primary_key: bool,
    pub is_foreign_key: bool,
    pub auto_increment: bool,
    pub default_expr: Option<String>,
}

impl ColumnMeta {
    pub fn simple(name: impl Into<String>, data_type: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            data_type: data_type.into(),
            nullable: true,
            is_primary_key: false,
            is_foreign_key: false,
            auto_increment: false,
            default_expr: None,
        }
    }
}

/// Contiguous row-major grid buffer: `row * col_count + col`.
/// Avoids a separate `Vec` heap allocation per row for 100k+ row datasets.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GridData {
    pub col_count: usize,
    pub row_count: usize,
    pub cells: Arc<Vec<Value>>,
}

impl GridData {
    pub fn new(col_count: usize) -> Self {
        Self {
            col_count,
            row_count: 0,
            cells: Arc::default(),
        }
    }

    pub fn with_capacity(col_count: usize, row_capacity: usize) -> Self {
        Self {
            col_count,
            row_count: 0,
            // A wide query may return only one row. Grow with actual data.
            cells: Arc::new(Vec::with_capacity(col_count.saturating_mul(row_capacity).min(4096))),
        }
    }

    pub fn push_row(&mut self, mut row: Vec<Value>) {
        if self.col_count == 0 {
            self.col_count = row.len();
        }
        row.resize(self.col_count, Value::Null);
        Arc::make_mut(&mut self.cells).extend(row);
        self.row_count += 1;
    }

    #[inline]
    pub fn get(&self, row: usize, col: usize) -> Option<&Value> {
        if row < self.row_count && col < self.col_count {
            self.cells.get(row * self.col_count + col)
        } else {
            None
        }
    }

    #[inline]
    pub fn get_mut(&mut self, row: usize, col: usize) -> Option<&mut Value> {
        if row < self.row_count && col < self.col_count {
            Arc::make_mut(&mut self.cells).get_mut(row * self.col_count + col)
        } else {
            None
        }
    }

    #[inline]
    pub fn row_slice(&self, row: usize) -> Option<&[Value]> {
        if row < self.row_count && self.col_count > 0 {
            let start = row * self.col_count;
            Some(&self.cells[start..start + self.col_count])
        } else {
            None
        }
    }

    pub fn approx_mem_bytes(&self) -> usize {
        let base = self.cells.capacity() * std::mem::size_of::<Value>();
        let heap: usize = self.cells.iter().map(Value::approx_heap_bytes).sum();
        base + heap
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResult {
    pub columns: Vec<ColumnMeta>,
    pub grid: GridData,
    pub affected_rows: Option<u64>,
    pub execution_time_ms: f64,
    pub total_estimated_rows: Option<u64>,
    pub page_offset: usize,
    pub has_more: bool,
    pub source_table: Option<TableRef>,
    pub warnings: Vec<String>,
    pub messages: Vec<String>,
    pub explain_plan: Option<String>,
}

impl QueryResult {
    pub fn empty() -> Self {
        Self {
            columns: Vec::new(),
            grid: GridData::default(),
            affected_rows: None,
            execution_time_ms: 0.0,
            total_estimated_rows: None,
            page_offset: 0,
            has_more: false,
            source_table: None,
            warnings: Vec::new(),
            messages: Vec::new(),
            explain_plan: None,
        }
    }

    pub fn command_ok(affected_rows: u64, execution_time_ms: f64, message: impl Into<String>) -> Self {
        Self {
            columns: vec![ColumnMeta::simple("status", "TEXT"), ColumnMeta::simple("affected_rows", "INT")],
            grid: {
                let msg = message.into();
                let mut g = GridData::with_capacity(2, 1);
                g.push_row(vec![Value::Text(msg.clone().into()), Value::I64(affected_rows as i64)]);
                g
            },
            affected_rows: Some(affected_rows),
            execution_time_ms,
            total_estimated_rows: Some(1),
            page_offset: 0,
            has_more: false,
            source_table: None,
            warnings: Vec::new(),
            messages: Vec::new(),
            explain_plan: None,
        }
    }

    pub fn to_csv(&self) -> String {
        let mut out = String::new();
        for (idx, col) in self.columns.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            push_csv_field(&mut out, &col.name);
        }
        out.push('\n');
        for r in 0..self.grid.row_count {
            for c in 0..self.columns.len() {
                if c > 0 {
                    out.push(',');
                }
                if let Some(val) = self.grid.get(r, c)
                    && !val.is_null()
                {
                    push_csv_field(&mut out, &val.display_full());
                }
            }
            out.push('\n');
        }
        out
    }

    pub fn to_json_pretty(&self) -> String {
        let mut rows = Vec::with_capacity(self.grid.row_count);
        for r in 0..self.grid.row_count {
            let mut map = serde_json::Map::new();
            for (c, col) in self.columns.iter().enumerate() {
                let json_val = match self.grid.get(r, c).unwrap_or(&Value::Null) {
                    Value::Null => serde_json::Value::Null,
                    Value::Bool(b) => serde_json::Value::Bool(*b),
                    Value::I64(n) => serde_json::Value::Number((*n).into()),
                    Value::F64(f) => serde_json::Number::from_f64(*f)
                        .map(serde_json::Value::Number)
                        .unwrap_or(serde_json::Value::Null),
                    Value::Json(raw) => serde_json::from_str(raw)
                        .unwrap_or_else(|_| serde_json::Value::String(raw.to_string())),
                    other => serde_json::Value::String(other.display_full()),
                };
                map.insert(col.name.clone(), json_val);
            }
            rows.push(serde_json::Value::Object(map));
        }
        serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".to_string())
    }

    pub fn to_sql_inserts(&self, engine: &EngineKind, table_name: &str) -> String {
        let mut out = String::new();
        let quoted_table = engine.quote_identifier(table_name);
        let cols: Vec<String> = self
            .columns
            .iter()
            .map(|c| engine.quote_identifier(&c.name))
            .collect();
        let cols_list = cols.join(", ");

        for r in 0..self.grid.row_count {
            let vals: Vec<String> = (0..self.columns.len())
                .map(|c| {
                    self.grid
                        .get(r, c)
                        .unwrap_or(&Value::Null)
                        .to_sql_literal()
                })
                .collect();
            let _ = writeln!(
                &mut out,
                "INSERT INTO {quoted_table} ({cols_list}) VALUES ({});",
                vals.join(", ")
            );
        }
        out
    }

    pub fn to_markdown(&self) -> String {
        if self.columns.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        out.push('|');
        for col in &self.columns {
            let _ = write!(&mut out, " {} |", col.name.replace('|', "\\|"));
        }
        out.push('\n');
        out.push('|');
        for _ in &self.columns {
            out.push_str(" --- |");
        }
        out.push('\n');
        for r in 0..self.grid.row_count {
            out.push('|');
            for c in 0..self.columns.len() {
                let text = self
                    .grid
                    .get(r, c)
                    .map(|v| v.display_inline(80))
                    .unwrap_or_default()
                    .replace('|', "\\|")
                    .replace('\n', " ");
                let _ = write!(&mut out, " {text} |");
            }
            out.push('\n');
        }
        out
    }
}

fn push_csv_field(out: &mut String, field: &str) {
    if field.contains([',', '"', '\n', '\r']) {
        out.push('"');
        out.push_str(&field.replace('"', "\"\""));
        out.push('"');
    } else {
        out.push_str(field);
    }
}

#[cfg(test)]
mod buffer_tests {
    use super::*;

    #[test]
    fn cached_rows_share_storage_until_edited() {
        let mut grid = GridData::with_capacity(1000, 1024);
        assert!(grid.cells.capacity() <= 4096);
        grid.push_row(vec![Value::I64(1)]);
        let snapshot = grid.clone();
        assert!(Arc::ptr_eq(&snapshot.cells, &grid.cells));
        *grid.get_mut(0, 0).unwrap() = Value::I64(2);
        assert_eq!(snapshot.get(0, 0), Some(&Value::I64(1)));
        assert_eq!(grid.get(0, 0), Some(&Value::I64(2)));
    }

    #[test]
    fn previews_respect_unicode_boundaries() {
        let value = Value::Json("你好abc".into());
        assert_eq!(value.display_inline(3), "你好…");
        assert_eq!(value.display_inline(5), "你好abc");
        assert_eq!(value.display_inline(0), "…");
    }
}
