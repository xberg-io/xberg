//! The restored-row copy rule, one test for each cell of the expected-behaviour table. Each cell runs
//! in two unrelated domains: a product table (`A`) and a bibliography (`B`). The expected rows follow
//! from how each input is built, never from the code under test. ~keep

use super::restored_row_budget::without_covered_words;
use super::{LayerFirst, finish_mixed_layer_prepend, flat_ocr_page_document};

/// The rows and the lines that one domain shares across its cells. ~keep
struct Domain {
    tag: &'static str,
    row: String,
    left: String,
    right: String,
    other: String,
    foreign: &'static str,
    foreign2: &'static str,
    caption: String,
    caption2: String,
    caption3: String,
}

const WORDS: [&str; 14] = [
    "bako", "dilu", "menu", "pasi", "tove", "wuga", "fika", "rone", "sulo", "hige", "navo", "cebi", "lasa", "joko",
];

fn domains() -> [Domain; 2] {
    let w = WORDS;
    let product = Domain {
        tag: "A",
        row: format!("{} {} {} 12", w[0], w[1], w[2]),
        left: format!("{} {}", w[0], w[1]),
        right: format!("{} 12", w[2]),
        other: format!("{} {} 40", w[3], w[4]),
        foreign: "Il",
        foreign2: "Il7",
        caption: format!("{} {} {}", w[5], w[6], w[7]),
        caption2: format!("{} {}", w[8], w[9]),
        caption3: format!("{} {}", w[10], w[11]),
    };
    let bibliography = Domain {
        tag: "B",
        row: format!("{}, {}. {} (1998) pp. 41", w[0], w[1], w[2]),
        left: format!("{}, {}.", w[0], w[1]),
        right: format!("{} (1998) pp. 41", w[2]),
        other: format!("{}, {}. {} (2004) pp. 7", w[3], w[4], w[5]),
        foreign: "Tl",
        foreign2: "Tl9",
        caption: format!("{} {} {}", w[6], w[7], w[8]),
        caption2: format!("{} {}", w[9], w[10]),
        caption3: format!("{} {}x", w[11], w[0]),
    };
    [product, bibliography]
}

impl Domain {
    fn leader_row(&self) -> String {
        format!("{} . . . . {}", self.left, self.right)
    }

    fn row_words(&self) -> Vec<&str> {
        self.row.split_whitespace().collect()
    }
}

fn first(layer: &[&str], source: &str) -> LayerFirst {
    LayerFirst {
        band_rule: false,
        lines: layer.join("\n"),
        lost_glyphs: 0,
        source_layer: source.into(),
        misread_ocr_rows: Vec::new(),
        row_regions: Vec::new(),
    }
}

/// The rows that the restore writes whole for `layer` rows against `ocr`, with `removed` OCR lines
/// leaving the page. ~keep
fn written(layer: &[&str], source: &str, ocr: &str, removed: &[usize]) -> String {
    let removed: ahash::AHashSet<usize> = removed.iter().copied().collect();
    without_covered_words(&first(layer, source), ocr, &removed).lines
}

fn check(domain: &Domain, cell: &str, layer: &[&str], source: Option<&str>, ocr: &str, kept: &[&str]) {
    check_removed(domain, cell, layer, source, ocr, &[], kept);
}

fn check_removed(
    domain: &Domain,
    cell: &str,
    layer: &[&str],
    source: Option<&str>,
    ocr: &str,
    removed: &[usize],
    kept: &[&str],
) {
    let source = source.map_or_else(|| layer.join("\n"), str::to_owned);
    assert_eq!(
        written(layer, &source, ocr, removed),
        kept.join("\n"),
        "cell {cell} in domain {} for ocr {ocr:?}",
        domain.tag
    );
}

#[test]
fn f1_a_plain_row_with_one_foreign_word_inside_its_copy_is_written() {
    for d in domains() {
        let w = d.row_words();
        let inside = [&w[..2], &[d.foreign], &w[2..]].concat().join(" ");
        check(&d, "F1", &[&d.row], None, &format!("{inside}\n{}", d.other), &[&d.row]);
    }
}

#[test]
fn f2_a_leader_row_with_a_noise_word_at_the_leader_is_dropped() {
    for d in domains() {
        let ocr = format!("{} {} {}\n{}", d.left, d.foreign, d.right, d.other);
        check(&d, "F2", &[&d.leader_row()], None, &ocr, &[]);
    }
}

#[test]
fn f3_a_foreign_word_of_the_native_layer_keeps_the_leader_row() {
    for d in domains() {
        let leader = d.leader_row();
        let word = d.caption.split_whitespace().next().unwrap();
        let ocr = format!("{} {word} {}\n{}", d.left, d.right, d.other);
        let source = format!("{leader}\n{}", d.caption);
        check(&d, "F3", &[&leader], Some(&source), &ocr, &[&leader]);
    }
}

#[test]
fn f4_two_foreign_words_at_the_leader_keep_the_row() {
    for d in domains() {
        let ocr = format!("{} {} {} {}\n{}", d.left, d.foreign, d.foreign2, d.right, d.other);
        check(&d, "F4", &[&d.leader_row()], None, &ocr, &[&d.leader_row()]);
    }
}

#[test]
fn f5_a_glyph_between_words_never_takes_a_foreign_word() {
    for d in domains() {
        let w = d.row_words();
        let glyph_row = [&w[..2], &["×"], &w[2..]].concat().join(" ");
        let read = [&w[..2], &["x"], &w[2..]].concat().join(" ");
        check(
            &d,
            "F5",
            &[&glyph_row],
            None,
            &format!("{read}\n{}", d.other),
            &[&glyph_row],
        );
    }
}

#[test]
fn f6_a_leader_row_with_a_foreign_word_elsewhere_and_a_line_split_is_written() {
    for d in domains() {
        let mut right = d.right.split_whitespace();
        let (first_word, rest) = (right.next().unwrap(), right.collect::<Vec<_>>().join(" "));
        let ocr = format!("{}\n{}\n{first_word} {} {rest}", d.left, d.caption, d.foreign);
        check(&d, "F6", &[&d.leader_row()], None, &ocr, &[&d.leader_row()]);
    }
}

#[test]
fn f7_a_leader_row_with_noise_beside_other_lines_is_dropped() {
    for d in domains() {
        let ocr = format!("{} {} {}\n{}\n{}", d.left, d.foreign, d.right, d.other, d.caption);
        check(&d, "F7", &[&d.leader_row()], None, &ocr, &[]);
    }
}

#[test]
fn s1_a_copy_split_by_one_whole_line_is_dropped() {
    for d in domains() {
        let ocr = format!("{}\n{}\n{}\n{}", d.left, d.caption, d.right, d.other);
        check(&d, "S1", &[&d.row], None, &ocr, &[]);
    }
}

#[test]
fn s2_a_copy_split_by_two_whole_lines_is_dropped() {
    for d in domains() {
        let ocr = format!("{}\n{}\n{}\n{}", d.left, d.caption, d.caption2, d.right);
        check(&d, "S2", &[&d.row], None, &ocr, &[]);
    }
}

#[test]
fn s3_a_copy_split_by_three_whole_lines_is_written() {
    for d in domains() {
        let ocr = format!("{}\n{}\n{}\n{}\n{}", d.left, d.caption, d.caption2, d.caption3, d.right);
        check(&d, "S3", &[&d.row], None, &ocr, &[&d.row]);
    }
}

#[test]
fn s4_a_copy_split_inside_a_line_is_written() {
    for d in domains() {
        let ocr = format!("{} {}\n{}\n{} {}", d.left, d.caption, d.caption2, d.caption3, d.right);
        check(&d, "S4", &[&d.row], None, &ocr, &[&d.row]);
    }
}

#[test]
fn s5_a_blank_line_between_the_parts_keeps_the_row() {
    for d in domains() {
        let ocr = format!("{}\n\n{}\n{}", d.left, d.caption, d.right);
        check(&d, "S5", &[&d.row], None, &ocr, &[&d.row]);
    }
}

#[test]
fn k1_a_row_with_a_word_the_ocr_text_lacks_is_written() {
    for d in domains() {
        let w = d.row_words();
        let ocr = format!("{}\n{}", w[..w.len() - 1].join(" "), d.other);
        check(&d, "K1", &[&d.row], None, &ocr, &[&d.row]);
    }
}

#[test]
fn k2_a_row_in_another_word_order_is_written() {
    for d in domains() {
        let reversed: Vec<&str> = d.row_words().into_iter().rev().collect();
        check(
            &d,
            "K2",
            &[&d.row],
            None,
            &format!("{}\n{}", reversed.join(" "), d.other),
            &[&d.row],
        );
    }
}

#[test]
fn k3_words_scattered_over_other_lines_keep_the_row() {
    for d in domains() {
        let scattered: Vec<String> = d
            .row_words()
            .iter()
            .map(|word| format!("{} {word} {}", d.caption, d.caption2))
            .collect();
        check(&d, "K3", &[&d.row], None, &scattered.join("\n"), &[&d.row]);
    }
}

#[test]
fn k4_one_copy_serves_one_of_two_equal_rows() {
    for d in domains() {
        check(
            &d,
            "K4",
            &[&d.row, &d.row],
            None,
            &format!("{}\n{}", d.row, d.other),
            &[&d.row],
        );
    }
}

#[test]
fn k5_two_rows_read_across_one_line_are_both_written() {
    for d in domains() {
        let (w, o): (Vec<&str>, Vec<&str>) = (d.row_words(), d.other.split_whitespace().collect());
        let ocr = format!("{} {} {} {}", w[0], o[0], w[1..].join(" "), o[1..].join(" "));
        check(&d, "K5", &[&d.row, &d.other], None, &ocr, &[&d.row, &d.other]);
    }
}

#[test]
fn b1_an_exact_run_is_dropped() {
    for d in domains() {
        check(&d, "B1", &[&d.row], None, &format!("{}\n{}", d.row, d.other), &[]);
    }
}

#[test]
fn b2_a_row_with_no_copy_stays_byte_for_byte() {
    for d in domains() {
        let padded = format!("  {}  ", d.row);
        check(&d, "B2", &[&padded], None, &d.other, &[&padded]);
    }
}

#[test]
fn b3_a_run_over_two_lines_is_dropped() {
    for d in domains() {
        check(&d, "B3", &[&d.row], None, &format!("{}\n{}", d.left, d.right), &[]);
    }
}

#[test]
fn b4_a_copy_in_another_case_misreads_the_row_and_the_row_is_written() {
    for d in domains() {
        check(
            &d,
            "B4",
            &[&d.row],
            None,
            &format!("{}\n{}", d.row.to_uppercase(), d.other),
            &[&d.row],
        );
    }
}

#[test]
fn r1_a_copy_only_in_a_removed_line_is_no_copy() {
    for d in domains() {
        check_removed(
            &d,
            "R1",
            &[&d.row],
            None,
            &format!("{}\n{}", d.row, d.other),
            &[0],
            &[&d.row],
        );
    }
}

#[test]
fn r2_a_copy_in_a_kept_line_beside_a_removed_line_is_dropped() {
    for d in domains() {
        check_removed(&d, "R2", &[&d.row], None, &format!("{}\n{}", d.other, d.row), &[0], &[]);
    }
}

#[test]
fn r3_a_leader_copy_with_noise_in_a_removed_line_is_no_copy() {
    for d in domains() {
        let ocr = format!("{} {} {}\n{}", d.left, d.foreign, d.right, d.other);
        check_removed(&d, "R3", &[&d.leader_row()], None, &ocr, &[0], &[&d.leader_row()]);
    }
}

#[test]
fn r4_a_leader_copy_with_noise_in_a_kept_line_is_dropped() {
    for d in domains() {
        let ocr = format!("{}\n{} {} {}", d.other, d.left, d.foreign, d.right);
        check_removed(&d, "R4", &[&d.leader_row()], None, &ocr, &[0], &[]);
    }
}

/// The short and the long row of one contest, and the OCR rows that read them. ~keep
struct Contest {
    short: String,
    long: String,
}

fn contests() -> [Contest; 2] {
    let w = WORDS;
    let build = |w: [String; 4]| Contest {
        short: format!("{} {} {}", w[1], w[2], w[3]),
        long: w.join(" "),
    };
    [
        build([w[0].into(), w[1].into(), w[2].into(), w[3].into()]),
        build([format!("{},", w[0]), w[1].into(), w[2].into(), w[3].into()]),
    ]
}

#[test]
fn a1_a_short_row_inside_a_longer_ocr_row_does_not_take_its_words() {
    for c in contests() {
        let ocr = format!("{} 283\n{} 283", c.long, c.short);
        assert_eq!(
            written(&[&c.short, &c.long], &format!("{}\n{}", c.short, c.long), &ocr, &[]),
            "",
            "{}",
            c.long
        );
    }
}

#[test]
fn a2_the_same_rows_in_the_other_order_are_both_dropped() {
    for c in contests() {
        let ocr = format!("{} 283\n{} 283", c.long, c.short);
        assert_eq!(
            written(&[&c.long, &c.short], &format!("{}\n{}", c.long, c.short), &ocr, &[]),
            "",
            "{}",
            c.long
        );
    }
}

#[test]
fn a3_a_case_misread_of_the_short_row_keeps_the_short_row_and_drops_the_long_one() {
    for c in contests() {
        let mut parts: Vec<String> = c.short.split(' ').map(str::to_owned).collect();
        parts[0] = parts[0].to_uppercase();
        let misread = parts.join(" ");
        let ocr = format!("{misread} 283\n{} 283", c.long);
        let source = format!("{}\n{}", c.short, c.long);
        assert_eq!(written(&[&c.short, &c.long], &source, &ocr, &[]), c.short, "{}", c.long);
    }
}

#[test]
fn a4_a_short_row_with_no_copy_of_its_own_is_written() {
    for c in contests() {
        let ocr = format!("{} 283", c.long);
        let source = format!("{}\n{}", c.short, c.long);
        assert_eq!(written(&[&c.short, &c.long], &source, &ocr, &[]), c.short, "{}", c.long);
    }
}

/// The page the product writes for `layer` rows against `ocr`, in the flat route and in the
/// structured route. ~keep
fn product_pages(layer: &[&str], source: &str, ocr: &str) -> (String, Vec<String>) {
    let first = first(layer, source);
    let mut flat = ocr.to_owned();
    let mut structured = flat_ocr_page_document(ocr);
    finish_mixed_layer_prepend(&mut flat, Some(&mut structured), &first);
    let elements = structured
        .elements
        .iter()
        .map(|element| element.text.to_string())
        .collect();
    (flat, elements)
}

#[test]
fn the_page_drops_a_leader_row_the_ocr_text_holds_with_a_noise_word() {
    for d in domains() {
        let ocr = format!("{} {} {}\n{}", d.left, d.foreign, d.right, d.other);
        let (flat, elements) = product_pages(&[&d.leader_row()], &d.leader_row(), &ocr);
        assert_eq!(flat, ocr, "flat page in domain {}", d.tag);
        assert_eq!(elements.join("\n"), ocr, "structured page in domain {}", d.tag);
    }
}

#[test]
fn the_page_drops_a_row_the_ocr_text_holds_over_a_line_split() {
    for d in domains() {
        let ocr = format!("{}\n{}\n{}\n{}", d.left, d.caption, d.right, d.other);
        let (flat, elements) = product_pages(&[&d.row], &d.row, &ocr);
        assert_eq!(flat, ocr, "flat page in domain {}", d.tag);
        assert_eq!(elements.join("\n"), ocr, "structured page in domain {}", d.tag);
    }
}

#[test]
fn the_page_keeps_the_glyph_row_beside_its_ocr_copy() {
    for d in domains() {
        let w = d.row_words();
        let glyph_row = [&w[..2], &["×"], &w[2..]].concat().join(" ");
        let read = [&w[..2], &["x"], &w[2..]].concat().join(" ");
        let (flat, _) = product_pages(&[&glyph_row], &glyph_row, &read);
        assert_eq!(flat, format!("{glyph_row}\n\n{read}"), "domain {}", d.tag);
    }
}

/// A page of `rows` rows of ten words each, every row with its copy in the OCR text in reverse
/// order. Returns the rows that the check writes and how long it took. ~keep
fn time_reversed_page(rows: usize) -> (String, std::time::Duration) {
    let layer: Vec<String> = (0..rows)
        .map(|row| {
            (0..10)
                .map(|at| format!("w{}", row * 10 + at))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    let ocr: Vec<String> = layer.iter().rev().cloned().collect();
    let layer_rows: Vec<&str> = layer.iter().map(String::as_str).collect();
    let started = web_time::Instant::now();
    let kept = written(&layer_rows, &layer.join("\n"), &ocr.join("\n"), &[]);
    (kept, started.elapsed())
}

/// A page of `rows` equal rows of `words` words each, every row with its copy in the OCR text in
/// the same place. Returns the rows that the check writes and how long it took. ~keep
fn time_equal_page(rows: usize, words: usize) -> (String, std::time::Duration) {
    let row = (0..words).map(|at| format!("w{at}")).collect::<Vec<_>>().join(" ");
    let layer = vec![row; rows];
    let layer_rows: Vec<&str> = layer.iter().map(String::as_str).collect();
    let page = layer.join("\n");
    let started = web_time::Instant::now();
    let kept = written(&layer_rows, &page, &page, &[]);
    (kept, started.elapsed())
}

/// The check takes time in proportion to the page. A page four times as large takes about four times
/// as long; a check that compares each row with every OCR word takes sixteen times as long. Both
/// sizes run in one process, so the machine speed cancels. The bound is ten times, and each size
/// keeps its fastest of two runs, so one slow moment of a shared runner does not decide. ~keep
fn assert_time_grows_with_the_page(page: impl Fn(usize) -> (String, std::time::Duration)) {
    let (small_rows, large_rows) = (750, 3_000);
    let mut fastest = [std::time::Duration::MAX; 2];
    for _ in 0..2 {
        for (at, rows) in [small_rows, large_rows].into_iter().enumerate() {
            let (kept, took) = page(rows);
            assert_eq!(kept, "", "every row of {rows} has its copy");
            fastest[at] = fastest[at].min(took);
        }
    }
    let [small, large] = fastest;
    assert!(
        large < small.max(std::time::Duration::from_millis(5)) * 10,
        "{large_rows} rows took {large:?} and {small_rows} rows took {small:?}: more than ten times as long"
    );
}

#[test]
fn a_page_of_thousands_of_rows_is_checked_in_time_that_grows_with_the_page() {
    assert_time_grows_with_the_page(time_reversed_page);
}

#[test]
fn a_page_of_thousands_of_equal_rows_is_checked_in_time_that_grows_with_the_page() {
    assert_time_grows_with_the_page(|rows| time_equal_page(rows, 10));
}

#[test]
fn n1_a_foreign_word_on_the_first_line_of_a_line_split_keeps_the_leader_row() {
    for d in domains() {
        let ocr = format!("{} {}\n{}\n{}", d.left, d.foreign, d.right, d.other);
        check(&d, "N1", &[&d.leader_row()], None, &ocr, &[&d.leader_row()]);
    }
}

#[test]
fn n2_a_foreign_word_on_the_last_line_of_a_line_split_keeps_the_leader_row() {
    for d in domains() {
        let ocr = format!("{}\n{} {}\n{}", d.left, d.foreign, d.right, d.other);
        check(&d, "N2", &[&d.leader_row()], None, &ocr, &[&d.leader_row()]);
    }
}

#[test]
fn n3_a_leader_beside_a_glyph_never_takes_a_foreign_word() {
    for d in domains() {
        let glyph_row = format!("{} . × {}", d.left, d.right);
        let ocr = format!("{} {} {}\n{}", d.left, d.foreign, d.right, d.other);
        check(&d, "N3", &[&glyph_row], None, &ocr, &[&glyph_row]);
    }
}

#[test]
fn n4_a_run_in_another_case_split_by_a_line_is_no_misread_of_the_row() {
    for d in domains() {
        let ocr = format!("{}\n{}\n{}", d.left.to_uppercase(), d.caption, d.right.to_uppercase());
        let page = without_covered_words(&first(&[&d.row], &d.row), &ocr, &ahash::AHashSet::new());
        assert_eq!(page.lines, d.row, "domain {}", d.tag);
        assert!(
            page.misread_ocr_rows.is_empty(),
            "no OCR line is filled by a split run, domain {}",
            d.tag
        );
    }
}

/// Four words of the vocabulary that the rows of one contest share. ~keep
const SHARED: [[usize; 4]; 2] = [[0, 1, 2, 3], [4, 5, 6, 7]];

#[test]
fn n5_a_copy_that_leaves_fewer_other_words_in_its_lines_is_taken_first() {
    for [a, b, c, e] in SHARED {
        let w = WORDS;
        let (long, short) = (format!("{} {} {}", w[a], w[b], w[c]), format!("{} {}", w[e], w[a]));
        let ocr = format!("{} {long}\n{long}", w[e]);
        let source = format!("{long}\n{short}");
        assert_eq!(written(&[&long, &short], &source, &ocr, &[]), "", "{long}");
    }
}

#[test]
fn n6_an_ocr_word_that_one_row_has_used_is_not_used_again() {
    for [a, b, c, _] in SHARED {
        let w = WORDS;
        let (first_row, second) = (format!("{} {}", w[a], w[b]), format!("{} {}", w[b], w[c]));
        let ocr = format!("{} {} {}\n{}", w[a], w[b], w[c], w[b]);
        let source = format!("{first_row}\n{second}");
        assert_eq!(
            written(&[&first_row, &second], &source, &ocr, &[]),
            second,
            "{first_row}"
        );
    }
}

/// The word with its first letter in upper case. ~keep
fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

#[test]
fn n7_a_word_before_the_anchor_more_than_three_lines_away_is_no_copy() {
    for [a, b, c, e] in SHARED {
        let w = WORDS;
        let row = format!("{} {}", w[a], w[b]);
        let near = format!("{}\n{}\n{}\n{}\n{}", w[a], w[a], w[c], w[e], w[b]);
        assert_eq!(written(&[&row], &row, &near, &[]), "", "{row}: two lines between");
        let far = format!("{}\n{}\n{}\n{}\n{} {}\n{}", w[a], w[a], w[c], w[e], w[c], w[e], w[b]);
        assert_eq!(written(&[&row], &row, &far, &[]), row, "{row}: three lines between");
    }
}

#[test]
fn n8_a_word_that_an_earlier_row_has_used_never_anchors_a_later_row() {
    for [a, b, c, _] in SHARED {
        let w = WORDS;
        let (first_row, second) = (format!("{} {}", w[a], w[b]), format!("{} {}", w[a], w[c]));
        let ocr = format!("{}\n{}\n{}\n{}", w[a], w[b], w[c], capital(w[a]));
        let source = format!("{first_row}\n{second}");
        assert_eq!(
            written(&[&first_row, &second], &source, &ocr, &[]),
            second,
            "{first_row}"
        );
    }
}

#[test]
fn n9_a_copy_that_a_row_not_restored_holds_is_spent_by_the_first_row_that_takes_it() {
    for [a, b, c, e] in SHARED {
        let w = WORDS;
        let (first_row, second) = (format!("{} {}", w[a], w[b]), format!("{} {}", w[a], w[c]));
        let source = format!("{first_row}\n{second}\n{} {}", w[a], w[e]);
        let ocr = format!("{first_row}\n{second}");
        assert_eq!(
            written(&[&first_row, &second], &source, &ocr, &[]),
            second,
            "{first_row}: exact copy"
        );
        let misread = format!("{} {}\n{second}", capital(w[a]), w[b]);
        assert_eq!(
            written(&[&first_row, &second], &source, &misread, &[]),
            format!("{first_row}\n{second}"),
            "{first_row}: copy in another case"
        );
    }
}

#[test]
fn n10_a_row_with_no_word_is_written_and_takes_no_copy() {
    for [a, b, _, _] in SHARED {
        let w = WORDS;
        let row = format!("{} {}", w[a], w[b]);
        let ocr = format!("{row}\n• . . .");
        assert_eq!(
            written(&["• . . .", &row], &format!("• . . .\n{row}"), &ocr, &[]),
            "• . . ."
        );
    }
}

#[test]
fn n11_a_line_with_no_word_between_the_lines_of_a_case_only_copy_stays() {
    for [a, b, c, _] in SHARED {
        let w = WORDS;
        let row = format!("{} {} {}", w[a], w[b], w[c]);
        let ocr = format!(
            "{} {}\n•\n{}",
            w[a].to_uppercase(),
            w[b].to_uppercase(),
            w[c].to_uppercase()
        );
        let page = without_covered_words(&first(&[&row], &row), &ocr, &ahash::AHashSet::new());
        assert_eq!(page.lines, row, "the row is written, {row}");
        let filled: Vec<Option<usize>> = page.misread_ocr_rows.iter().map(|misread| misread.line).collect();
        assert_eq!(
            filled,
            [Some(0), Some(2)],
            "the bullet line is no word of the run, {row}"
        );
    }
}

#[test]
fn n12_a_gap_token_that_mixes_a_leader_character_and_a_sign_never_takes_a_foreign_word() {
    for d in domains() {
        let mixed_row = format!("{} .× {}", d.left, d.right);
        let ocr = format!("{} {} {}\n{}", d.left, d.foreign, d.right, d.other);
        check(&d, "N12", &[&mixed_row], None, &ocr, &[&mixed_row]);
    }
}

#[test]
fn n13_the_first_of_two_case_only_runs_is_spent_and_no_line_is_filled() {
    for [a, b, c, _] in SHARED {
        let w = WORDS;
        let row = format!("{} {}", w[a], w[b]);
        let run = format!("{} {}", capital(w[a]), capital(w[b]));
        let ocr = format!("{run} {}\n{run}", w[c]);
        let page = without_covered_words(&first(&[&row], &row), &ocr, &ahash::AHashSet::new());
        assert_eq!(page.lines, row, "the row is written, {row}");
        let filled: Vec<Option<usize>> = page.misread_ocr_rows.iter().map(|misread| misread.line).collect();
        assert!(
            filled.is_empty(),
            "the first run has another word in its line, so the later whole line is not filled, {row}: {filled:?}"
        );
    }
}

#[test]
fn n14_a_word_that_a_later_restored_row_holds_is_no_foreign_word_at_a_leader() {
    for d in domains() {
        let leader = d.leader_row();
        let ocr = format!("{} {} {}\n{}", d.left, d.foreign, d.right, d.other);
        let source = format!("{leader}\n{}", d.foreign);
        check(&d, "N14", &[&leader, d.foreign], Some(&source), &ocr, &[&leader]);
    }
}

/// The tokens that stand alone between two words of a row. One rule sign is no leader. ~keep
const LONE_RULE_SIGNS: [&str; 8] = ["-", "=", "*", "|", "~", "_", "—", "–"];

#[test]
fn n15_one_rule_sign_between_two_words_never_takes_a_foreign_word() {
    for d in domains() {
        for sign in LONE_RULE_SIGNS {
            let row = format!("{} {sign} {}", d.left, d.right);
            let ocr = format!("{} {} {}\n{}", d.left, d.foreign, d.right, d.other);
            check(&d, &format!("N15 {sign}"), &[&row], None, &ocr, &[&row]);
        }
    }
}

#[test]
fn n16_a_run_of_two_rule_signs_is_a_leader_that_takes_a_foreign_word() {
    for d in domains() {
        for run in ["--", "==", "__", "~~", "**", "||", "—-", "- -", "= ="] {
            let row = format!("{} {run} {}", d.left, d.right);
            let ocr = format!("{} {} {}\n{}", d.left, d.foreign, d.right, d.other);
            check(&d, &format!("N16 {run}"), &[&row], None, &ocr, &[]);
        }
    }
}

#[test]
fn n17_one_dot_or_bullet_between_two_words_is_a_leader_that_takes_a_foreign_word() {
    for d in domains() {
        for mark in [".", "·", "…", "•", "▪", "●", "■", "□", "◦", "○", "\u{f0a7}"] {
            let row = format!("{} {mark} {}", d.left, d.right);
            let ocr = format!("{} {} {}\n{}", d.left, d.foreign, d.right, d.other);
            check(&d, &format!("N17 {mark}"), &[&row], None, &ocr, &[]);
        }
    }
}
