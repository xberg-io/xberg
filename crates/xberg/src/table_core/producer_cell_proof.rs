use std::cell::Cell;
use std::collections::HashMap;
use std::ptr;

const MAX_OCCURRENCES: usize = 8192;
const MAX_CELLS: usize = 16_384;
const MAX_ASSIGNMENTS: usize = 16_384;

thread_local! {
    static ENGINE_PASS: Cell<Option<&'static str>> = const { Cell::new(None) };
}

pub(crate) fn engine_reconstruction() -> Option<&'static str> {
    ENGINE_PASS.get()
}

#[cfg(feature = "ocr")]
pub(crate) fn during_engine_reconstruction<R>(pass: &'static str, reconstruct: impl FnOnce() -> R) -> R {
    struct Restore(Option<&'static str>);

    impl Drop for Restore {
        fn drop(&mut self) {
            ENGINE_PASS.set(self.0);
        }
    }

    if !enabled() {
        return reconstruct();
    }
    let _restore = Restore(ENGINE_PASS.replace(Some(pass)));
    reconstruct()
}

pub(crate) fn enabled() -> bool {
    tracing::enabled!(target: "xberg::pdf::ocr::producer_cell_proof", tracing::Level::DEBUG)
}

pub(crate) fn record<'a, T: 'a>(
    producer: &'static str,
    pass: &'static str,
    input: impl Iterator<Item = &'a T>,
    cells: &[Vec<Vec<&'a T>>],
    describe: impl Fn(&'a T) -> (&'a str, [f64; 4]),
    bands: impl Iterator<Item = (f64, f64)>,
) {
    if !enabled() {
        return;
    }
    // References identify a single execution's original occurrences, including equal spellings. ~keep
    let source: Vec<_> = input.take(MAX_OCCURRENCES + 1).collect();
    if source.len() > MAX_OCCURRENCES
        || cells.len() > MAX_CELLS
        || cells.iter().flatten().take(MAX_CELLS + 1).count() > MAX_CELLS
        || cells.iter().flatten().flatten().take(MAX_ASSIGNMENTS + 1).count() > MAX_ASSIGNMENTS
    {
        tracing::debug!(target: "xberg::pdf::ocr::producer_cell_proof", producer, "producer proof limit");
        return;
    }
    // References identify a single execution's original occurrences, including equal spellings. ~keep
    let mut ordinals = HashMap::new();
    for (ordinal, occurrence) in source.into_iter().enumerate() {
        ordinals.entry(ptr::from_ref(occurrence)).or_insert(ordinal);
    }

    let mut owners = [0u16; MAX_OCCURRENCES];
    let mut repeated = HashMap::<_, ((usize, usize), usize, bool)>::new();
    let mut row_envelopes = Vec::new();
    let mut overlapping_columns = 0;
    let mut occupied_cells = 0;
    let mut unknown_assignments = 0;
    let mut invalid_rectangles = 0;
    for (row, cells) in cells.iter().enumerate() {
        let mut row_y = (f64::INFINITY, f64::NEG_INFINITY);
        let mut col_envelopes = Vec::new();
        for (col, words) in cells.iter().enumerate() {
            occupied_cells += usize::from(!words.is_empty());
            let mut col_x = (f64::INFINITY, f64::NEG_INFINITY);
            for &word in words {
                let Some(&ordinal) = ordinals.get(&ptr::from_ref(word)) else {
                    unknown_assignments += 1;
                    continue;
                };
                owners[ordinal] = owners[ordinal].saturating_add(1);
                let (text, [left, top, right, bottom]) = describe(word);
                let (first, count, crosses) = repeated.entry(text).or_insert(((row, col), 0, false));
                *count += 1;
                *crosses |= *first != (row, col);
                if [left, top, right, bottom].into_iter().all(f64::is_finite) && left < right && top < bottom {
                    row_y = (row_y.0.min(top), row_y.1.max(bottom));
                    col_x = (col_x.0.min(left), col_x.1.max(right));
                } else {
                    invalid_rectangles += 1;
                }
            }
            col_envelopes.push(col_x);
        }
        overlapping_columns += overlaps(col_envelopes.into_iter());
        row_envelopes.push(row_y);
    }

    let seen = |&ordinal: &usize| owners[ordinal];
    let cross_cell_repeat_occurrences: usize = repeated.values().filter(|entry| entry.2).map(|entry| entry.1).sum();
    tracing::debug!(target: "xberg::pdf::ocr::producer_cell_proof",
        producer, pass,
        occurrences = ordinals.len(),
        unique_owners = ordinals.values().copied().filter(|ordinal| seen(ordinal) == 1).count(),
        unassigned = ordinals.values().copied().filter(|ordinal| seen(ordinal) == 0).count(),
        multiple_owners = ordinals.values().copied().filter(|ordinal| seen(ordinal) > 1).count(),
        unknown_assignments, invalid_rectangles,
        rows = cells.len(),
        occupied_cells,
        cross_cell_repeat_occurrences,
        overlapping_word_rows = overlaps(row_envelopes.into_iter()),
        overlapping_word_columns = overlapping_columns,
        overlapping_row_guides = overlaps(bands),
        "producer cell assignments");
}

fn overlaps(bounds: impl Iterator<Item = (f64, f64)>) -> usize {
    let mut previous_max = f64::NEG_INFINITY;
    let mut count = 0;
    for (start, end) in bounds.filter(|&(start, end)| start < end) {
        count += usize::from(start < previous_max);
        previous_max = previous_max.max(end);
    }
    count
}
