//! Scratch attribution for the two pinned public #5749 fixtures.

use crate::types::{PageContent, Table};
use std::hash::{DefaultHasher, Hash, Hasher};

pub(super) fn trace<'a>(stage: &str, tables: impl IntoIterator<Item = &'a Table>) {
    if std::env::var("XBERG_PROOF_5749_GRID_PROJECTION").as_deref() != Ok("1") {
        return;
    }
    let mut tables = tables.into_iter();
    for (slot, table) in tables.by_ref().take(8).enumerate() {
        let mut cells = DefaultHasher::new();
        table.cells.hash(&mut cells);
        let mut frame = DefaultHasher::new();
        let (_, bbox, _) = crate::types::internal::table_grid::identity(table);
        bbox.hash(&mut frame);
        let backend = table.ocr_read.backend_read().is_some();
        let layout = table.ocr_read.layout_words().is_some();
        let rows = table.cells.len();
        let cols = table.cells.iter().map(Vec::len).max().unwrap_or_default();
        let filled = table
            .cells
            .iter()
            .flatten()
            .filter(|cell| !cell.trim().is_empty())
            .count();
        eprintln!(
            "proof5749 stage={stage} slot={slot} page={} rows={rows} cols={cols} filled={filled} framed={} cells={:016x} frame={:016x} backend={backend} layout={layout}",
            table.page_number,
            bbox.is_some(),
            cells.finish(),
            frame.finish()
        );
    }
    eprintln!("proof5749 stage={stage} end truncated={}", tables.next().is_some());
}

pub(super) fn pages(stage: &str, pages: Option<&[PageContent]>) {
    trace(
        stage,
        pages
            .into_iter()
            .flatten()
            .flat_map(|page| page.tables.iter().map(AsRef::as_ref)),
    );
}
