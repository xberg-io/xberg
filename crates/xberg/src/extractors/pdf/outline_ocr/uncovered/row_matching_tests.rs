use super::*;
use std::cell::Cell;

#[derive(Default, Clone, Copy)]
struct PageWork {
    compared_rasters: usize,
    marks: usize,
    indexed: usize,
    exhaustive: usize,
}

thread_local! {
    static PAGE_WORK: Cell<Option<PageWork>> = const { Cell::new(None) };
}

pub(in super::super) fn with_page_work_comparison<T>(measure: impl FnOnce() -> T) -> T {
    assert!(PAGE_WORK.replace(Some(PageWork::default())).is_none());
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            PAGE_WORK.set(None);
        }
    }
    let _reset = Reset;
    let result = measure();
    let observed = PAGE_WORK.take().expect("active page measurement");
    assert_eq!(observed.compared_rasters, 2, "one raster must compare both polarities");
    assert!(observed.marks > 0 && observed.indexed > 0);
    assert!(
        observed.indexed < observed.exhaustive,
        "the index must skip comparisons on the rendered page"
    );
    println!(
        "drawn_page rasters={} marks={} exhaustive_checks={} indexed_checks={}",
        observed.compared_rasters, observed.marks, observed.exhaustive, observed.indexed
    );
    result
}

pub(super) fn reference_when_measuring(marks: &[Mark]) -> Option<(Vec<Row>, usize)> {
    PAGE_WORK.get().map(|_| exhaustive_rows(marks.to_vec()))
}

pub(super) fn record_page_comparison(rows: &[Row], expected: &[Row], indexed: usize, exhaustive: usize) {
    assert_eq!(rows, expected);
    assert!(indexed <= exhaustive);
    let mut work = PAGE_WORK.get().expect("active page measurement");
    work.compared_rasters += 1;
    work.marks += rows.iter().map(|row| row.count).sum::<usize>();
    work.indexed += indexed;
    work.exhaustive += exhaustive;
    PAGE_WORK.set(Some(work));
}

fn mark(x: usize, y: usize, width: usize, height: usize) -> Mark {
    Mark {
        x0: x,
        y0: y,
        x1: x + width - 1,
        y1: y + height - 1,
    }
}

fn exhaustive_rows(mut marks: Vec<Mark>) -> (Vec<Row>, usize) {
    marks.sort_unstable_by_key(|mark| (mark.x0, mark.y0));
    let mut rows: Vec<Row> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut checked = 0;
    for mark in marks {
        open.retain(|&index| {
            let last = rows[index].last;
            mark.x0 as f32 <= last.x1 as f32 + 4.0 * last.height()
        });
        checked += open.len();
        let best = open
            .iter()
            .filter_map(|&index| joining_gap(&rows[index].last, &mark).map(|gap| (index, gap)))
            .min_by_key(|&(_, gap)| gap);
        if let Some((index, _)) = best {
            let row = &mut rows[index];
            let right = row.last.x1.max(mark.x1);
            row.bounds = Mark {
                x0: row.bounds.x0.min(mark.x0),
                y0: row.bounds.y0.min(mark.y0),
                x1: row.bounds.x1.max(mark.x1),
                y1: row.bounds.y1.max(mark.y1),
            };
            row.last = Mark { x1: right, ..mark };
            row.count += 1;
        } else {
            open.push(rows.len());
            rows.push(Row {
                last: mark,
                bounds: mark,
                count: 1,
            });
        }
    }
    (rows, checked)
}

#[test]
fn indexed_rows_match_the_exhaustive_alignment() {
    for origin in [0, (1 << 24) + 1] {
        let mut marks = vec![
            mark(origin, 0, 6, 6),
            mark(origin, 7, 6, 6),
            mark(origin + 7, 3, 5, 9),
            mark(origin + 9, 8, 8, 6),
        ];
        for column in 0..24 {
            for band in 0..12 {
                let x = origin + 20 + 13 * column;
                let y = 17 + 11 * band + (column + band) % 4;
                let width = 3 + (column + band * 7) % 23;
                let height = 5 + (column * 13 + band) % 14;
                marks.push(mark(x, y, width, height));
            }
        }
        marks.reverse();
        assert_eq!(chain_marks(marks.clone(), &mut 0), exhaustive_rows(marks).0);
    }
    // Both open rows end at x=5, but the lower row opened first. ~keep
    let first = mark(0, 7, 6, 6);
    let second = mark(1, 0, 5, 6);
    let next = mark(7, 3, 5, 9);
    assert_eq!(joining_gap(&first, &next), Some(2));
    assert_eq!(joining_gap(&second, &next), Some(2));
    let tie = chain_marks(vec![first, second, next], &mut 0);
    assert_eq!(tie.iter().map(|row| row.count).collect::<Vec<_>>(), [2, 1]);
}

#[test]
fn indexed_rows_bound_matching_work_for_a_tall_active_column() {
    let count = 512;
    let first: Vec<_> = (0..count).map(|index| mark(0, index * 12, 4, 6)).collect();
    let second: Vec<_> = (0..count).map(|index| mark(8, index * 12, 4, 6)).collect();
    let marks: Vec<_> = first.iter().chain(&second).copied().collect();
    let (baseline, checked) = exhaustive_rows(marks.clone());
    assert_eq!(checked, count * (count - 1) / 2 + count * count);
    let mut inspected = 0;
    assert_eq!(chain_marks(marks, &mut inspected), baseline);
    assert!(baseline.iter().all(|row| row.count == 2));
    assert_eq!(inspected, count);
    println!(
        "drawn_rows marks={} exhaustive_checks={checked} indexed_checks={inspected}",
        count * 2
    );
}
