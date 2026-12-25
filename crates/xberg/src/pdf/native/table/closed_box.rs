//! The closed-box flag of native tables, carried from the detector to document assembly.

use std::collections::HashMap;

use crate::types::{BoundingBox, Table};

/// For each emitted table, whether it lies on a native table that holds a closed box: both share a page and their
/// boxes overlap by at least half of the smaller box. Stitching and splitting change the native tables before
/// assembly, so the flag follows the page area and not the table's index. ~keep
pub(crate) fn mask(emitted: &[Table], native: &[Table], closed_box: &[bool]) -> Vec<bool> {
    let mut boxed: HashMap<u32, Vec<Option<BoundingBox>>> = HashMap::new();
    for (source, _) in native.iter().zip(closed_box).filter(|&(_, &boxed)| boxed) {
        boxed.entry(source.page_number).or_default().push(source.bounding_box);
    }
    emitted
        .iter()
        .map(|table| {
            boxed.get(&table.page_number).is_some_and(|sources| {
                sources
                    .iter()
                    .any(|&source| overlaps_by_half(source, table.bounding_box))
            })
        })
        .collect()
}

fn overlaps_by_half(a: Option<BoundingBox>, b: Option<BoundingBox>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    let width = a.x1.min(b.x1) - a.x0.max(b.x0);
    let height = a.y1.min(b.y1) - a.y0.max(b.y0);
    let area = |rect: BoundingBox| (rect.x1 - rect.x0) * (rect.y1 - rect.y0);
    width > 0.0 && height > 0.0 && width * height >= 0.5 * area(a).min(area(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table_at(page_number: u32, bounds: Option<[f64; 4]>) -> Table {
        Table {
            page_number,
            bounding_box: bounds.map(|[x0, y0, x1, y1]| BoundingBox { x0, y0, x1, y1 }),
            ..Default::default()
        }
    }

    #[test]
    fn an_emitted_table_on_a_flagged_native_table_is_flagged() {
        let native = [table_at(1, Some([0.0, 0.0, 100.0, 50.0]))];
        let emitted = [table_at(1, Some([0.0, 0.0, 100.0, 40.0]))];
        assert_eq!(mask(&emitted, &native, &[true]), [true]);
    }

    #[test]
    fn an_unflagged_native_table_flags_nothing() {
        let native = [table_at(1, Some([0.0, 0.0, 100.0, 50.0]))];
        let emitted = [table_at(1, Some([0.0, 0.0, 100.0, 50.0]))];
        assert_eq!(mask(&emitted, &native, &[false]), [false]);
    }

    #[test]
    fn the_flag_stays_on_its_page() {
        let native = [table_at(1, Some([0.0, 0.0, 100.0, 50.0]))];
        let emitted = [table_at(2, Some([0.0, 0.0, 100.0, 50.0]))];
        assert_eq!(mask(&emitted, &native, &[true]), [false]);
    }

    #[test]
    fn a_table_that_touches_less_than_half_of_the_smaller_box_is_not_flagged() {
        let native = [table_at(1, Some([0.0, 0.0, 100.0, 50.0]))];
        let emitted = [
            table_at(1, Some([90.0, 0.0, 190.0, 50.0])),
            table_at(1, Some([0.0, 200.0, 100.0, 250.0])),
            table_at(1, None),
        ];
        assert_eq!(mask(&emitted, &native, &[true]), [false, false, false]);
    }

    #[test]
    fn a_small_table_inside_a_flagged_box_is_flagged() {
        let native = [table_at(1, Some([0.0, 0.0, 400.0, 400.0]))];
        let emitted = [table_at(1, Some([10.0, 10.0, 50.0, 50.0]))];
        assert_eq!(mask(&emitted, &native, &[true]), [true]);
    }

    #[test]
    fn a_table_apart_from_a_flagged_box_on_both_axes_is_not_flagged() {
        let native = [table_at(1, Some([0.0, 0.0, 100.0, 50.0]))];
        let emitted = [table_at(1, Some([200.0, 200.0, 300.0, 250.0]))];
        assert_eq!(mask(&emitted, &native, &[true]), [false]);
    }
}
