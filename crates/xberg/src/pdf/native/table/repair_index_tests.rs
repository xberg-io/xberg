use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::structure::table_extractor::{TableCell, TableRow};

use super::super::open_year_row;
use super::*;

fn span(text: &str, y: f32) -> TextSpan {
    TextSpan {
        text: text.into(),
        bbox: Rect::new(0.0, y, 5.0, 8.0),
        ..Default::default()
    }
}

#[test]
fn spans_in_a_band_keep_page_order() {
    let spans = [span("c", 30.0), span("a", 11.0), span("x", 90.0), span("b", 10.0)];
    let index = RepairIndex::new(Default::default(), &spans, &[]);
    let found: Vec<&str> = index
        .spans_between(10.0, 30.0)
        .expect("within budget")
        .into_iter()
        .map(|span| span.text.as_str())
        .collect();
    assert_eq!(found, ["c", "a", "b"]);
    assert_eq!(index.budget.used(), 4);
}

#[test]
fn a_divider_crosses_the_baseline_only_at_its_x() {
    let paths = [PathContent::line(10.0, 0.0, 10.0, 10.0)];
    let index = RepairIndex::new(Default::default(), &[], &paths);
    assert!(index.has_divider(10.0, 2.0));
    assert!(!index.has_divider(20.0, 2.0));
    assert!(!index.has_divider(10.0, 12.0));
}

#[test]
fn a_spent_repair_budget_finds_nothing() {
    let paths = [PathContent::line(10.0, 0.0, 10.0, 10.0)];
    let spans = [span("a", 10.0)];
    let index = RepairIndex::new(Default::default(), &spans, &paths);
    assert_eq!(index.budget.charge(MAX_REPAIR_WORK), Some(()));
    assert!(index.spans_between(0.0, 20.0).is_none());
    assert!(index.glyphs_between(0.0, 20.0).is_none());
    assert!(!index.has_divider(10.0, 2.0));
}

fn cell(text: &str, x: f32) -> TableCell {
    TableCell {
        text: text.into(),
        spans: vec![span(text, 2.0)],
        mcids: Vec::new(),
        colspan: 1,
        rowspan: 1,
        bbox: Some(Rect::new(x, 2.0, 10.0, 8.0)),
        is_header: false,
    }
}

#[test]
fn an_open_year_value_is_not_applied_when_the_second_candidate_is_unread() {
    let row = TableRow {
        cells: vec![cell("1.00", 10.0), cell("2.00", 20.0), cell("3.00", 30.0)],
        is_header: false,
    };
    let candidate = TextSpan {
        text: "3.00 5.00".into(),
        bbox: Rect::new(30.0, 2.0, 18.0, 8.0),
        ..Default::default()
    };
    let glyphs: Vec<TextChar> = "5.00"
        .chars()
        .enumerate()
        .map(|(index, char)| {
            let x = 42.0 + index as f32;
            TextChar {
                char,
                origin_x: x,
                origin_y: 2.0,
                bbox: Rect::new(x, 2.0, 1.0, 8.0),
                ..Default::default()
            }
        })
        .collect();
    let glyphs = Arc::new(glyphs);
    let edges = [0.0, 10.0, 40.0, 50.0];

    let single = [candidate.clone()];
    let index = RepairIndex::new(glyphs.clone(), &single, &[]);
    let (_, value, _) = open_year_row(&row, &index, edges).expect("one candidate is applied");
    assert_eq!(value.text, "5.00");
    assert_eq!(index.budget.used(), 7);

    let both = [candidate.clone(), candidate];
    let mut index = RepairIndex::new(glyphs, &both, &[]);
    assert!(open_year_row(&row, &index, edges).is_none());
    assert_eq!(index.budget.used(), 13);

    // Enough for the span lookup and the first candidate's glyphs only. ~keep
    index.budget = WorkBudget::new(8);
    assert!(open_year_row(&row, &index, edges).is_none());
}
