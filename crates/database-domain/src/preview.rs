//! Limit decoded result rows before building a grid or encoding a driver reply.
//! This budget excludes backend buffers and the row currently being decoded.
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

    // A rejected row ends the preview. Never skip a wide row and silently
    // append later rows, since this would also give paging the wrong offset.
    pub fn push(&mut self, grid: &mut GridData, row: Vec<Value>) -> bool {
        if self.full {
            return false;
        }
        let heap = row
            .iter()
            .fold(self.heap, |n, v| n.saturating_add(v.approx_heap_bytes()));
        let available = PREVIEW_BYTES.saturating_sub(heap) / size_of::<Value>();
        let required = grid
            .cells
            .len()
            .saturating_add(grid.col_count.max(row.len()));
        if required.max(grid.cells.capacity()) > available {
            self.full = true;
            return false;
        }
        if required > grid.cells.capacity() {
            let capacity = required
                .max(grid.cells.capacity().saturating_mul(2))
                .min(available);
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
    fn counts_capacity_even_when_all_values_are_null() {
        let mut budget = PreviewBudget::default();
        let mut grid = GridData::new(1000);
        while budget.push(&mut grid, vec![Value::Null; 1000]) {}
        assert_eq!(grid.row_count, PREVIEW_BYTES / size_of::<Value>() / 1000);
        assert!(grid.approx_mem_bytes() <= PREVIEW_BYTES);
    }
}
