use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellRange {
    pub start: CellCoord,
    pub end: CellCoord,
    pub allowed_rows: Option<Arc<BTreeSet<usize>>>,
}

impl CellRange {
    pub fn new(start: CellCoord, end: CellCoord) -> Self {
        Self {
            start,
            end,
            allowed_rows: None,
        }
    }

    pub fn normalized(&self) -> (usize, usize, usize, usize) {
        let r0 = self.start.row.min(self.end.row);
        let r1 = self.start.row.max(self.end.row);
        let c0 = self.start.col.min(self.end.col);
        let c1 = self.start.col.max(self.end.col);
        (r0, r1, c0, c1)
    }

    pub fn contains(&self, coord: CellCoord) -> bool {
        let (r0, r1, c0, c1) = self.normalized();
        coord.row >= r0
            && coord.row <= r1
            && coord.col >= c0
            && coord.col <= c1
            && self
                .allowed_rows
                .as_ref()
                .is_none_or(|rows| rows.contains(&coord.row))
    }

    pub fn cell_count(&self) -> usize {
        let (r0, r1, c0, c1) = self.normalized();
        let row_cnt = match &self.allowed_rows {
            Some(rows) => rows.range(r0..=r1).count(),
            None => r1 - r0 + 1,
        };
        row_cnt * (c1 - c0 + 1)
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
        self.ranges.push(CellRange::new(coord, coord));
    }

    pub fn extend_cell_range(&mut self, to: CellCoord) {
        self.extend_cell_range_filtered(to, None);
    }

    pub fn extend_cell_range_filtered(
        &mut self,
        to: CellCoord,
        allowed_rows: Option<Arc<BTreeSet<usize>>>,
    ) {
        let anchor = self.anchor.unwrap_or(to);
        self.anchor = Some(anchor);
        self.active = Some(to);
        self.selected_rows.clear();
        if let Some(last) = self.ranges.last_mut() {
            *last = CellRange {
                start: anchor,
                end: to,
                allowed_rows,
            };
        } else {
            self.ranges.push(CellRange {
                start: anchor,
                end: to,
                allowed_rows,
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

    pub fn extend_row_range_filtered(&mut self, to_row: usize, visible_rows: &[usize]) {
        let anchor = self.row_anchor.unwrap_or(to_row);
        self.row_anchor = Some(anchor);
        self.selected_rows.clear();
        if let (Some(a_ix), Some(b_ix)) = (
            visible_rows.iter().position(|&r| r == anchor),
            visible_rows.iter().position(|&r| r == to_row),
        ) {
            let (lo, hi) = if a_ix <= b_ix { (a_ix, b_ix) } else { (b_ix, a_ix) };
            for &r in &visible_rows[lo..=hi] {
                self.selected_rows.insert(r);
            }
        } else {
            let (r0, r1) = if anchor <= to_row {
                (anchor, to_row)
            } else {
                (to_row, anchor)
            };
            for r in r0..=r1 {
                if visible_rows.contains(&r) {
                    self.selected_rows.insert(r);
                }
            }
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

    pub fn select_matching_values(
        anchor: CellCoord, visible: &[usize], value: impl Fn(usize) -> Value,
    ) -> Option<Self> {
        if !visible.contains(&anchor.row) {
            return None;
        }
        let target = value(anchor.row);
        let mut result = Self::default();
        result.select_single_cell(anchor);
        for &row in visible {
            if row != anchor.row && value(row) == target {
                result.sparse_cells.insert(CellCoord::new(row, anchor.col));
            }
        }
        Some(result)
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
        self.ranges.push(CellRange::new(start, end));
    }

    pub fn select_all_visible(&mut self, visible_rows: &[usize], col_count: usize) {
        self.clear();
        if visible_rows.is_empty() || col_count == 0 {
            return;
        }
        let min_r = *visible_rows.iter().min().unwrap_or(&0);
        let max_r = *visible_rows.iter().max().unwrap_or(&0);
        let start = CellCoord::new(min_r, 0);
        let end = CellCoord::new(max_r, col_count - 1);
        let set: BTreeSet<usize> = visible_rows.iter().copied().collect();
        self.anchor = Some(CellCoord::new(visible_rows[0], 0));
        self.active = Some(CellCoord::new(
            visible_rows[visible_rows.len() - 1],
            col_count - 1,
        ));
        self.ranges.push(CellRange {
            start,
            end,
            allowed_rows: Some(Arc::new(set)),
        });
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
        self.sample_cells(col_count, usize::MAX).1
    }

    /// Limit the status-bar sample without expanding large rectangles or full rows.
    pub fn sample_cells(&self, col_count: usize, limit: usize) -> (usize, Vec<CellCoord>) {
        if self.ranges.is_empty() && self.sparse_cells.is_empty() {
            let cells = self.selected_rows.iter().flat_map(|&r| (0..col_count).map(move |c| CellCoord::new(r,c)));
            return (self.selected_rows.len().saturating_mul(col_count), cells.take(limit).collect());
        }
        if let [range] = self.ranges.as_slice()
            && self.sparse_cells.is_empty() && self.selected_rows.is_empty()
        {
            let (r0, r1, c0, c1) = range.normalized();
            let cells = (r0..=r1)
                .filter(|r| range.allowed_rows.as_ref().is_none_or(|set| set.contains(r)))
                .flat_map(|r| (c0..=c1).map(move |c| CellCoord::new(r,c)));
            return (range.cell_count(), cells.take(limit).collect());
        }
        if self.ranges.is_empty() && self.selected_rows.is_empty() {
            return (self.sparse_cells.len(), self.sparse_cells.iter().take(limit).copied().collect());
        }
        // Each source emits sorted, inclusive column spans. Merge overlapping
        // spans while counting, retaining only the requested prefix of cells.
        type Span = (usize, usize, usize);
        type Spans<'a> = std::iter::Peekable<Box<dyn Iterator<Item = Span> + 'a>>;
        fn spans<'a>(iter: impl Iterator<Item = Span> + 'a) -> Spans<'a> {
            let iter: Box<dyn Iterator<Item = Span> + 'a> = Box::new(iter);
            iter.peekable()
        }
        let mut sources = Vec::with_capacity(self.ranges.len() + 2);
        if col_count > 0 {
            sources.push(spans(self.selected_rows.iter().map(|&r| (r, 0, col_count - 1))));
        }
        sources.push(spans(self.sparse_cells.iter().map(|c| (c.row, c.col, c.col))));
        for range in &self.ranges {
            let (r0, r1, c0, c1) = range.normalized();
            sources.push(match &range.allowed_rows {
                Some(rows) => spans(rows.range(r0..=r1).map(move |&r| (r, c0, c1))),
                None => spans((r0..=r1).map(move |r| (r, c0, c1))),
            });
        }

        let mut cells = Vec::new();
        let mut total = 0usize;
        let mut last = None;
        while let Some((i, (row, mut start, end))) = sources.iter_mut().enumerate()
            .filter_map(|(i, source)| source.peek().map(|&span| (i, span)))
            .min_by_key(|&(_, span)| span)
        {
            sources[i].next();
            if let Some((prev_row, prev_end)) = last && prev_row == row {
                if end <= prev_end {
                    continue;
                }
                start = start.max(prev_end + 1);
            }
            last = Some((row, end));
            total = total.saturating_add((end - start).saturating_add(1));
            if cells.len() < limit {
                cells.extend((start..=end).take(limit - cells.len()).map(|col| CellCoord::new(row, col)));
            }
        }
        (total, cells)
    }

    pub fn summary(&self, col_count: usize) -> String {
        if !self.selected_rows.is_empty() && self.ranges.is_empty() && self.sparse_cells.is_empty()
        {
            return match self.selected_rows.len() {
                1 => "1 row selected".to_string(),
                n => format!("{n} rows selected"),
            };
        }
        let (count, _) = self.sample_cells(col_count, 0);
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
            if pk_cols.is_empty() {
                bail!("Grid updates and deletes need a primary key. Matching by cell values could change multiple rows.");
            }
            if pk_cols.iter().any(|&c| grid.get(row, c).is_none_or(Value::is_null)) {
                bail!("Cannot identify row {} with a missing or NULL primary key.", row + 1);
            }
            let predicates: Vec<String> = pk_cols.iter().copied()
                .map(|c| {
                    let col_name = engine.quote_identifier(&columns[c].name);
                    let orig = grid.get(row, c).expect("checked primary key");
                    format!("{col_name} = {}", orig.to_sql_literal())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_selection_respects_filters_and_value_types() {
        let values = [Value::Null, Value::I64(1), Value::Null, Value::Text("1".into()), Value::I64(1), Value::Null];
        let select = |row| GridSelection::select_matching_values(CellCoord::new(row, 2), &[5,4,3,1,0], |r| values[r].clone());
        assert!(select(2).is_none());
        assert_eq!(select(1).unwrap().all_selected_cells(3), [CellCoord::new(1,2), CellCoord::new(4,2)]);
        assert_eq!(select(0).unwrap().all_selected_cells(3), [CellCoord::new(0,2), CellCoord::new(5,2)]);
    }

    #[test]
    fn selection_summary_does_not_materialize_a_large_rectangle() {
        let mut selection = GridSelection::default();
        selection.select_all(5000, 1000);
        assert_eq!(selection.summary(1000), "5000000 cells selected");
        let (total, cells) = selection.sample_cells(1000, 5000);
        assert_eq!((total, cells.len()), (5000000, 5000));
        selection.select_all_visible(&[9, 1, 6], 4);
        assert_eq!(selection.sample_cells(4, 12).1, selection.all_selected_cells(4));
    }

    #[test]
    fn mixed_selection_samples_match_sorted_unique_cells() {
        let mut selection = GridSelection::default();
        selection.select_all_visible(&[1, 4, 5, 8], 3);
        selection.ranges.push(CellRange::new(CellCoord::new(6, 4), CellCoord::new(3, 2)));
        selection.selected_rows.extend([0, 1, 5, 9]);
        selection.sparse_cells.extend([CellCoord::new(1, 1), CellCoord::new(3, 0), CellCoord::new(6, 7)]);
        for columns in [0, 1, 3, 8] {
            let mut all = Vec::new();
            for row in 0..=9 {
                for col in 0..8 {
                    let cell = CellCoord::new(row, col);
                    if (col < columns && selection.selected_rows.contains(&row))
                        || selection.sparse_cells.contains(&cell)
                        || selection.ranges.iter().any(|r| r.contains(cell))
                    {
                        all.push(cell);
                    }
                }
            }
            assert_eq!(selection.all_selected_cells(columns), all);
            for limit in 0..=all.len() + 1 {
                let (total, sample) = selection.sample_cells(columns, limit);
                assert_eq!(total, all.len());
                assert_eq!(sample, all[..limit.min(total)]);
            }
        }
    }

    #[test]
    fn mixed_selection_counts_large_spans_without_expanding_rows() {
        let mut selection = GridSelection::default();
        selection.select_all(5000, 100_000);
        selection.toggle_cell(CellCoord::new(4999, 4));
        selection.toggle_row(5000);
        let (total, sample) = selection.sample_cells(100_000, 2);
        assert_eq!(total, 500_100_000);
        assert_eq!(sample, [CellCoord::new(0, 0), CellCoord::new(0, 1)]);
    }

    #[test]
    fn ambiguous_mutations_do_not_generate_sql() {
        let mut grid = GridData::new(1);
        grid.push_row(vec![Value::Null]);
        let mut cols = [ColumnMeta::simple("id","INT")];
        let mut changes = StagedChanges::default();
        changes.stage_delete_rows(&[0]);
        let table = TableRef::new(None, "events");
        assert!(changes.build_sql_statements(&EngineKind::MySql,&table,&cols,&grid).is_err());
        cols[0].is_primary_key = true;
        assert!(changes.build_sql_statements(&EngineKind::MySql,&table,&cols,&grid).is_err());
    }

    #[test]
    fn filtered_selection_selects_only_visible_rows_and_persists_after_unfilter() {
        let mut sel = GridSelection::default();
        let visible = vec![1usize, 4usize, 7usize];
        let allowed: Arc<BTreeSet<usize>> = Arc::new(visible.iter().copied().collect());

        sel.select_single_cell(CellCoord::new(1, 0));
        sel.extend_cell_range_filtered(CellCoord::new(7, 1), Some(allowed));

        assert!(sel.is_cell_selected(CellCoord::new(1, 0)));
        assert!(sel.is_cell_selected(CellCoord::new(4, 1)));
        assert!(sel.is_cell_selected(CellCoord::new(7, 1)));
        // Hidden rows in between must NOT be selected, even after filter clears.
        assert!(!sel.is_cell_selected(CellCoord::new(2, 0)));
        assert!(!sel.is_cell_selected(CellCoord::new(5, 1)));

        let picked = sel.all_selected_cells(3);
        let picked_rows: BTreeSet<usize> = picked.into_iter().map(|c| c.row).collect();
        assert_eq!(picked_rows, BTreeSet::from([1usize, 4usize, 7usize]));

        sel.select_single_row(1);
        sel.extend_row_range_filtered(7, &visible);
        assert_eq!(sel.selected_rows, BTreeSet::from([1usize, 4usize, 7usize]));

        sel.select_all_visible(&visible, 3);
        let all_picked: BTreeSet<usize> = sel
            .all_selected_cells(3)
            .into_iter()
            .map(|c| c.row)
            .collect();
        assert_eq!(all_picked, BTreeSet::from([1usize, 4usize, 7usize]));
    }
}
