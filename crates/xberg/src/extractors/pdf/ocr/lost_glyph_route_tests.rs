//! Which characters of a native page count as lost glyphs when the page is routed to OCR or kept.

use super::scoring::{NativeTextStats, evaluate_native_text_for_ocr, evaluate_per_page_ocr};
use crate::core::config::OcrQualityThresholds;
use crate::extractors::pdf::unmapped_glyphs::LOST_SYMBOL_GLYPH_MARKER;
use crate::types::PageBoundary;

/// A font the decoder cannot name a glyph of writes U+FFFF for that glyph (public docling.pdf
/// does for its ligatures). That is text the page keeps, not a lost-glyph marker: the garbage
/// count stays 0 and a readable page stays on the native route. ~keep
#[test]
fn should_keep_the_native_route_for_a_page_whose_decode_writes_u_ffff_for_an_unmapped_ligature() {
    let thresholds = OcrQualityThresholds::default();
    let sentence = "The committee reviewed the con\u{FFFF}gurations of the e\u{FFFF}ort and the \u{FFFF}nal \
                    \u{FFFF}ag that \u{FFFF}attens the work the sta\u{FFFF} introduced, which signi\u{FFFF}cantly \
                    changed the plan. ";
    let prose = "Each section of the report describes the measured values and the method in plain words. ";
    let text = format!("{sentence}{}", prose.repeat(120));
    assert!(
        text.chars().filter(|c| !c.is_whitespace()).count() > 8000,
        "a long readable page"
    );
    assert_eq!(text.matches('\u{FFFF}').count(), 7, "seven words hold the glyph");
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.garbage_char_count, 0, "U+FFFF is no lost-glyph marker");
    assert_eq!(
        NativeTextStats::compute(&text.replace('\u{FFFF}', "\u{FFFD}"), &thresholds).garbage_char_count,
        7,
        "control: the same page with lost-glyph markers counts them"
    );
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(
        !decision.fallback,
        "the page stays on the native route: failing pages {:?}, garbage {}",
        decision.failing_pages, decision.stats.garbage_char_count
    );
}

/// A long readable page with five unreadable characters keeps its own text. ~keep
#[test]
fn should_keep_a_long_readable_page_with_five_unreadable_characters() {
    let thresholds = OcrQualityThresholds::default();
    let prose = "The committee reviewed the measured values and the method in plain words. ";
    let text = format!(
        "{}{}{}",
        "Caption \u{FFFD} one. ",
        prose.repeat(120),
        "\u{FFFD}".repeat(4)
    );
    assert!(text.matches('\u{FFFD}').count() >= thresholds.min_garbage_chars);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(
        !decision.fallback,
        "five unreadable characters in readable text must not send the page to OCR"
    );
}

/// A long readable page whose losses are isolated single glyphs is still a broken layer, even though
/// the markers are a tiny share of the readable prose. ~keep
#[test]
fn should_send_a_page_to_ocr_when_its_lost_glyphs_are_isolated() {
    let thresholds = OcrQualityThresholds::default();
    let prose = "The committee reviewed the plan for the new library and the budget. ".repeat(80);
    let text = format!(
        "{prose}The comm\u{FFFD}ttee reviewed the pl\u{FFFD}n, the libr\u{FFFD}ry sch\u{FFFD}ule, the bud\u{FFFD}et and the c\u{FFFD}uncil"
    );
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.garbage_char_count, 6);
    assert_eq!(stats.isolated_garbage_char_count, 6);
    assert!(stats.garbage_run_count > 1);
    assert!(
        stats.garbage_char_count * 5 < stats.non_whitespace,
        "the markers are a small share"
    );
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(
        decision.fallback,
        "isolated lost glyphs show the layer lost letters even when most of the page is readable"
    );
}

/// Long runs of markers spread over an otherwise readable page stay native: they are the tiny
/// picture labels of a document, which OCR would lose rather than recover. ~keep
#[test]
fn should_keep_a_long_readable_page_whose_markers_form_long_runs() {
    let thresholds = OcrQualityThresholds::default();
    let prose = "The committee reviewed the plan for the new library and the budget. ".repeat(80);
    let runs = "\u{FFFD}".repeat(6);
    let text = format!("{prose}{runs} A {runs} B {runs} C {runs} D {runs} E {runs} F");
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.garbage_char_count, 36);
    assert_eq!(stats.isolated_garbage_char_count, 0);
    assert!(stats.garbage_run_count > 1);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(
        !decision.fallback,
        "markers in long runs over a small share of a readable page keep native text"
    );
}

/// One unreadable picture-label run in otherwise readable prose is not a broken text layer. ~keep
#[test]
fn should_keep_a_long_readable_page_with_one_unreadable_picture_label() {
    let thresholds = OcrQualityThresholds::default();
    let prose = "The committee reviewed the plan for the new library and the budget. ".repeat(80);
    let text = format!("{prose}{}", "\u{FFFD}".repeat(6));
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.garbage_run_count, 1);
    assert!(stats.garbage_char_count > thresholds.min_garbage_chars);
    assert!(
        stats.garbage_char_count * 100 < stats.non_whitespace,
        "the label is a tiny share of the page"
    );
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(!decision.fallback, "one unreadable picture label keeps native text");
}

/// One large marker run on a short page is still a broken layer. ~keep
#[test]
fn should_send_a_short_page_with_one_large_unreadable_run_to_ocr() {
    let thresholds = OcrQualityThresholds::default();
    let prose = "The committee reviewed the plan for the library. ".repeat(4);
    let text = format!("{prose}{}", "\u{FFFD}".repeat(6));
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.garbage_run_count, 1);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.fallback, "a large single marker run breaks the page");
}

/// A readable table page whose row lost every word still reaches OCR when the row is a small
/// share of the page. ~keep
#[test]
fn should_send_a_page_with_an_unreadable_table_row_to_ocr() {
    let thresholds = OcrQualityThresholds::default();
    let row = "Okafor Willow 8:07 15:11 22.1\n";
    let lost = "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD} \
               \u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD} \
               \u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD} \u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD} \
               \u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}";
    let text = format!("Name Post Start Finish Hours\n{}{lost}", row.repeat(15));
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.whole_word_garbage_char_count, 29);
    assert_eq!(stats.garbage_run_count, 5);
    assert!(
        stats.garbage_char_count.saturating_mul(5) < stats.non_whitespace,
        "the unreadable row is under a fifth of the page"
    );
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.fallback, "an unreadable table row must reach OCR");
}

/// Unreadable whole words spread over a long readable page stay native: they are picture labels,
/// not the body text of the page. ~keep
#[test]
fn should_keep_a_long_readable_page_with_unreadable_picture_words() {
    let thresholds = OcrQualityThresholds::default();
    let prose = "The committee reviewed the plan for the new library and the budget. ".repeat(80);
    let labels = format!("{}\n{}", "\u{FFFD}".repeat(6), "\u{FFFD}".repeat(6));
    let text = format!("{prose}\n{labels}");
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.whole_word_garbage_char_count, 12);
    assert!(stats.garbage_char_count * 5 < stats.non_whitespace);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(!decision.fallback, "picture labels over long prose keep native text");
}

/// Lost whole words inside prose route to OCR even when they are a small share of a long page. ~keep
#[test]
fn should_send_a_long_readable_page_with_lost_words_inside_prose_to_ocr() {
    let thresholds = OcrQualityThresholds::default();
    let prose = "The committee reviewed the plan for the new library and the budget. ".repeat(20);
    let mut text = String::new();
    for _ in 0..6 {
        text.push_str(&format!(
            "The {} team checks the valves near the gate before the meeting.\n",
            "\u{FFFD}".repeat(7)
        ));
    }
    text.push_str(&prose);
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.whole_word_garbage_char_count, 42);
    assert_eq!(stats.prose_whole_word_garbage_char_count, 42);
    assert!(
        stats.garbage_char_count * 100 < stats.non_whitespace * 5,
        "under five percent"
    );
    assert!(
        stats.garbage_char_count * 100 >= stats.non_whitespace,
        "at least one percent"
    );
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.fallback, "lost prose words must reach OCR");
}

/// A marker-only line that holds several lost words is a lost prose line, not a picture label. ~keep
#[test]
fn should_send_a_long_readable_page_with_a_lost_sentence_line_to_ocr() {
    let thresholds = OcrQualityThresholds::default();
    let prose = "The committee reviewed the plan for the new library and the budget. ".repeat(20);
    let lost = vec!["\u{FFFD}".repeat(5); 6].join(" ");
    let text = format!("{prose}\n{lost}");
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.prose_whole_word_garbage_char_count, 30);
    assert!(
        stats.garbage_char_count * 100 < stats.non_whitespace * 5,
        "under five percent"
    );
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.fallback, "a lost sentence line must reach OCR");
}

/// Standalone and line-edge picture labels in the one-to-five percent band stay native. ~keep
#[test]
fn should_keep_a_long_readable_page_with_picture_labels_native() {
    let thresholds = OcrQualityThresholds::default();
    let prose = "The committee reviewed the plan for the new library and the budget. ".repeat(20);
    let label = "\u{FFFD}".repeat(12);
    let edge = format!("The committee reviewed the plan for the new library and the budget. {label}");
    let text = format!("{prose}\n{label}\n{label}\n{edge}");
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.whole_word_garbage_char_count, 36);
    assert_eq!(stats.prose_whole_word_garbage_char_count, 0);
    assert!(
        stats.garbage_char_count * 100 < stats.non_whitespace * 5,
        "under five percent"
    );
    assert!(
        stats.garbage_char_count * 100 >= stats.non_whitespace,
        "at least one percent"
    );
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(!decision.fallback, "picture labels in the band keep native text");
}

/// Six standalone unreadable bullets on a readable page are markers, not a broken text layer. ~keep
#[test]
fn should_keep_a_readable_page_with_six_unreadable_bullets_native() {
    let thresholds = OcrQualityThresholds::default();
    let row = "Part Il00000O-0l valves B10O";
    let mut text = String::new();
    for index in 0..50 {
        if index < 6 && index % 2 == 0 {
            text.push_str("\u{FFFD} ");
        }
        text.push_str(row);
        if index < 6 && index % 2 == 1 {
            text.push_str(" \u{FFFD}");
        }
        text.push('\n');
    }
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.garbage_char_count, 6);
    assert_eq!(stats.garbage_run_count, 6);
    assert_eq!(stats.isolated_garbage_char_count, 0);
    assert_eq!(stats.whole_word_garbage_char_count, 0);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(
        !decision.fallback,
        "six unreadable bullets keep the readable native text"
    );
}

/// A punctuated token that lost all its letters and digits is still a lost whole word. ~keep
#[test]
fn should_count_punctuated_unreadable_cells_as_whole_word_losses() {
    let thresholds = OcrQualityThresholds::default();
    let row = "Okafor Willow 8:07 15:11 22.1\n";
    let lost = format!("({})", "\u{FFFD}".repeat(29));
    let text = format!(
        "Name Post Start Finish Hours\n{}Name Post Start Finish {lost}",
        row.repeat(15)
    );
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.whole_word_garbage_char_count, 29);
    assert_eq!(stats.isolated_garbage_char_count, 0);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.fallback, "a punctuated unreadable cell must reach OCR");
}

/// A row holding only lost glyphs has lost readable text, not a bullet. ~keep
#[test]
fn should_send_a_page_with_marker_only_rows_to_ocr() {
    let thresholds = OcrQualityThresholds::default();
    let row = "Okafor Willow 8:07 15:11 22.1\n";
    let text = format!("{}{}", row.repeat(15), "\u{FFFD} \u{FFFD}\n".repeat(3));
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.isolated_garbage_char_count, 6);
    assert_eq!(stats.whole_word_garbage_char_count, 0);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.fallback, "marker-only rows are unreadable text");
}

/// A punctuated single lost glyph is still a lost glyph, even at a line edge. ~keep
#[test]
fn should_count_punctuated_single_markers_as_isolated_losses() {
    let thresholds = OcrQualityThresholds::default();
    let row = "Okafor Willow 8:07 15:11 22.1\n";
    let text = format!("{}{}", "(\u{FFFD}) ".repeat(6), row.repeat(15));
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.isolated_garbage_char_count, 6);
    assert_eq!(stats.whole_word_garbage_char_count, 0);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.fallback, "punctuated single markers are lost text");
}

/// A table column of short unreadable names before counts is lost content, not a contents dot
/// leader. ~keep
#[test]
fn should_send_a_table_with_lost_name_cells_before_counts_to_ocr() {
    let thresholds = OcrQualityThresholds::default();
    let mut text = String::from("Item Shelf Team Count\n");
    for row in 0..24 {
        let name = "\u{FFFD}".repeat(6 + row % 2);
        text.push_str(&format!("valves B{} {name} {}\n", 10 + row, 10 + row));
    }
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.decorative_garbage_char_count, 0);
    assert!(stats.whole_word_garbage_char_count >= 6 * 24);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.fallback, "lost table names must reach OCR");
}

/// A lost single-digit count at the end of a table row is content when other rows carry values
/// in that column. ~keep
#[test]
fn should_send_a_table_with_lost_count_digits_to_ocr() {
    let thresholds = OcrQualityThresholds::default();
    for lost in [6usize, 24] {
        let mut text = String::from("Item Shelf Team Count\n");
        for row in 0..24 {
            let count = if row < lost {
                "\u{FFFD}".to_string()
            } else {
                (row + 1).to_string()
            };
            text.push_str(&format!("valves B{} Harbour {count}\n", 10 + row));
        }
        let stats = NativeTextStats::compute(&text, &thresholds);
        assert_eq!(stats.isolated_garbage_char_count, lost);
        let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
        assert!(decision.fallback, "lost count digits must reach OCR ({lost})");
    }
}

/// Edge markers on bullets are decoration even when clean rows carry text there, while a clean
/// numeric column at the same edge marks a lost table value. ~keep
#[test]
fn should_keep_leading_and_trailing_bullets_native() {
    let thresholds = OcrQualityThresholds::default();
    for leading in [true, false] {
        let mut text = String::from("Alpha beta gamma delta\n");
        for _ in 0..6 {
            if leading {
                text.push_str("\u{FFFD} Alpha beta gamma\n");
            } else {
                text.push_str("Alpha beta gamma \u{FFFD}\n");
            }
        }
        let stats = NativeTextStats::compute(&text, &thresholds);
        assert_eq!(stats.isolated_garbage_char_count, 0, "leading={leading}");
        assert_eq!(stats.whole_word_garbage_char_count, 0, "leading={leading}");
        let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
        assert!(!decision.fallback, "edge bullets stay native (leading={leading})");
    }
}

/// A lost count at the end of a row with a variable-length item name still matches the numeric
/// column of the clean rows. ~keep
#[test]
fn should_send_a_table_with_variable_width_rows_to_ocr() {
    let thresholds = OcrQualityThresholds::default();
    let mut text = String::from("Item Shelf Team Count\n");
    for row in 0..24 {
        let name = if row < 6 { "extra long item name" } else { "valves" };
        let count = if row < 6 {
            "\u{FFFD}".to_string()
        } else {
            (row + 1).to_string()
        };
        text.push_str(&format!("{name} B{} Harbour {count}\n", 10 + row));
    }
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.isolated_garbage_char_count, 6);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.fallback, "variable-width count rows must reach OCR");
}

/// A bullet or degree sign touching a word is a sign at the word edge, not a damaged word. ~keep
#[test]
fn should_keep_touching_signs_native() {
    let thresholds = OcrQualityThresholds::default();
    for count in [5usize, 6] {
        let mut bullet = String::new();
        let mut degree = String::new();
        for row in 0..45 {
            let row_text = format!("Part Il{:05}O-{}l valves B{}O", row * 7919 % 10007, row % 9, 10 + row);
            if row < count {
                bullet.push_str(&format!("\u{FFFD}{row_text}\n"));
                degree.push_str(&format!("{row_text} 10\u{FFFD}\n"));
            } else {
                bullet.push_str(&format!("{row_text}\n"));
                degree.push_str(&format!("{row_text} 10\n"));
            }
        }
        for (kind, text) in [("bullet", bullet), ("degree", degree)] {
            let stats = NativeTextStats::compute(&text, &thresholds);
            assert_eq!(stats.isolated_garbage_char_count, 0, "{kind} {count}");
            assert_eq!(stats.broken_word_count, 0, "{kind} {count}");
            let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
            assert!(!decision.fallback, "touching {kind} signs stay native for {count} rows");
        }
    }
}

/// A short page whose only losses are one whole-word run at the minimum count still reaches OCR. ~keep
#[test]
fn should_route_a_whole_lost_word_at_the_minimum_garbage_count_to_ocr() {
    let thresholds = OcrQualityThresholds::default();
    let text = format!(
        "The quarterly report summarises revenue, staffing and capital spending for the regional offices.\n{}",
        "\u{FFFD}".repeat(thresholds.min_garbage_chars)
    );
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.garbage_char_count, thresholds.min_garbage_chars);
    assert_eq!(stats.whole_word_garbage_char_count, thresholds.min_garbage_chars);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.fallback, "a lost word at the minimum count must reach OCR");
}

/// A missing first letter of a lowercase word is content, not a bullet touching the word. ~keep
#[test]
fn should_route_a_page_with_lost_letters_at_lowercase_word_edges() {
    let thresholds = OcrQualityThresholds::default();
    let text = "A \u{FFFD}uiet \u{FFFD}ueue of residents waited today\n".repeat(4);
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.isolated_garbage_char_count, 8);
    assert_eq!(stats.broken_word_count, 8);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.fallback, "lost letters at lowercase word edges must reach OCR");
}

/// A punctuated unreadable cell is a lost word, even when a number follows it at line end. ~keep
#[test]
fn should_send_a_page_with_a_punctuated_cell_before_a_number_to_ocr() {
    let thresholds = OcrQualityThresholds::default();
    let row = "Okafor Willow 8:07 15:11 22.1\n";
    let lost = format!("({})", "\u{FFFD}".repeat(12));
    let text = format!("Name Post Start Finish Hours\n{}Okafor {lost} 22\n", row.repeat(6));
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.decorative_garbage_char_count, 0);
    assert_eq!(stats.whole_word_garbage_char_count, 12);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.fallback, "a punctuated cell must reach OCR");
}

/// A table cell after which another field follows is no contents dot leader. ~keep
#[test]
fn should_send_a_table_with_an_unreadable_cell_before_a_unit_to_ocr() {
    let thresholds = OcrQualityThresholds::default();
    let text = format!(
        "Item Warehouse location Quantity Unit\n{}",
        "Widget \u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD} 10 units\n".repeat(6)
    );
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.decorative_garbage_char_count, 0);
    assert_eq!(stats.whole_word_garbage_char_count, 36);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.fallback, "a lost warehouse cell must reach OCR");
}

/// Decorative dot leaders do not count as undecodable characters on a leader-heavy contents page. ~keep
#[test]
fn should_keep_a_leader_heavy_contents_page_native() {
    let thresholds = OcrQualityThresholds::default();
    let mut text = String::new();
    for _ in 0..10 {
        text.push_str(&format!("entry {} 12\n", "\u{FFFD}".repeat(40)));
    }
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.decorative_garbage_char_count, 400);
    assert_eq!(stats.undecodable_ratio, 0.0);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(!decision.fallback, "a leader-heavy contents page stays native");
}

/// Dot leaders that lost their Unicode mapping are not missing words on a readable contents page. ~keep
#[test]
fn should_keep_a_contents_page_with_unreadable_dot_leaders_native() {
    let thresholds = OcrQualityThresholds::default();
    for dotted in [1usize, 3, 45] {
        let mut text = String::new();
        for row in 0..45 {
            let leader = if row < dotted {
                format!(" {} ", "\u{FFFD}".repeat(12))
            } else {
                String::from(" ")
            };
            text.push_str(&format!(
                "Part Il{:05}O-{}l valves B{}O{leader}{}\n",
                row * 7919 % 10007,
                row % 9,
                10 + row,
                10 + row
            ));
        }
        let stats = NativeTextStats::compute(&text, &thresholds);
        assert_eq!(stats.whole_word_garbage_char_count, 0);
        assert_eq!(stats.decorative_garbage_char_count, dotted * 12);
        assert_eq!(stats.isolated_garbage_char_count, 0);
        let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
        assert!(!decision.fallback, "unreadable dot leaders stay native ({dotted})");
    }
}

/// Losses inside several words route to OCR even when they are not isolated single glyphs. ~keep
#[test]
fn should_send_a_page_with_damaged_words_to_ocr() {
    let thresholds = OcrQualityThresholds::default();
    let prose = "The committee reviewed the plan for the new library and the budget. ".repeat(20);
    let damaged = prose.replacen("committee", "comm\u{FFFD}\u{FFFD}ttee", 3);
    let stats = NativeTextStats::compute(&damaged, &thresholds);
    assert_eq!(stats.broken_word_count, 3);
    assert_eq!(stats.isolated_garbage_char_count, 0);
    assert_eq!(stats.whole_word_garbage_char_count, 0);
    assert!(
        stats.garbage_char_count.saturating_mul(5) < stats.non_whitespace,
        "the losses are under a fifth of the page"
    );
    let decision = evaluate_native_text_for_ocr(&damaged, Some(1), &thresholds);
    assert!(decision.fallback, "words with unreadable letters must reach OCR");
}

/// A few damaged words in long prose stay native: the page's words are mostly intact. ~keep
#[test]
fn should_keep_a_long_readable_page_with_a_few_damaged_words() {
    let thresholds = OcrQualityThresholds::default();
    let prose = "The committee reviewed the plan for the new library and the budget. ".repeat(160);
    let damaged = format!("{prose}{}", "comm\u{FFFD}\u{FFFD}ttee ".repeat(7));
    let stats = NativeTextStats::compute(&damaged, &thresholds);
    assert_eq!(stats.broken_word_count, 7);
    assert_eq!(stats.isolated_garbage_char_count, 0);
    assert!(stats.garbage_char_count.saturating_mul(5) < stats.non_whitespace);
    let decision = evaluate_native_text_for_ocr(&damaged, Some(1), &thresholds);
    assert!(!decision.fallback, "a few damaged words in long prose stay native");
}

/// A gap marker must not switch a document with two slightly damaged pages to whole-document OCR. ~keep
#[test]
fn should_judge_damaged_pages_individually_when_a_gap_marker_exists() {
    let thresholds = OcrQualityThresholds::default();
    let prose = "The committee reviewed the plan for the new library and the budget. ".repeat(16);
    let page = prose.replacen("committee", "comm\u{FFFD}\u{FFFD}ttee", 2);
    let gap = LOST_SYMBOL_GLYPH_MARKER.to_string();
    let text = format!("{page}{gap}{page}");
    let boundaries = vec![
        PageBoundary {
            page_number: 1,
            byte_start: 0,
            byte_end: page.len(),
        },
        PageBoundary {
            page_number: 2,
            byte_start: page.len() + gap.len(),
            byte_end: text.len(),
        },
    ];
    let decision = evaluate_per_page_ocr(&text, Some(&boundaries), Some(2), &thresholds);
    assert!(!decision.fallback);
    assert!(decision.failing_pages.is_empty());
}

/// Lost symbol glyphs outside every page do not replace readable pages whose own text
/// is clean and long enough to weigh the markers against it. ~keep
#[test]
fn should_keep_the_native_text_for_lost_symbol_glyphs_outside_the_page_boundaries() {
    let thresholds = OcrQualityThresholds::default();
    let first_page = "This first page contains reliable searchable measurements and explanatory text.";
    let marker = LOST_SYMBOL_GLYPH_MARKER.to_string();
    let second_page = "This second page also contains reliable searchable measurements and explanatory text.";
    let gaps = [
        marker.repeat(thresholds.min_garbage_chars),
        format!(
            "{}{} {}",
            marker.repeat(thresholds.min_garbage_chars),
            marker,
            marker.repeat(thresholds.min_garbage_chars)
        ),
    ];
    for garbage in gaps {
        let text = format!("{first_page}{garbage}{second_page}");
        let boundaries = vec![
            PageBoundary {
                page_number: 1,
                byte_start: 0,
                byte_end: first_page.len(),
            },
            PageBoundary {
                page_number: 2,
                byte_start: first_page.len() + garbage.len(),
                byte_end: text.len(),
            },
        ];

        let decision = evaluate_per_page_ocr(&text, Some(&boundaries), Some(2), &thresholds);

        assert!(!decision.fallback, "{garbage:?}");
        assert!(!decision.whole_doc_failure, "{garbage:?}");
        assert!(decision.failing_pages.is_empty(), "{garbage:?}");
    }
}

/// A lost trailing digit of an amount in a table column routes to OCR whatever the column title is
/// called and whether it is capitalized: the header makes the rows a table, so the marker after the
/// decimal digits is content, not a degree sign. ~keep
#[test]
fn should_route_lost_amount_tail_digits_under_any_header() {
    let thresholds = OcrQualityThresholds::default();
    for title in ["Amount", "amount", "Pieces", "Stock", "Rating", "Anzahl"] {
        let mut text = format!("Item Shelf Team {title}\n");
        for row in 0..24 {
            text.push_str(&format!("valves B{} Harbour 30.7\u{FFFD}\n", 10 + row));
        }
        let stats = NativeTextStats::compute(&text, &thresholds);
        assert_eq!(stats.isolated_garbage_char_count, 24, "{title}");
        assert!(stats.broken_word_count >= 2, "{title}");
        let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
        assert!(decision.fallback, "lost amount tail digits must reach OCR ({title})");
    }
}

/// A column of single lost digits routes to OCR under a lowercase or non-English header too, since
/// a table header row identifies the column without matching a list of English words. ~keep
#[test]
fn should_route_lost_single_digit_column_under_any_header() {
    let thresholds = OcrQualityThresholds::default();
    for title in ["Count", "count", "Pieces", "Stock", "Rating", "Anzahl"] {
        let mut text = format!("Item Shelf Team {title}\n");
        for row in 0..24 {
            text.push_str(&format!("valves B{} Harbour \u{FFFD}\n", 10 + row));
        }
        let stats = NativeTextStats::compute(&text, &thresholds);
        assert_eq!(stats.isolated_garbage_char_count, 24, "{title}");
        assert_eq!(stats.whole_word_garbage_char_count, 0, "{title}");
        let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
        assert!(decision.fallback, "lost single digit column must reach OCR ({title})");
    }
}
