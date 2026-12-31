use super::*;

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
            row.bounds.x1 = right;
            row.bounds.y0 = row.bounds.y0.min(mark.y0);
            row.bounds.y1 = row.bounds.y1.max(mark.y1);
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
        assert_eq!(chain_marks(marks.clone()), exhaustive_rows(marks).0);
    }
    let tie = chain_marks(vec![mark(0, 0, 6, 6), mark(0, 7, 6, 6), mark(7, 3, 5, 9)]);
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
    assert_eq!(chain_marks(marks), baseline);
    assert!(baseline.iter().all(|row| row.count == 2));

    let mut open = OpenRows::default();
    let mut inspected = 0;
    for (index, first) in first.iter().copied().enumerate() {
        inspected += open.candidates(first, 5).count();
        open.insert(index, first);
    }
    for (index, second) in second.into_iter().enumerate() {
        let candidates: Vec<_> = open.candidates(second, 5).collect();
        assert_eq!(candidates, [index]);
        inspected += candidates.len();
        open.remove(index, first[index]);
        open.insert(index, second);
    }
    assert_eq!(inspected, count);
    println!(
        "drawn_rows marks={} exhaustive_checks={checked} indexed_checks={inspected}",
        count * 2
    );
}
