use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::engine::EngineKind;
use crate::result::{ColumnMeta, GridData, TableRef};
use crate::value::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CellCoord {
    pub row: usize,
    pub col: usize,
}

impl CellCoord {
    pub const fn new(row: usize, col: usize) -> Self {
        Self { row, col }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellRange {
    pub start: CellCoord,
    pub end: CellCoord,
}

impl CellRange {
    pub fn normalized(&self) -> (usize, usize, usize, usize) {
        let r0 = self.start.row.min(self.end.row);
        let r1 = self.start.row.max(self.end.row);
        let c0 = self.start.col.min(self.end.col);
        let c1 = self.start.col.max(self.end.col);
        (r0, r1, c0, c1)
    }

    pub fn contains(&self, coord: CellCoord) -> bool {
        let (r0, r1, c0, c1) = self.normalized();
        coord.row >= r0 && coord.row <= r1 && coord.col >= c0 && coord.col <= c1
    }

    pub fn cell_count(&self) -> usize {
        let (r0, r1, c0, c1) = self.normalized();
        (r1 - r0 + 1) * (c1 - c0 + 1)
    }
}

/// Supports DataGrip/DBeaver-style multi-cell rectangular selections,
/// Ctrl/Cmd-clicked sparse cells, and multi-row selections.
#[derive(Debug, Clone, Default)]
pub struct GridSelection {
    pub anchor: Option<CellCoord>,
    pub active: Option<CellCoord>,
    pub ranges: Vec<CellRange>,
    pub sparse_cells: BTreeSet<CellCoord>,
    pub selected_rows: BTreeSet<usize>,
    pub row_anchor: Option<usize>,
}

impl GridSelection {
    pub fn clear(&mut self) {
        self.anchor = None;
        self.active = None;
        self.ranges.clear();
        self.sparse_cells.clear();
        self.selected_rows.clear();
        self.row_anchor = None;
    }

    pub fn select_single_cell(&mut self, coord: CellCoord) {
        self.clear();
        self.anchor = Some(coord);
        self.active = Some(coord);
        self.ranges.push(CellRange {
            start: coord,
            end: coord,
        });
    }

    pub fn extend_cell_range(&mut self, to: CellCoord) {
        let anchor = self.anchor.unwrap_or(to);
        self.anchor = Some(anchor);
        self.active = Some(to);
        self.selected_rows.clear();
        if let Some(last) = self.ranges.last_mut() {
            *last = CellRange {
                start: anchor,
                end: to,
            };
        } else {
            self.ranges.push(CellRange {
                start: anchor,
                end: to,
            });
        }
    }

    pub fn toggle_cell(&mut self, coord: CellCoord) {
        self.anchor = Some(coord);
        self.active = Some(coord);
        if self.sparse_cells.contains(&coord) {
            self.sparse_cells.remove(&coord);
        } else {
            self.sparse_cells.insert(coord);
        }
    }

    pub fn select_single_row(&mut self, row: usize) {
        self.clear();
        self.row_anchor = Some(row);
        self.selected_rows.insert(row);
        let coord = CellCoord::new(row, 0);
        self.anchor = Some(coord);
        self.active = Some(coord);
    }

    pub fn extend_row_range(&mut self, to_row: usize) {
        let anchor = self.row_anchor.unwrap_or(to_row);
        self.row_anchor = Some(anchor);
        self.selected_rows.clear();
        let (r0, r1) = if anchor <= to_row {
            (anchor, to_row)
        } else {
            (to_row, anchor)
        };
        for r in r0..=r1 {
            self.selected_rows.insert(r);
        }
        let col = self.active.map(|c| c.col).unwrap_or(0);
        self.active = Some(CellCoord::new(to_row, col));
    }

    pub fn toggle_row(&mut self, row: usize) {
        self.row_anchor = Some(row);
        if self.selected_rows.contains(&row) {
            self.selected_rows.remove(&row);
        } else {
            self.selected_rows.insert(row);
        }
        let col = self.active.map(|c| c.col).unwrap_or(0);
        self.active = Some(CellCoord::new(row, col));
    }

    pub fn select_all(&mut self, row_count: usize, col_count: usize) {
        self.clear();
        if row_count == 0 || col_count == 0 {
            return;
        }
        let start = CellCoord::new(0, 0);
        let end = CellCoord::new(row_count - 1, col_count - 1);
        self.anchor = Some(start);
        self.active = Some(end);
        self.ranges.push(CellRange { start, end });
    }

    pub fn is_row_selected(&self, row: usize) -> bool {
        self.selected_rows.contains(&row)
    }

    pub fn is_cell_selected(&self, coord: CellCoord) -> bool {
        self.selected_rows.contains(&coord.row)
            || self.sparse_cells.contains(&coord)
            || self.ranges.iter().any(|r| r.contains(coord))
    }

    pub fn is_active(&self, coord: CellCoord) -> bool {
        self.active == Some(coord)
    }

    pub fn all_selected_cells(&self, col_count: usize) -> Vec<CellCoord> {
        let mut set = BTreeSet::new();
        for &r in &self.selected_rows {
            for c in 0..col_count {
                set.insert(CellCoord::new(r, c));
            }
        }
        for &cell in &self.sparse_cells {
            set.insert(cell);
        }
        for range in &self.ranges {
            let (r0, r1, c0, c1) = range.normalized();
            for r in r0..=r1 {
                for c in c0..=c1 {
                    set.insert(CellCoord::new(r, c));
                }
            }
        }
        set.into_iter().collect()
    }

    pub fn summary(&self, col_count: usize) -> String {
        if !self.selected_rows.is_empty() && self.ranges.is_empty() && self.sparse_cells.is_empty()
        {
            return format!("{} row(s) selected", self.selected_rows.len());
        }
        let count = self.all_selected_cells(col_count).len();
        if count == 0 {
            String::new()
        } else if count == 1 {
            if let Some(a) = self.active {
                format!("R{}:C{} selected", a.row + 1, a.col + 1)
            } else {
                "1 cell selected".to_string()
            }
        } else {
            format!("{count} cells selected")
        }
    }
}

#[derive(Debug, Clone)]
enum UndoEntry {
    Cell {
        coord: CellCoord,
        previous: Option<Value>,
    },
    BatchCells(Vec<(CellCoord, Option<Value>)>),
    InsertRow(usize),
    DeleteRow(usize),
}

/// Tracks staged cell edits, row insertions, and row deletions before committing to the database.
#[derive(Debug, Clone, Default)]
pub struct StagedChanges {
    pub cell_edits: BTreeMap<CellCoord, Value>,
    pub inserted_rows: Vec<Vec<Value>>,
    pub deleted_rows: BTreeSet<usize>,
    undo_stack: Vec<UndoEntry>,
}

impl StagedChanges {
    pub fn is_empty(&self) -> bool {
        self.cell_edits.is_empty()
            && self.inserted_rows.is_empty()
            && self.deleted_rows.is_empty()
    }

    pub fn change_count(&self) -> usize {
        self.cell_edits.len() + self.inserted_rows.len() + self.deleted_rows.len()
    }

    pub fn clear(&mut self) {
        self.cell_edits.clear();
        self.inserted_rows.clear();
        self.deleted_rows.clear();
        self.undo_stack.clear();
    }

    pub fn stage_cell_edit(&mut self, coord: CellCoord, new_val: Value) {
        let prev = self.cell_edits.insert(coord, new_val);
        self.undo_stack.push(UndoEntry::Cell {
            coord,
            previous: prev,
        });
    }

    pub fn unstage_cell_edit(&mut self, coord: CellCoord) {
        if let Some(prev) = self.cell_edits.remove(&coord) {
            self.undo_stack.push(UndoEntry::Cell {
                coord,
                previous: Some(prev),
            });
        }
    }

    pub fn stage_batch_edit(&mut self, coords: &[CellCoord], new_val: Value) {
        let mut undo_items = Vec::with_capacity(coords.len());
        for &coord in coords {
            let prev = self.cell_edits.insert(coord, new_val.clone());
            undo_items.push((coord, prev));
        }
        self.undo_stack.push(UndoEntry::BatchCells(undo_items));
    }

    pub fn apply_diff_batch(&mut self, changes: Vec<(CellCoord, Option<Value>)>) {
        if changes.is_empty() {
            return;
        }
        let mut undo_items = Vec::with_capacity(changes.len());
        for (coord, maybe_val) in changes {
            let prev = match maybe_val {
                Some(v) => self.cell_edits.insert(coord, v),
                None => self.cell_edits.remove(&coord),
            };
            undo_items.push((coord, prev));
        }
        self.undo_stack.push(UndoEntry::BatchCells(undo_items));
    }

    pub fn stage_paste_tsv(
        &mut self,
        start: CellCoord,
        tsv: &str,
        columns: &[ColumnMeta],
        grid: &GridData,
    ) {
        let mut undo_items = Vec::new();
        for (dr, line) in tsv.lines().enumerate() {
            let target_row = start.row + dr;
            if target_row >= grid.row_count {
                break;
            }
            for (dc, raw) in line.split('\t').enumerate() {
                let target_col = start.col + dc;
                if target_col >= columns.len() {
                    break;
                }
                let coord = CellCoord::new(target_row, target_col);
                let orig = grid.get(target_row, target_col).unwrap_or(&Value::Null);
                let parsed = Value::parse_edited(raw, orig, &columns[target_col].data_type);
                if parsed.semantically_eq(orig) {
                    if let Some(prev) = self.cell_edits.remove(&coord) {
                        undo_items.push((coord, Some(prev)));
                    }
                } else {
                    let prev = self.cell_edits.insert(coord, parsed);
                    undo_items.push((coord, prev));
                }
            }
        }
        if !undo_items.is_empty() {
            self.undo_stack.push(UndoEntry::BatchCells(undo_items));
        }
    }

    pub fn stage_insert_row(&mut self, col_count: usize) -> usize {
        let idx = self.inserted_rows.len();
        self.inserted_rows.push(vec![Value::Null; col_count]);
        self.undo_stack.push(UndoEntry::InsertRow(idx));
        idx
    }

    pub fn stage_delete_rows(&mut self, rows: &[usize]) {
        for &r in rows {
            if self.deleted_rows.insert(r) {
                self.undo_stack.push(UndoEntry::DeleteRow(r));
            }
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(entry) = self.undo_stack.pop() else {
            return false;
        };
        match entry {
            UndoEntry::Cell { coord, previous } => {
                if let Some(prev) = previous {
                    self.cell_edits.insert(coord, prev);
                } else {
                    self.cell_edits.remove(&coord);
                }
            }
            UndoEntry::BatchCells(items) => {
                for (coord, previous) in items.into_iter().rev() {
                    if let Some(prev) = previous {
                        self.cell_edits.insert(coord, prev);
                    } else {
                        self.cell_edits.remove(&coord);
                    }
                }
            }
            UndoEntry::InsertRow(idx) => {
                if idx < self.inserted_rows.len() {
                    self.inserted_rows.remove(idx);
                }
            }
            UndoEntry::DeleteRow(r) => {
                self.deleted_rows.remove(&r);
            }
        }
        true
    }

    pub fn effective_value<'a>(&'a self, row: usize, col: usize, grid: &'a GridData) -> &'a Value {
        self.cell_edits
            .get(&CellCoord::new(row, col))
            .or_else(|| grid.get(row, col))
            .unwrap_or(&Value::Null)
    }

    /// Generates dialect-aware SQL statements for all staged updates, inserts, and deletes.
    pub fn build_sql_statements(
        &self,
        engine: &EngineKind,
        table: &TableRef,
        columns: &[ColumnMeta],
        grid: &GridData,
    ) -> Result<Vec<String>> {
        let qualified_table = engine.quote_table_ref(table.schema.as_deref(), &table.name);
        let pk_cols: Vec<usize> = columns
            .iter()
            .enumerate()
            .filter_map(|(i, c)| if c.is_primary_key { Some(i) } else { None })
            .collect();

        let mut statements = Vec::new();

        // Group cell edits by existing row (inserted rows >= grid.row_count are merged into INSERT below)
        let mut edits_by_row: BTreeMap<usize, Vec<(usize, &Value)>> = BTreeMap::new();
        for (coord, val) in &self.cell_edits {
            if coord.row >= grid.row_count || self.deleted_rows.contains(&coord.row) {
                continue;
            }
            edits_by_row
                .entry(coord.row)
                .or_default()
                .push((coord.col, val));
        }

        if (!edits_by_row.is_empty() || !self.deleted_rows.is_empty()) && columns.is_empty() {
            bail!("Cannot generate DML statements without column metadata.");
        }

        let build_where_clause = |row: usize| -> Result<String> {
            let key_indices: Vec<usize> = if !pk_cols.is_empty() {
                pk_cols.clone()
            } else {
                // Fallback: match all non-blob columns of the original row so keyless tables can still update safely
                (0..columns.len())
                    .filter(|&c| {
                        !matches!(grid.get(row, c), Some(Value::Bytes(_)))
                    })
                    .collect()
            };
            if key_indices.is_empty() {
                bail!("Row {row} has no identifiable key columns for safe UPDATE/DELETE.");
            }
            let predicates: Vec<String> = key_indices
                .into_iter()
                .map(|c| {
                    let col_name = engine.quote_identifier(&columns[c].name);
                    let orig = grid.get(row, c).unwrap_or(&Value::Null);
                    if orig.is_null() {
                        format!("{col_name} IS NULL")
                    } else {
                        format!("{col_name} = {}", orig.to_sql_literal())
                    }
                })
                .collect();
            Ok(predicates.join(" AND "))
        };

        for (row, changes) in edits_by_row {
            let assignments: Vec<String> = changes
                .into_iter()
                .filter_map(|(col, val)| {
                    columns.get(col).map(|meta| {
                        format!(
                            "{} = {}",
                            engine.quote_identifier(&meta.name),
                            val.to_sql_literal()
                        )
                    })
                })
                .collect();
            if assignments.is_empty() {
                continue;
            }
            let where_clause = build_where_clause(row)?;
            statements.push(format!(
                "UPDATE {qualified_table} SET {} WHERE {where_clause};",
                assignments.join(", ")
            ));
        }

        for (ins_idx, row_vals) in self.inserted_rows.iter().enumerate() {
            let abs_row = grid.row_count + ins_idx;
            let mut col_names = Vec::new();
            let mut literals = Vec::new();
            for (idx, meta) in columns.iter().enumerate() {
                let val = self
                    .cell_edits
                    .get(&CellCoord::new(abs_row, idx))
                    .or_else(|| row_vals.get(idx))
                    .unwrap_or(&Value::Null);
                if meta.auto_increment && val.is_null() {
                    continue;
                }
                col_names.push(engine.quote_identifier(&meta.name));
                literals.push(val.to_sql_literal());
            }
            if !col_names.is_empty() {
                statements.push(format!(
                    "INSERT INTO {qualified_table} ({}) VALUES ({});",
                    col_names.join(", "),
                    literals.join(", ")
                ));
            }
        }

        for &row in &self.deleted_rows {
            let where_clause = build_where_clause(row)?;
            statements.push(format!(
                "DELETE FROM {qualified_table} WHERE {where_clause};"
            ));
        }

        Ok(statements)
    }
}
