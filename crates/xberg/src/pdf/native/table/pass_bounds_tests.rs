use xberg_native_pdf::elements::PathContent;

use super::super::SegmentedRule;
use super::*;

fn word(text: &str, left: u32, top: u32, width: u32) -> HocrWord {
    HocrWord {
        text: text.to_string(),
        left,
        top,
        width,
        height: 8,
        confidence: 95.0,
    }
}

#[test]
fn a_refused_charge_spends_the_rest_of_the_budget() {
    let budget = WorkBudget::new(5);
    assert_eq!(budget.charge(3), Some(()));
    assert_eq!(budget.charge(3), None);
    assert_eq!(budget.charge(1), None);
    assert_eq!(budget.used(), 5);
}

#[test]
fn row_support_counts_each_row_once_per_candidate() {
    let rows = vec![vec![10, 12, 14, 50], vec![13], vec![], vec![0, 100]];
    let candidates = [0, 10, 14, 14, 17, 50, 100, u32::MAX];
    let expected: Vec<usize> = candidates
        .iter()
        .map(|&candidate| {
            rows.iter()
                .filter(|row| row.iter().any(|center: &u32| center.abs_diff(candidate) <= 3))
                .count()
        })
        .collect();
    assert_eq!(expected, [1, 2, 2, 2, 1, 1, 1, 0]);
    assert_eq!(row_support(&rows, &candidates, 3), expected);
}

#[test]
fn word_spans_overlap_matches_a_scan_of_the_words() {
    let words = [word("a", 0, 0, 100), word("b", 10, 0, 5), word("c", 200, 0, 10)];
    let spans = WordSpans::new(&words);
    for (left, right) in [
        (90.0, 95.0),
        (100.0, 200.0),
        (99.5, 100.0),
        (205.0, 300.0),
        (210.0, 220.0),
    ] {
        let scanned = words
            .iter()
            .any(|word| (word.left as f32) < right && left < word.right() as f32);
        assert_eq!(spans.overlaps(left, right), scanned, "{left}..{right}");
    }
}

#[test]
fn region_extents_follow_appended_and_removed_regions() {
    let regions = vec![vec![word("a", 10, 40, 5)], vec![word("b", 0, 20, 5)], Vec::new()];
    let mut extents = RegionExtents::new(&regions);
    let budget = WorkBudget::new(usize::MAX);
    assert_eq!(extents.with_top_in(0, 40, 2, &budget), Some(vec![(0, 40), (1, 20)]));
    extents.append(0, &word("c", 2, 5, 30));
    extents.remove(1);
    assert_eq!(extents.with_top_in(0, 40, 2, &budget), Some(vec![(0, 5)]));
    assert_eq!(extents.horizontal(0), (2, 32));
}

#[test]
fn a_foot_index_returns_the_words_ending_in_the_range() {
    let words = [word("low", 0, 100, 5), word("high", 0, 0, 5), word("middle", 0, 50, 5)];
    let feet = FootIndex::new(&words);
    let found: Vec<&str> = feet
        .between(58.0, 108.0)
        .iter()
        .map(|word| word.text.as_str())
        .collect();
    assert_eq!(found, ["middle", "low"]);
}

#[test]
fn a_spanning_rule_is_found_within_the_edge_tolerance() {
    let tolerance = crate::pdf::rules::GRID_EDGE_ALIGN_TOLERANCE_PTS;
    let ys = [10.0, 40.0];
    assert!(super::super::paths_span_band_at(&ys, 40.0 + tolerance));
    assert!(super::super::paths_span_band_at(&ys, 10.0 - tolerance));
    assert!(!super::super::paths_span_band_at(&ys, 40.0 + 2.0 * tolerance));
    assert!(!super::super::paths_span_band_at(&ys, 25.0));
}

#[test]
fn fortran_field_columns_come_from_the_rows_of_uniform_numbers() {
    let mut region = vec![word("Coefficients", 0, 0, 60)];
    for row in 1..3 {
        region.push(word("0.12345678E+01", 10, row * 20, 80));
        region.push(word("-.98765432E-02", 100, row * 20, 80));
    }
    assert_eq!(super::super::fixed_width_fortran_columns(&region), Some(vec![10, 100]));
}

#[test]
fn underline_work_is_counted_and_refused_past_the_budget() {
    let words = [word("a", 10, 92, 50), word("b", 65, 92, 55), word("far", 10, 300, 50)];
    let feet = FootIndex::new(&words);
    let rule = |segments: Vec<(f32, f32)>| SegmentedRule {
        x0: 10.0,
        x1: 120.0,
        y: 100.0,
        covered: 105.0,
        segments,
    };
    for (segments, expected) in [
        (vec![(10.0, 60.0), (65.0, 120.0)], true),
        (vec![(10.0, 40.0), (85.0, 120.0)], false),
    ] {
        let rule = rule(segments);
        let budget = WorkBudget::new(usize::MAX);
        assert_eq!(rule.underlines(&feet, 200.0, &budget), Some(expected));
        // Two words in reach, one more for the lookup, then two segments over two words. ~keep
        assert_eq!(budget.used(), 7);
        assert_eq!(rule.underlines(&feet, 200.0, &WorkBudget::new(0)), None);
        assert_eq!(rule.underlines(&feet, 200.0, &WorkBudget::new(6)), None);
    }
}

#[test]
fn a_segmented_rule_past_the_underline_budget_is_not_credited() {
    let regions = [vec![word("a", 10, 92, 30), word("b", 90, 92, 30)]];
    let paths = [
        PathContent::line(10.0, 96.0, 60.0, 96.0),
        PathContent::line(65.0, 96.0, 120.0, 96.0),
    ];
    let count = |budget: usize| {
        super::super::horizontal_rules_for_regions_within(&paths, &regions, 200.0, &WorkBudget::new(budget))
    };
    assert_eq!(count(usize::MAX), [1]);
    assert_eq!(count(0), [0]);
}
