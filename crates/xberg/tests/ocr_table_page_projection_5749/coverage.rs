use xberg::types::{BoundingBox, Table};

fn bounded(table: &Table) -> bool {
    table.cells.len() <= 128
        && table
            .cells
            .iter()
            .all(|row| row.len() <= 32 && row.iter().all(|cell| cell.len() <= 1024))
}

fn nonempty_cells(row: &[String]) -> impl Iterator<Item = &str> {
    row.iter().map(|cell| cell.trim()).filter(|cell| !cell.is_empty())
}

fn row_covers(page: &[String], document: &[String]) -> bool {
    let mut available = nonempty_cells(document);
    nonempty_cells(page).all(|cell| available.any(|candidate| candidate == cell))
}

fn intersection(a: BoundingBox, b: BoundingBox) -> f64 {
    let width = a.x1.min(b.x1) - a.x0.max(b.x0);
    let height = a.y1.min(b.y1) - a.y0.max(b.y0);
    width.max(0.0) * height.max(0.0)
}

fn overlap_per_mille(page: &Table, document: &Table) -> Option<(u32, u32)> {
    let (a, b) = (page.bounding_box?, document.bounding_box?);
    let area = |rect: BoundingBox| {
        let area = (rect.x1 - rect.x0) * (rect.y1 - rect.y0);
        (rect.x1 > rect.x0 && rect.y1 > rect.y0 && area.is_finite() && area > 0.0).then_some(area)
    };
    let (page_area, document_area) = (area(a)?, area(b)?);
    let shared = intersection(a, b);
    let ratio = |whole| (1000.0 * (shared / whole).clamp(0.0, 1.0)).round() as u32;
    Some((ratio(page_area), ratio(document_area)))
}

pub(super) fn report(page: &Table, document: &Table) {
    assert_eq!(page.page_number, document.page_number);
    assert!(
        bounded(page) && bounded(document),
        "diagnostic grid exceeds bounded comparison"
    );
    let (mut absent, mut unique, mut ambiguous, mut same_row) = (0, 0, 0, 0);
    let mut last_unique = None;
    let mut matched = [false; 128];
    let (mut repeated_target, mut out_of_order) = (0, 0);
    for (index, row) in page.cells.iter().enumerate() {
        if nonempty_cells(row).next().is_none() {
            continue;
        }
        let mut matches = document
            .cells
            .iter()
            .enumerate()
            .filter(|&(_, candidate)| row_covers(row, candidate))
            .map(|(index, _)| index);
        match (matches.next(), matches.next()) {
            (None, _) => absent += 1,
            (_, Some(_)) => ambiguous += 1,
            (Some(target), None) => {
                unique += 1;
                repeated_target += usize::from(std::mem::replace(&mut matched[target], true));
                out_of_order += usize::from(last_unique.is_some_and(|last| last > target));
                last_unique = Some(target);
            }
        }
        same_row += usize::from(
            document
                .cells
                .get(index)
                .is_some_and(|candidate| row_covers(row, candidate)),
        );
    }
    let (page_overlap, document_overlap) =
        overlap_per_mille(page, document).expect("positive finite page grid rectangles");
    assert!(absent + unique + ambiguous > 0, "page grid has no cells");
    println!(
        "proof5749_coverage page_rows={} document_rows={} page_overlap={page_overlap} document_overlap={document_overlap} \
        page_cells={} document_cells={} absent={absent} unique={unique} ambiguous={ambiguous} same_row={same_row} \
        repeated_target={repeated_target} out_of_order={out_of_order}",
        page.cells.len(),
        document.cells.len(),
        page.cells.iter().map(|row| nonempty_cells(row).count()).sum::<usize>(),
        document
            .cells
            .iter()
            .map(|row| nonempty_cells(row).count())
            .sum::<usize>(),
    );
}

#[test]
fn ordered_cell_coverage_requires_each_repeated_cell_in_order() {
    let row = |cells: &[&str]| cells.iter().map(|cell| (*cell).to_owned()).collect::<Vec<_>>();
    let page = row(&["amount", "10", "10"]);
    assert!(row_covers(&page, &row(&["amount", "10", "other", "10"])));
    assert!(!row_covers(&page, &row(&["amount", "10"])));
    assert!(!row_covers(&page, &row(&["10", "10", "amount"])));
    assert!(!row_covers(&page, &row(&["amount", "10 10"])));
}
