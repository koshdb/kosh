//! Limit decoded result rows before building a grid or encoding a driver reply.
//! Backend buffers are excluded. Drivers with borrowed rows can check payloads before decoding.
use crate::{GridData, Value};
use std::{mem::size_of, sync::Arc};

pub const PREVIEW_BYTES: usize = 4 * 1024 * 1024;
pub const PREVIEW_NOTICE: &str =
    "Partial result at the 4 MiB preview limit. Filter rows or select fewer columns.";

#[derive(Default)]
pub struct PreviewBudget {
    heap: usize,
    full: bool,
}

impl PreviewBudget {
    pub fn full(&self) -> bool {
        self.full
    }

    pub fn warnings(&self) -> Vec<String> {
        if self.full {
            vec![PREVIEW_NOTICE.into()]
        } else {
            Vec::new()
        }
    }

    /// Check the borrowed payload of a full-width row before allocating its values.
    /// As with `push`, a rejected row ends the preview to preserve page offsets.
    pub fn preflight(&mut self, grid: &GridData, row_heap: usize) -> bool {
        let heap = self.heap.saturating_add(row_heap);
        self.row_capacity(grid, grid.col_count, heap).is_some()
    }

    fn row_capacity(&mut self, grid: &GridData, width: usize, heap: usize) -> Option<usize> {
        let available = PREVIEW_BYTES.saturating_sub(heap) / size_of::<Value>();
        let required = grid.cells.len().saturating_add(width);
        let current = grid.cells.capacity();
        if self.full || required.max(current) > available {
            self.full = true;
            return None;
        }
        Some(if required > current {
            required.max(current.saturating_mul(2)).min(available)
        } else {
            current
        })
    }

    pub fn push(&mut self, grid: &mut GridData, row: Vec<Value>) -> bool {
        if self.full {
            return false;
        }
        let heap = row
            .iter()
            .fold(self.heap, |n, v| n.saturating_add(v.approx_heap_bytes()));
        let Some(capacity) = self.row_capacity(grid, grid.col_count.max(row.len()), heap) else {
            return false;
        };
        if capacity > grid.cells.capacity() {
            let additional = capacity - grid.cells.len();
            Arc::make_mut(&mut grid.cells).reserve_exact(additional);
        }
        grid.push_row(row);
        self.heap = heap;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_before_large_payload_and_never_skips_an_interior_row() {
        let mut budget = PreviewBudget::default();
        let mut grid = GridData::with_capacity(1, 100);
        assert!(budget.push(&mut grid, vec![Value::I64(1)]));
        assert!(!budget.push(
            &mut grid,
            vec![Value::Text("a".repeat(PREVIEW_BYTES).into())]
        ));
        assert!(!budget.push(&mut grid, vec![Value::I64(3)]));
        assert_eq!(grid.row_count, 1);
        assert_eq!(budget.warnings(), vec![PREVIEW_NOTICE]);
    }

    #[test]
    fn preflight_counts_stored_payload_and_reserved_or_required_cells() {
        for reserve in [1, 8] {
            let mut grid = GridData::with_capacity(2, reserve);
            let mut budget = PreviewBudget::default();
            assert!(budget.push(
                &mut grid,
                vec![Value::Bytes(Arc::from([0; 31])), Value::Null]
            ));
            let slots = grid.cells.capacity().max(4);
            let available = PREVIEW_BYTES - 31 - slots * size_of::<Value>();
            assert!(budget.preflight(&grid, available));
            assert!(!budget.preflight(&grid, available + 1));
            assert!(!budget.preflight(&grid, 0));
            assert!(!budget.push(&mut grid, vec![Value::Null; 2]));
            assert_eq!(grid.row_count, 1);
            assert_eq!(budget.warnings(), vec![PREVIEW_NOTICE]);
        }
    }

    #[test]
    fn counts_capacity_even_when_all_values_are_null() {
        let mut budget = PreviewBudget::default();
        let mut grid = GridData::new(1000);
        while budget.push(&mut grid, vec![Value::Null; 1000]) {}
        assert_eq!(grid.row_count, PREVIEW_BYTES / size_of::<Value>() / 1000);
        assert!(grid.approx_mem_bytes() <= PREVIEW_BYTES);
    }
}
