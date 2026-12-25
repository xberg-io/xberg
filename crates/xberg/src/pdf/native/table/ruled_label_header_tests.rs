use super::*;

use crate::pdf::table_reconstruct::HocrWord;

const WORD_HEIGHT: u32 = 8;
const HEADER_TOP: u32 = 90;
const BODY_TOP: u32 = 108;
const BODY_PITCH: u32 = 10;
const BODY_ROWS: u32 = 8;
const RULE_Y: f32 = 100.0;

fn word(text: &str, left: u32, top: u32, width: u32) -> HocrWord {
    HocrWord {
        text: text.to_string(),
        left,
        top,
        width,
        height: WORD_HEIGHT,
        confidence: 95.0,
    }
}

/// Two side-by-side holdings schedules under one `Security | Shares | Value` label row whose centre
/// sits 18 points above the first body row's at an 8-point word height, beyond the 15.4-point region
/// split gap (pb_fqr-retail-blackrock-global-allocation-fund-inc_page8).
fn holdings_body() -> Vec<HocrWord> {
    let mut words = Vec::new();
    for row in 0..BODY_ROWS {
        let top = BODY_TOP + row * BODY_PITCH;
        for offset in [0, 291] {
            // A security name and its dot leader are several text words, so the rows are not
            // numeric-dense and `attach_aligned_numeric_headers` leaves the label row alone.
            words.push(word(&format!("Holding{row}"), 18 + offset, top, 40));
            words.push(word("Corp.", 60 + offset, top, 20));
            words.push(word("..........", 82 + offset, top, 36));
            words.push(word(&format!("{},800", 100 + row), 196 + offset, top, 28));
            words.push(word(&format!("3,{},671", 200 + row), 253 + offset, top, 36));
        }
    }
    words
}

fn label_row() -> Vec<HocrWord> {
    [0, 291]
        .into_iter()
        .flat_map(|offset| {
            [
                word("Security", 18 + offset, HEADER_TOP, 30),
                word("Shares", 199 + offset, HEADER_TOP, 22),
                word("Value", 269 + offset, HEADER_TOP, 20),
            ]
        })
        .collect()
}

fn rule_under_labels() -> Vec<HeaderRule> {
    [18.0, 309.0]
        .into_iter()
        .map(|left| HeaderRule {
            y: RULE_Y,
            left,
            right: left + 276.0,
        })
        .collect()
}

fn regions_holding(regions: &[Vec<HocrWord>], text: &str) -> Vec<usize> {
    regions
        .iter()
        .enumerate()
        .filter(|(_, region)| region.iter().any(|word| word.text == text))
        .map(|(index, _)| index)
        .collect()
}

#[test]
fn a_ruled_label_row_joins_the_table_regions_it_heads() {
    let mut words = holdings_body();
    words.extend(label_row());

    let regions = cluster_words_into_vertical_regions_with_rules(&words, &rule_under_labels());

    for label in ["Security", "Shares", "Value"] {
        let owners = regions_holding(&regions, label);
        assert!(!owners.is_empty(), "{label} must join a table region");
        for owner in owners {
            assert!(
                regions[owner].iter().any(|word| word.text.starts_with("Holding")),
                "{label} must join a region holding the body rows"
            );
        }
    }
}

#[test]
fn a_label_row_without_a_rule_stays_out_of_the_table() {
    let mut words = holdings_body();
    words.extend(label_row());

    let regions = cluster_words_into_vertical_regions_with_rules(&words, &[]);

    assert!(regions_holding(&regions, "Security").is_empty());
    assert!(!regions_holding(&regions, "Holding0").is_empty());
}

#[test]
fn a_ruled_heading_over_one_column_is_not_a_header_row() {
    let mut words = holdings_body();
    words.extend([word("Common", 18, HEADER_TOP, 30), word("Stocks", 50, HEADER_TOP, 26)]);

    let regions = cluster_words_into_vertical_regions_with_rules(&words, &rule_under_labels());

    assert!(regions_holding(&regions, "Common").is_empty());
}

/// A record table: three record identifiers at the left margin, each followed by continuation
/// lines whose key cell is blank, and a measure-name column that wraps on every line.
fn record_body() -> Vec<HocrWord> {
    let mut words = Vec::new();
    for row in 0..16u32 {
        let top = BODY_TOP + row * BODY_PITCH;
        let key = if row % 6 == 0 {
            word(&format!("0125{row}–01–C–LTSS"), 18, top, 70)
        } else {
            word("(MLTSS–2) and", 25, top, 54)
        };
        words.push(key);
        words.push(word("Long-Term Serv-", 200, top, 64));
    }
    words
}

/// A three-line label block, every row of which sets two labels (`CMIT ID | Measure steward`,
/// `Type of data | source`, `Technical specifications | 33`).
fn multi_row_label_block() -> Vec<HocrWord> {
    [
        ("CMIT ID", "Measure steward"),
        ("Type of data", "source"),
        ("Technical specifications", "33"),
    ]
    .into_iter()
    .enumerate()
    .flat_map(|(row, (left, right))| {
        let top = HEADER_TOP - 20 + row as u32 * 8;
        [word(left, 18, top, 60), word(right, 200, top, 60)]
    })
    .collect()
}

fn rule_under_label_block() -> Vec<HeaderRule> {
    vec![HeaderRule {
        y: 98.0,
        left: 18.0,
        right: 290.0,
    }]
}

#[test]
fn a_multi_row_label_block_joins_the_record_table_it_heads() {
    let mut words = record_body();
    words.extend(multi_row_label_block());

    let regions = cluster_words_into_vertical_regions_with_rules(&words, &rule_under_label_block());

    for label in ["CMIT ID", "Measure steward", "source"] {
        let owners = regions_holding(&regions, label);
        assert!(!owners.is_empty(), "{label} must join the record table");
        for owner in owners {
            assert!(
                regions[owner].iter().any(|word| word.text == "Long-Term Serv-"),
                "{label} must join a region holding the record rows"
            );
        }
    }
}

#[test]
fn a_multi_row_label_block_over_an_ordinary_table_stays_out() {
    let mut words = holdings_body();
    words.extend(multi_row_label_block());

    let regions = cluster_words_into_vertical_regions_with_rules(&words, &rule_under_label_block());

    for label in ["CMIT ID", "Measure steward", "source"] {
        for owner in regions_holding(&regions, label) {
            assert!(
                !regions[owner].iter().any(|word| word.text.starts_with("Holding")),
                "{label} must not join an ordinary table it does not head"
            );
        }
    }
}

fn two_labels(top: u32) -> Vec<HocrWord> {
    vec![word("Alpha", 0, top, 30), word("Beta", 100, top, 30)]
}

#[test]
fn header_attachment_work_is_linear_in_unruled_label_regions() {
    const REGIONS: u32 = 20_000;
    let mut regions: Vec<Vec<HocrWord>> = (0..REGIONS).map(|region| two_labels(region * 20)).collect();
    let rules = [HeaderRule {
        y: -100.0,
        left: 0.0,
        right: 300.0,
    }];
    let budget = WorkBudget::new(usize::MAX);
    attach_ruled_label_headers_within(&mut regions, &rules, WORD_HEIGHT, 4, &budget);
    assert_eq!(regions.len(), REGIONS as usize);
    // Per header: one candidate, two words against it and two words indexed.
    assert_eq!(budget.used(), 5 * (REGIONS as usize - 1));
}

#[test]
fn every_ruled_header_joins_its_table_in_linear_work() {
    const TABLES: u32 = 10_000;
    let mut regions = Vec::new();
    let mut rules = Vec::new();
    for table in 0..TABLES {
        let top = table * 100;
        regions.push(two_labels(top));
        regions.push(vec![word("12", 0, top + 14, 30), word("34", 100, top + 14, 30)]);
        rules.push(HeaderRule {
            y: (top + 11) as f32,
            left: 0.0,
            right: 300.0,
        });
    }
    let budget = WorkBudget::new(usize::MAX);
    attach_ruled_label_headers_within(&mut regions, &rules, WORD_HEIGHT, 4, &budget);
    assert_eq!(regions.len(), TABLES as usize);
    let texts: Vec<&str> = regions[0].iter().map(|word| word.text.as_str()).collect();
    assert_eq!(texts, ["12", "34", "Alpha", "Beta"]);
    // Per table: one candidate, two words against it, two words indexed and one rule.
    assert_eq!(budget.used(), 6 * TABLES as usize);
}

#[test]
fn a_spent_header_budget_leaves_the_regions_as_they_were() {
    let mut regions = vec![two_labels(0), vec![word("12", 0, 14, 30), word("34", 100, 14, 30)]];
    let rules = [HeaderRule {
        y: 11.0,
        left: 0.0,
        right: 300.0,
    }];
    attach_ruled_label_headers_within(&mut regions, &rules, WORD_HEIGHT, 4, &WorkBudget::new(0));
    assert_eq!(regions.len(), 2);
    assert_eq!(regions[0].len(), 2);
}
