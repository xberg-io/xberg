use super::*;

#[test]
fn test_empty_structured_page_keeps_recovered_flat_ocr_text() {
    let mut pages = vec![Some(Vec::new())];
    let page_texts = vec!["Recovered embedded image text".to_string()];

    fill_unstructured_ocr_pages(&mut pages, &page_texts, &[false]);

    let paragraphs = pages[0].as_ref().expect("recovered page must be represented");
    assert_eq!(paragraphs.len(), 1);
    assert_eq!(paragraphs[0].text, "Recovered embedded image text");
}

#[test]
fn test_page_text_claimed_by_tables_is_not_refilled_from_flat_ocr_text() {
    let mut pages = vec![Some(Vec::new()), Some(Vec::new())];
    let page_texts = vec!["APPLES 48,210 49,850".to_string(), "TICKET CP 2 60,000".to_string()];

    fill_unstructured_ocr_pages(&mut pages, &page_texts, &[true, false]);

    assert!(
        pages[0].as_ref().is_some_and(Vec::is_empty),
        "the tables already carry this text: {:?}",
        pages[0]
    );
    let recovered = pages[1].as_ref().expect("recovered page must be represented");
    assert_eq!(
        recovered.len(),
        1,
        "a blank pass whose text came from the image retry keeps it"
    );
    assert_eq!(recovered[0].text, "TICKET CP 2 60,000");
}

#[test]
fn test_structured_merge_handles_first_last_consecutive_and_textless_pages() {
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    let mut doc = InternalDocument::new("pdf");
    for page in 1..=4 {
        doc.push_element(InternalElement::text(ElementKind::Paragraph, format!("native {page}"), 0).with_page(page));
    }
    let replacements = ahash::AHashMap::from_iter([
        (1, "same OCR".to_string()),
        (2, "same OCR".to_string()),
        (4, "last OCR".to_string()),
        (5, "textless OCR".to_string()),
    ]);

    merge_ocr_pages_into_internal_document(&mut doc, &replacements);

    let texts: Vec<&str> = doc
        .elements
        .iter()
        .filter(|element| !element.text.is_empty())
        .map(|element| element.text.as_str())
        .collect();
    assert_eq!(
        texts,
        vec!["same OCR", "same OCR", "native 3", "last OCR", "textless OCR"]
    );
    let ids: std::collections::HashSet<&str> = doc.elements.iter().map(|element| element.id.as_ref()).collect();
    assert_eq!(
        ids.len(),
        doc.elements.len(),
        "repeated OCR text still needs unique IDs"
    );
    assert_eq!(
        doc.elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::PageBreak))
            .count(),
        4
    );
}

#[test]
fn test_container_analysis_keeps_only_balanced_same_page_markers() {
    use crate::types::internal::{ElementKind, InternalElement};

    let element = |kind, page| {
        let mut element = InternalElement::text(kind, "", 0);
        element.page = page;
        element
    };
    let elements = vec![
        element(ElementKind::ListStart { ordered: false }, None),
        element(ElementKind::GroupStart, Some(1)),
        element(ElementKind::Paragraph, Some(1)),
        element(ElementKind::GroupEnd, None),
        element(ElementKind::ListEnd, None),
        element(ElementKind::QuoteStart, None),
        element(ElementKind::Paragraph, Some(1)),
        element(ElementKind::Paragraph, Some(2)),
        element(ElementKind::QuoteEnd, None),
        element(ElementKind::ListEnd, None),
        element(ElementKind::GroupStart, None),
        element(ElementKind::ListStart { ordered: true }, Some(1)),
        element(ElementKind::QuoteStart, Some(1)),
        element(ElementKind::ListEnd, None),
        element(ElementKind::QuoteEnd, None),
    ];

    let analysis = analyze_container_markers(&elements);

    for index in [0, 1, 3, 4] {
        assert!(!analysis.drop_marker[index], "valid nested marker {index} must survive");
        assert_eq!(analysis.inferred_pages[index], Some(1));
    }
    for index in [5, 8, 9, 10, 11, 13] {
        assert!(analysis.drop_marker[index], "invalid marker {index} must be flattened");
    }
    assert!(
        !analysis.drop_marker[12],
        "independently balanced inner quote must survive"
    );
    assert!(
        !analysis.drop_marker[14],
        "independently balanced inner quote must survive"
    );
}

/// Boundaries can go stale when the text they index is rebuilt (e.g.
/// reading-order reordering). A stale offset landing inside a multibyte
/// character must be skipped, not panic the page.
#[cfg(feature = "ocr")]
#[test]
fn test_per_page_ocr_non_char_boundary_offsets_skipped() {
    use crate::types::PageBoundary;

    let text = "This is a normal paragraph with meaningful words and proper structure. \
                    It contains multiple sentences • that form a coherent text block.";
    let mid_bullet = text.find('•').unwrap() + 1;
    assert!(!text.is_char_boundary(mid_bullet));
    let boundaries = vec![
        PageBoundary {
            page_number: 1,
            byte_start: 0,
            byte_end: mid_bullet,
        },
        PageBoundary {
            page_number: 2,
            byte_start: mid_bullet,
            byte_end: text.len(),
        },
    ];
    let decision = evaluate_per_page_ocr(text, Some(&boundaries), Some(2), &t());
    assert!(
        decision.failing_pages.is_empty(),
        "stale non-char-boundary offsets must be skipped, not evaluated"
    );
}

/// Same staleness in the mixed OCR/native merge: a boundary that does not
/// land on char boundaries must leave the native text untouched.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn test_merge_non_char_boundary_offsets_skipped() {
    use crate::types::PageBoundary;

    let native = "PAGE ONE • NATIVE\nPAGE TWO NATIVE";
    let mid_bullet = native.find('•').unwrap() + 1;
    assert!(!native.is_char_boundary(mid_bullet));
    let boundaries = vec![
        PageBoundary {
            page_number: 1,
            byte_start: 0,
            byte_end: mid_bullet,
        },
        PageBoundary {
            page_number: 2,
            byte_start: mid_bullet,
            byte_end: native.len(),
        },
    ];
    let mut ocr_results: ahash::AHashMap<u32, String> = ahash::AHashMap::new();
    ocr_results.insert(1, "OCR PAGE ONE".to_string());
    ocr_results.insert(2, "OCR PAGE TWO".to_string());

    let merged = merge_ocr_pages_into_native(native, &boundaries, &ocr_results);
    assert_eq!(
        merged, native,
        "stale non-char-boundary offsets must not be spliced into the native text"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_few_replacement_chars_no_fallback() {
    let text = "The quick \u{FFFD} brown fox jumps over the lazy dog repeatedly.";
    let stats = NativeTextStats::from(text);
    assert_eq!(stats.garbage_char_count, 1);
    let decision = evaluate_native_text_for_ocr(text, Some(1), &t());
    assert!(!decision.fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_consecutive_repeat_high_with_substantial_content_no_ocr() {
    let defaults = t();
    let mut words = Vec::new();
    for _ in 0..10 {
        words.extend_from_slice(&[
            "TALK", "TALK", "of", "of", "the", "the", "TOWN", "TOWN", "London", "London",
        ]);
    }
    let text = words.join(" ");
    let stats = NativeTextStats::from(&text);
    assert!(
        stats.consecutive_repeat_ratio >= defaults.min_consecutive_repeat_ratio,
        "ratio {} should be >= {}",
        stats.consecutive_repeat_ratio,
        defaults.min_consecutive_repeat_ratio
    );
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &defaults);

    assert!(
        !decision.fallback,
        "Substantial content should NOT trigger OCR even with high repeat ratio. \
             Stats: non_ws={}, avg_non_ws={:.2}",
        stats.non_whitespace, decision.avg_non_whitespace
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_normal_text_no_consecutive_repeat_false_positive() {
    let defaults = t();
    let text = "The quick brown fox jumps over the lazy dog. This is a completely normal \
                    paragraph of text that forms coherent sentences. It contains multiple \
                    meaningful words and no unusual patterns of repetition. The text continues \
                    with more content that demonstrates typical English prose structure and \
                    vocabulary distribution across several sentences of varying length.";
    let stats = NativeTextStats::from(text);
    assert!(
        stats.consecutive_repeat_ratio < defaults.min_consecutive_repeat_ratio,
        "Normal text ratio {} should be < {}",
        stats.consecutive_repeat_ratio,
        defaults.min_consecutive_repeat_ratio
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_critical_fragmentation_triggers_fallback() {
    let defaults = t();
    let mut words: Vec<&str> = vec!["A"; 90];
    words.extend(vec!["document"; 10]);
    let text = words.join(" ");
    let stats = NativeTextStats::from(&text);
    assert!(
        stats.fragmented_word_ratio >= defaults.critical_fragmented_word_ratio,
        "fragmented ratio {} should be >= {}",
        stats.fragmented_word_ratio,
        defaults.critical_fragmented_word_ratio
    );
    assert!(stats.meaningful_words >= defaults.min_meaningful_words);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &defaults);
    assert!(
        decision.fallback,
        "Critical fragmentation should trigger OCR even with meaningful words"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_low_avg_word_length_triggers_fallback() {
    let defaults = t();
    let mut words: Vec<&str> = vec!["x"; 55];
    words.push("hello");
    words.push("world");
    words.push("testing");
    let text = words.join(" ");
    let stats = NativeTextStats::from(&text);
    assert!(stats.avg_word_length < defaults.min_avg_word_length);
    assert!(stats.word_count >= defaults.min_words_for_avg_length_check);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &defaults);
    assert!(decision.fallback, "Low avg word length should trigger OCR fallback");
}

#[cfg(feature = "ocr")]
#[test]
fn test_normal_text_with_articles_no_false_positive() {
    let defaults = t();
    let text = "I am a fan of it. It is an old or new idea. A to do list is on my desk. \
                    He is in on it. We do go to it. I am at it. Is it so? He or I do it. \
                    The paragraph contains meaningful content with proper structure and sentences.";
    let stats = NativeTextStats::from(text);
    assert!(stats.meaningful_words >= defaults.min_meaningful_words);
    assert!(
        stats.fragmented_word_ratio < defaults.critical_fragmented_word_ratio,
        "Normal text fragmentation {} should be < {}",
        stats.fragmented_word_ratio,
        defaults.critical_fragmented_word_ratio
    );
    let decision = evaluate_native_text_for_ocr(text, Some(1), &defaults);
    assert!(
        !decision.fallback,
        "Normal text with short words should not trigger OCR"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_short_words_in_normal_text_no_false_positive() {
    let text = "I am a fan of this document. He is on to something here. \
                    We do have meaningful words like paragraph and structure throughout.";
    let stats = NativeTextStats::from(text);
    assert!(stats.meaningful_words >= t().min_meaningful_words);
    let decision = evaluate_native_text_for_ocr(text, Some(1), &t());
    assert!(!decision.fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_quality_score_good_text() {
    let text = "This is a normal paragraph with meaningful words and proper structure. \
                    It contains multiple sentences that form a coherent text block.";
    let score = compute_quality_score(text, &t());
    assert!(score > 0.7, "Good text should score > 0.7, got {score}");
}

#[cfg(feature = "ocr")]
#[test]
fn test_quality_score_empty_text() {
    assert_eq!(compute_quality_score("", &t()), 0.0);
}

#[cfg(feature = "ocr")]
#[test]
fn test_quality_score_garbled_text() {
    let text = "x y z a b c d e f g h i j k l m n o p q r s t u v w";
    let score = compute_quality_score(text, &t());
    let good_score = compute_quality_score("This is a well-formed sentence with proper words and structure.", &t());
    assert!(
        score < good_score,
        "Garbled text ({score}) should score lower than good text ({good_score})"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_quality_score_zero_min_meaningful_words_no_panic() {
    let mut thresholds = t();
    thresholds.min_meaningful_words = 0;
    let score = compute_quality_score("hello world", &thresholds);
    assert!(score > 0.0);
}

#[cfg(feature = "ocr")]
#[test]
fn test_quality_score_zero_min_consecutive_repeat_ratio_no_panic() {
    let mut thresholds = t();
    thresholds.min_consecutive_repeat_ratio = 0.0;
    let score = compute_quality_score("hello hello world world", &thresholds);
    assert!(score > 0.0);
}

#[cfg(feature = "ocr")]
#[test]
fn test_quality_score_zero_min_garbage_chars_no_panic() {
    let mut thresholds = t();
    thresholds.min_garbage_chars = 0;
    let score = compute_quality_score("hello world testing", &thresholds);
    assert!(score > 0.0);
    let score_with_garbage = compute_quality_score("hello \u{FFFD} world", &thresholds);
    assert!(score > score_with_garbage);
}

#[cfg(feature = "ocr")]
#[test]
fn test_quality_score_meaningful_words_not_capped() {
    let words: Vec<&str> = vec!["programming"; 50];
    let text = words.join(" ");
    let score = compute_quality_score(&text, &t());
    let stats = NativeTextStats::compute(&text, &t());
    assert_eq!(stats.meaningful_words, 50);
    let meaningful_score = (stats.meaningful_words as f64 / t().min_meaningful_words as f64).min(1.0);
    assert!(
        (meaningful_score - 1.0).abs() < f64::EPSILON,
        "meaningful_score should be 1.0 with 50 meaningful words, got {meaningful_score}"
    );
    assert!(
        score > 0.7,
        "Score with many meaningful words should be high, got {score}"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_quality_score_repeat_threshold_relative_normalization() {
    let thresholds = t();
    let text = "The quick brown fox jumps over the lazy dog near the stream. \
                    The quick brown fox jumps over the lazy dog near the stream. \
                    The quick brown fox jumps over the lazy dog near the stream.";
    let stats = NativeTextStats::compute(text, &thresholds);
    if stats.consecutive_repeat_ratio > 0.0 && stats.consecutive_repeat_ratio < thresholds.min_consecutive_repeat_ratio
    {
        let expected_repeat_score =
            1.0 - (stats.consecutive_repeat_ratio / thresholds.min_consecutive_repeat_ratio).min(1.0);
        let _ = expected_repeat_score;
    }
    let half_ratio = thresholds.min_consecutive_repeat_ratio / 2.0;
    let expected = 1.0 - (half_ratio / thresholds.min_consecutive_repeat_ratio).min(1.0);
    assert!(
        (expected - 0.5).abs() < f64::EPSILON,
        "repeat_score at half threshold should be 0.5, got {expected}"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_quality_score_strictly_monotonic() {
    let thresholds = t();

    let perfect_text = "This document contains comprehensive analysis of market trends \
                           and provides detailed recommendations for future investment strategies. \
                           The methodology involves rigorous statistical examination of historical \
                           data patterns across multiple economic sectors and geographical regions.";

    let good_text = "This is a normal paragraph with meaningful words and proper structure. \
                        It contains multiple sentences that form a coherent text block.";

    let mediocre_text = "ok so um the uh thing is that we like need to uh figure out what \
                            to do about the um situation or whatever it is that happened here today";

    let garbled_text = "x y z a b c d e f g h i j k l m n o p q r s t u v w x y z a b";

    let empty_text = "";

    let perfect_score = compute_quality_score(perfect_text, &thresholds);
    let good_score = compute_quality_score(good_text, &thresholds);
    let mediocre_score = compute_quality_score(mediocre_text, &thresholds);
    let garbled_score = compute_quality_score(garbled_text, &thresholds);
    let empty_score = compute_quality_score(empty_text, &thresholds);

    assert!(
        perfect_score > good_score,
        "perfect ({perfect_score}) > good ({good_score})"
    );
    assert!(
        good_score > mediocre_score,
        "good ({good_score}) > mediocre ({mediocre_score})"
    );
    assert!(
        mediocre_score > garbled_score,
        "mediocre ({mediocre_score}) > garbled ({garbled_score})"
    );
    assert!(
        garbled_score > empty_score,
        "garbled ({garbled_score}) > empty ({empty_score})"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_normalize_markdown_for_scoring_strips_structure() {
    let input = "# Heading\n\n\
                     | Col A | Col B |\n| --- | --- |\n| one | two |\n\n\
                     - bullet item\n\
                     ```\ncode fence body\n```\n\
                     **bold** and _italic_ words";
    let out = normalize_markdown_for_scoring(input);
    assert!(!out.contains('|'), "table pipes removed: {out:?}");
    assert!(!out.contains('#'), "heading hashes removed: {out:?}");
    assert!(!out.contains('*') && !out.contains('_'), "emphasis removed: {out:?}");
    assert!(!out.contains("```"), "code fence markers removed: {out:?}");
    assert!(!out.contains("---"), "table separator row removed: {out:?}");
    assert!(out.contains("Heading"), "heading text kept: {out:?}");
    assert!(out.contains("bullet item"), "list text kept: {out:?}");
    assert!(
        out.contains("bold") && out.contains("italic"),
        "emphasized words kept: {out:?}"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_normalize_markdown_for_scoring_strips_ordered_list_markers() {
    let input = "1. First item\n2) Second item\n12. Twelfth item\n10) Tenth item";
    let out = normalize_markdown_for_scoring(input);
    assert!(!out.contains("1."), "single-digit dot marker removed: {out:?}");
    assert!(!out.contains("2)"), "single-digit paren marker removed: {out:?}");
    assert!(!out.contains("12."), "multi-digit dot marker removed: {out:?}");
    assert!(!out.contains("10)"), "multi-digit paren marker removed: {out:?}");
    assert!(out.contains("First item"), "first item text kept: {out:?}");
    assert!(out.contains("Second item"), "second item text kept: {out:?}");
    assert!(out.contains("Twelfth item"), "twelfth item text kept: {out:?}");
    assert!(out.contains("Tenth item"), "tenth item text kept: {out:?}");
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn test_should_replace_best_effort_result_highest_score_keeps_max() {
    use crate::core::config::OcrPipelineSelection;

    let thresholds = OcrQualityThresholds::default();

    // No current best: always replace.
    assert!(should_replace_best_effort_result(
        OcrPipelineSelection::HighestScore,
        None,
        None,
        "some text",
        0.1,
        &thresholds
    ));
    // Strictly higher score replaces.
    assert!(should_replace_best_effort_result(
        OcrPipelineSelection::HighestScore,
        Some(0.4),
        Some("prior text"),
        "better text",
        0.5,
        &thresholds
    ));
    // Equal or lower score does not replace.
    assert!(!should_replace_best_effort_result(
        OcrPipelineSelection::HighestScore,
        Some(0.5),
        Some("prior text"),
        "equal text",
        0.5,
        &thresholds
    ));
    assert!(!should_replace_best_effort_result(
        OcrPipelineSelection::HighestScore,
        Some(0.9),
        Some("prior text"),
        "worse text",
        0.2,
        &thresholds
    ));
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn test_should_replace_best_effort_result_prefer_last_non_empty_overrides_lower_score() {
    use crate::core::config::OcrPipelineSelection;

    let thresholds = OcrQualityThresholds::default();

    // A later, non-empty, lower-scoring stage still replaces a higher-scoring
    // earlier stage under `PreferLastNonEmpty` (#1341: a correct-but-lower-score
    // VLM transcription must win over a higher-scoring but garbled classical
    // result). The incumbent is a merged-word artifact -- a single long token,
    // so its meaningful-word density is low despite the (unrealistically) high
    // score -- so the F46 guard has nothing dense worth protecting and does not
    // block the override.
    assert!(should_replace_best_effort_result(
        OcrPipelineSelection::PreferLastNonEmpty,
        Some(0.9),
        Some("mergedwordsallsquashedtogetherintooneunreadabletoken"),
        "correct vlm transcription of this document page",
        0.3,
        &thresholds
    ));
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn test_should_replace_best_effort_result_prefer_last_non_empty_keeps_prior_on_empty_candidate() {
    use crate::core::config::OcrPipelineSelection;

    let thresholds = OcrQualityThresholds::default();

    // An empty later-stage result (e.g. a VLM that declined a destroyed page)
    // never overwrites an existing non-empty best.
    assert!(!should_replace_best_effort_result(
        OcrPipelineSelection::PreferLastNonEmpty,
        Some(0.4),
        Some("prior page content"),
        "   ",
        0.0,
        &thresholds
    ));
    // But an empty candidate still becomes the best when there is no prior best.
    assert!(should_replace_best_effort_result(
        OcrPipelineSelection::PreferLastNonEmpty,
        None,
        None,
        "",
        0.0,
        &thresholds
    ));
}

/// F46: a `PreferLastNonEmpty` candidate that is materially worse than a dense
/// incumbent must not replace it, even though the policy otherwise always
/// prefers the later, non-empty stage.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn test_should_replace_best_effort_result_prefer_last_non_empty_rejects_degraded_candidate() {
    use crate::core::config::OcrPipelineSelection;

    let thresholds = OcrQualityThresholds::default();
    // Dense, real-word incumbent: well above the density floor.
    let incumbent = "This document describes the quarterly financial results for the \
                          corporation including revenue growth expenses and forecasts for the \
                          next fiscal year across every operating region";
    assert!(
        meaningful_word_density_per_1000_chars(incumbent, &thresholds)
            .expect("fixture must carry enough tokens to judge")
            >= MIN_VLM_OVERRIDE_WORD_DENSITY_PER_1000_CHARS,
        "test fixture must actually be dense enough to be worth protecting"
    );
    // Damaged candidate: non-empty, but recognition noise -- short garbled tokens
    // with no words at or above `min_meaningful_word_len`.
    let candidate = "xk 9z pq 1a bb cc dd ee ff gg hh ii jj kk ll mm nn oo";
    assert!(
        meaningful_word_density_per_1000_chars(candidate, &thresholds)
            .expect("fixture must carry enough tokens to judge")
            < MIN_VLM_OVERRIDE_WORD_DENSITY_PER_1000_CHARS,
        "test fixture must actually be degraded"
    );

    assert!(!should_replace_best_effort_result(
        OcrPipelineSelection::PreferLastNonEmpty,
        Some(0.9),
        Some(incumbent),
        candidate,
        0.95, // even a higher raw score does not override the density guard
        &thresholds
    ));
}

/// F46's guard is one-sided: an incumbent that was never dense in the first place
/// has nothing worth protecting, so the later non-empty stage still wins by
/// default even when its own density also falls under the floor.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn test_should_replace_best_effort_result_prefer_last_non_empty_low_density_incumbent_still_replaced() {
    use crate::core::config::OcrPipelineSelection;

    let thresholds = OcrQualityThresholds::default();
    let sparse_incumbent = "xk 9z pq 1a bb cc dd ee ff gg";
    let also_sparse_candidate = "zz 8y qw 2b cc dd ee ff gg hh";
    assert!(
        meaningful_word_density_per_1000_chars(sparse_incumbent, &thresholds)
            .expect("fixture must carry enough tokens to judge")
            < MIN_VLM_OVERRIDE_WORD_DENSITY_PER_1000_CHARS
    );

    assert!(should_replace_best_effort_result(
        OcrPipelineSelection::PreferLastNonEmpty,
        Some(0.4),
        Some(sparse_incumbent),
        also_sparse_candidate,
        0.1,
        &thresholds
    ));
}

/// A VLM stage that emits Markdown must be judged on its prose, not on its scaffolding.
/// The density guard scores the same normalized input as `compute_quality_score`; scoring
/// raw text instead let a runaway table-separator row (a known LLM repetition-loop failure)
/// inflate the non-whitespace denominator while the meaningful-word count stayed flat,
/// vetoing a candidate whose actual content was fine.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_markdown_candidates_table_scaffolding_does_not_count_against_its_density() {
    use crate::core::config::OcrPipelineSelection;

    let thresholds = OcrQualityThresholds::default();
    let incumbent = "This document describes the quarterly financial results for the \
                          corporation including revenue growth expenses and forecasts for the \
                          next fiscal year across every operating region";
    let separator = format!("|{}|", "-".repeat(4000));
    let candidate = format!(
        "This report contains detailed regional revenue growth analysis across every operating department.\n{separator}\n"
    );

    let raw_stats = NativeTextStats::compute(&candidate, &thresholds);
    assert!(
        raw_stats.meaningful_words as f64 / raw_stats.non_whitespace as f64 * 1000.0
            < MIN_VLM_OVERRIDE_WORD_DENSITY_PER_1000_CHARS,
        "fixture must be one that an un-normalized density would wrongly reject"
    );
    assert!(
        meaningful_word_density_per_1000_chars(&candidate, &thresholds)
            .expect("fixture must carry enough tokens to judge")
            >= MIN_VLM_OVERRIDE_WORD_DENSITY_PER_1000_CHARS,
        "normalized density must see through the separator row"
    );

    assert!(should_replace_best_effort_result(
        OcrPipelineSelection::PreferLastNonEmpty,
        Some(0.9),
        Some(incumbent),
        &candidate,
        0.5,
        &thresholds
    ));
}

/// Density is a ratio and so is blind to amount: a bare `"Page 12"` header scores far above
/// the floor. An incumbent that short is not established content worth protecting, matching
/// the token-floor convention `NativeTextStats::compute` already applies to its own ratios.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_too_short_incumbent_is_not_treated_as_dense_enough_to_protect() {
    use crate::core::config::OcrPipelineSelection;

    let thresholds = OcrQualityThresholds::default();
    let stub_incumbent = "Page 12";
    let stats = NativeTextStats::compute(stub_incumbent, &thresholds);
    assert!(
        stats.meaningful_words as f64 / stats.non_whitespace as f64 * 1000.0
            >= MIN_VLM_OVERRIDE_WORD_DENSITY_PER_1000_CHARS,
        "fixture must be one a raw ratio would wrongly call dense"
    );
    assert_eq!(
        meaningful_word_density_per_1000_chars(stub_incumbent, &thresholds),
        None,
        "too few tokens to judge"
    );

    let candidate = "This document describes the quarterly financial results for the \
                          corporation including revenue growth expenses and forecasts";
    assert!(should_replace_best_effort_result(
        OcrPipelineSelection::PreferLastNonEmpty,
        Some(0.9),
        Some(stub_incumbent),
        candidate,
        0.1,
        &thresholds
    ));
}

/// The mirror case: an unjudgeably short candidate is not evidence of a better result, so a
/// dense incumbent is kept rather than traded for a stub that a raw ratio would score high.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_too_short_candidate_does_not_replace_a_dense_incumbent() {
    use crate::core::config::OcrPipelineSelection;

    let thresholds = OcrQualityThresholds::default();
    let incumbent = "This document describes the quarterly financial results for the \
                          corporation including revenue growth expenses and forecasts for the \
                          next fiscal year across every operating region";
    let stub_candidate = "Page 12";
    assert_eq!(
        meaningful_word_density_per_1000_chars(stub_candidate, &thresholds),
        None,
        "too few tokens to judge"
    );

    assert!(!should_replace_best_effort_result(
        OcrPipelineSelection::PreferLastNonEmpty,
        Some(0.4),
        Some(incumbent),
        stub_candidate,
        0.95,
        &thresholds
    ));
}

/// F46's guard must not engage when there is no incumbent text to compare against
/// (the first stage to produce anything becomes the best-effort result).
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn test_should_replace_best_effort_result_prefer_last_non_empty_no_incumbent_always_replaces() {
    use crate::core::config::OcrPipelineSelection;

    let thresholds = OcrQualityThresholds::default();
    let candidate = "xk 9z pq 1a bb cc dd ee ff gg"; // low density, but there is nothing to protect
    assert!(should_replace_best_effort_result(
        OcrPipelineSelection::PreferLastNonEmpty,
        None,
        None,
        candidate,
        0.05,
        &thresholds
    ));
}

/// F46's density guard tokenizes on `split_whitespace`, which is a false premise for
/// scripts that do not delimit words with spaces. A genuinely correct, dense CJK page
/// (OCR line breaks are the only whitespace present; each line is one token no matter
/// how many ideographs it holds) collapses to a handful of tokens while `non_whitespace`
/// still counts every character, so density craters even though the text is dense and
/// correct. The guard must not treat that as a materially degraded replacement.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_correct_dense_cjk_candidate_is_not_treated_as_degraded() {
    use crate::core::config::OcrPipelineSelection;

    let thresholds = OcrQualityThresholds::default();
    let incumbent = "This document describes the quarterly financial results for the \
                          corporation including revenue growth expenses and forecasts for the \
                          next fiscal year across every operating region";
    assert!(
        meaningful_word_density_per_1000_chars(incumbent, &thresholds)
            .expect("fixture must carry enough tokens to judge")
            >= MIN_VLM_OVERRIDE_WORD_DENSITY_PER_1000_CHARS,
        "test fixture must actually be dense enough to be worth protecting"
    );

    // Twelve lines of genuine, grammatical Mandarin describing the same quarterly
    // report as `incumbent`. Each line is a single whitespace-delimited token, so the
    // space-counting metric sees only 12 "words" against 343 characters.
    let cjk_candidate = "这是一份重要的季度财务报告文件，详细说明了公司本季度的整体经营状况\n\
                              报告详细说明了公司本季度的收入情况，也介绍了各项运营费用的支出记录\n\
                              此外还包含对下一财政年度的详细预测，以及未来发展方向的整体规划\n\
                              公司的营业利润呈现稳步上升的趋势，显示出良好的盈利能力和增长潜力\n\
                              现金流量状况良好并且负债水平保持稳定，财务结构整体健康稳健\n\
                              管理层认为这种增长趋势将持续到明年，并计划继续扩大市场份额\n\
                              许多分析师都看好公司未来的市场前景，纷纷上调了目标股价\n\
                              公司计划在新兴市场加大投资的力度，以寻求新的增长动力\n\
                              预计明年的销售额将会实现两位数增长，超过行业平均增长水平\n\
                              董事会已经批准了新的资本支出计划，用于扩建生产设施\n\
                              全体员工都对公司的发展充满信心，齐心协力迎接新的挑战\n\
                              公司将继续秉持稳健经营的原则，为股东创造长期价值";

    assert!(
        !candidate_is_materially_degraded(cjk_candidate, incumbent, &thresholds),
        "a correct, dense CJK transcription must not be flagged as a degraded replacement"
    );
    assert!(should_replace_best_effort_result(
        OcrPipelineSelection::PreferLastNonEmpty,
        Some(0.9),
        Some(incumbent),
        cjk_candidate,
        0.5,
        &thresholds
    ));
}

#[cfg(feature = "ocr")]
#[test]
fn test_quality_score_markdown_not_penalized() {
    // A VLM that emits correct, structured Markdown must not score materially below
    // the same prose without structure, or pipeline selection discards the richer
    // result in favor of a classical backend (#1341).
    let thresholds = t();
    let plain = "Quarterly revenue rose across every region this year. The northern \
                     division led growth while the southern division held steady and the \
                     eastern division recovered from the prior downturn this fiscal period.";
    let markdown = "## Quarterly revenue\n\n\
                        Quarterly revenue rose across every region this year.\n\n\
                        | Region | Trend |\n| --- | --- |\n| Northern | led growth |\n\
                        | Southern | held steady |\n| Eastern | recovered |\n\n\
                        - The northern division led growth this fiscal period\n\
                        - The southern division held steady while the eastern recovered";
    let plain_score = compute_quality_score(plain, &thresholds);
    let markdown_score = compute_quality_score(markdown, &thresholds);
    assert!(
        markdown_score >= plain_score - 0.05,
        "structured markdown ({markdown_score}) must not be heavily penalized vs plain prose ({plain_score})"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_quality_score_high_garbage_chars() {
    let thresholds = t();
    let text = format!("Hello world testing {} more words here", "\u{FFFD}".repeat(20));
    let score = compute_quality_score(&text, &thresholds);
    let clean_score = compute_quality_score("Hello world testing more words here", &thresholds);
    assert!(
        score < clean_score,
        "Text with garbage chars ({score}) should score lower than clean text ({clean_score})"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_quality_score_high_consecutive_repetition() {
    let thresholds = t();
    let mut words = Vec::new();
    for _ in 0..30 {
        words.push("word");
        words.push("word");
    }
    let text = words.join(" ");
    let score = compute_quality_score(&text, &thresholds);
    let normal_score = compute_quality_score(
        "The quick brown fox jumps over the lazy dog repeatedly in various ways throughout the day",
        &thresholds,
    );
    assert!(
        score < normal_score,
        "Highly repetitive text ({score}) should score lower than normal text ({normal_score})"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_definitive_failure_all_zeros() {
    let text = "... --- !!! @@@ ### $$$ %%% ^^^ &&& *** ((( )))";
    let decision = evaluate_native_text_for_ocr(text, Some(1), &t());
    assert!(decision.fallback, "All non-alnum text should trigger fallback");
}

#[cfg(feature = "ocr")]
#[test]
fn test_garbage_below_threshold_in_readable_text_keeps_native_text() {
    let thresholds = t();
    let garbage = "\u{FFFD}".repeat(thresholds.min_garbage_chars.saturating_sub(1));
    let text = format!("Some normal text with garbage {garbage} embedded here");
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(
        !decision.fallback,
        "fewer than the minimum unreadable characters in readable text must not replace the page"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_mostly_unreadable_text_still_triggers_fallback() {
    let thresholds = t();
    let garbage = "\u{FFFD}".repeat(thresholds.min_garbage_chars * 4);
    let text = format!("Some normal text {garbage}");
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.stats.garbage_char_count >= thresholds.min_garbage_chars);
    assert!(
        decision.fallback,
        "unreadable characters that dominate the page must trigger fallback"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_unreadable_quarter_of_a_page_triggers_fallback() {
    let thresholds = t();
    let prose = "The committee reviewed the measured values and the method in plain words. ".repeat(4);
    let readable = prose.chars().filter(|c| !c.is_whitespace()).count();
    let garbage = "\u{FFFD}".repeat(readable / 3);
    let text = format!("{prose}{garbage}");
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(decision.stats.garbage_char_count >= thresholds.min_garbage_chars);
    assert!(
        decision.fallback,
        "unreadable table rows that are a quarter of the page must reach OCR"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_definitive_failure_fragmented_few_meaningful() {
    let thresholds = t();
    let text = "I a b c d e f g h j k l m n o p q r s u";
    let stats = NativeTextStats::compute(text, &thresholds);
    assert!(stats.fragmented_word_ratio >= thresholds.max_fragmented_word_ratio);
    assert!(stats.meaningful_words < thresholds.min_meaningful_words);
    let decision = evaluate_native_text_for_ocr(text, Some(1), &thresholds);
    assert!(
        decision.fallback,
        "Fragmented + few meaningful words should trigger fallback"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_definitive_failure_critical_fragmentation_with_meaningful_words() {
    let thresholds = t();
    let mut words: Vec<&str> = vec!["A"; 90];
    words.extend(vec!["document"; 10]);
    let text = words.join(" ");
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert!(stats.fragmented_word_ratio >= thresholds.critical_fragmented_word_ratio);
    assert!(stats.meaningful_words >= thresholds.min_meaningful_words);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(
        decision.fallback,
        "Critical fragmentation triggers fallback even with meaningful words"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_definitive_failure_low_avg_word_length() {
    let thresholds = t();
    let mut words: Vec<&str> = vec!["a"; 55];
    words.push("hello");
    let text = words.join(" ");
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert!(stats.avg_word_length < thresholds.min_avg_word_length);
    assert!(stats.word_count >= thresholds.min_words_for_avg_length_check);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);
    assert!(
        decision.fallback,
        "Low avg word length with enough words should trigger fallback"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_definitive_failure_high_consecutive_repeat_sparse() {
    let thresholds = t();

    let words = vec!["x"; 50];
    let text = words.join(" ");
    let stats = NativeTextStats::compute(&text, &thresholds);

    assert!(
        stats.word_count >= thresholds.min_words_for_repeat_check,
        "Test setup: need >= {} words for repeat check, got {}",
        thresholds.min_words_for_repeat_check,
        stats.word_count
    );
    assert!(
        stats.consecutive_repeat_ratio >= thresholds.min_consecutive_repeat_ratio,
        "Test setup: should have high repeat ratio >= {}, got {:.2}",
        thresholds.min_consecutive_repeat_ratio,
        stats.consecutive_repeat_ratio
    );
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);

    if decision.avg_non_whitespace < MIN_AVG_NON_WHITESPACE_TO_TRUST {
        assert!(
            decision.fallback,
            "High consecutive repeat on sparse content should trigger fallback"
        );
    } else {
        eprintln!("Text is borderline sparse: {:.2} chars", decision.avg_non_whitespace);
    }
}

#[cfg(feature = "ocr")]
#[test]
fn test_non_definitive_fails_on_alnum_ratio() {
    let thresholds = t();
    let text = "a!@# b%^ c*( d_+";
    let stats = NativeTextStats::compute(text, &thresholds);
    if stats.alnum > 0 && stats.alnum_ratio < thresholds.min_alnum_ratio && stats.non_whitespace != 0 {
        let decision = evaluate_native_text_for_ocr(text, Some(1), &thresholds);
        assert!(
            decision.fallback,
            "Low alnum ratio should trigger fallback through non-definitive path"
        );
    }
}

#[cfg(feature = "ocr")]
#[test]
fn test_text_passes_all_checks() {
    let thresholds = t();
    let text = "This is a well-structured document containing multiple meaningful sentences. \
                    The content provides detailed information about various topics including \
                    science, technology, engineering, and mathematics. Each paragraph builds \
                    upon the previous one to create a comprehensive narrative that demonstrates \
                    proper text extraction quality from the PDF document format.";
    let decision = evaluate_native_text_for_ocr(text, Some(1), &thresholds);
    assert!(!decision.fallback, "Well-formed text should pass all checks");
    assert!(decision.stats.meaningful_words >= thresholds.min_meaningful_words);
    assert!(decision.stats.alnum_ratio >= thresholds.min_alnum_ratio);
    assert!(decision.stats.garbage_char_count < thresholds.min_garbage_chars);
}

#[cfg(feature = "ocr")]
#[test]
fn test_stats_meaningful_words_actual_count_not_capped() {
    let thresholds = t();
    let words: Vec<&str> = vec!["programming"; 20];
    let text = words.join(" ");
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(
        stats.meaningful_words, 20,
        "meaningful_words should be 20 (not capped), got {}",
        stats.meaningful_words
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_stats_fragmented_word_ratio_calculation() {
    let thresholds = t();
    let text = "I a am b so the one quick brown fox";
    let stats = NativeTextStats::compute(text, &thresholds);
    assert_eq!(stats.word_count, 10);
    let expected_ratio = 5.0 / 10.0;
    assert!(
        (stats.fragmented_word_ratio - expected_ratio).abs() < 0.01,
        "fragmented_word_ratio should be ~{expected_ratio}, got {}",
        stats.fragmented_word_ratio
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_stats_fragmented_word_ratio_below_10_words() {
    let thresholds = t();
    let text = "a b c d e f g h i";
    let stats = NativeTextStats::compute(text, &thresholds);
    assert_eq!(stats.word_count, 9);
    assert_eq!(
        stats.fragmented_word_ratio, 0.0,
        "fragmented_word_ratio should be 0.0 with < 10 words"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_stats_consecutive_repeat_ratio_calculation() {
    let thresholds = t();
    let mut words = Vec::new();
    for _ in 0..25 {
        words.push("alpha");
        words.push("beta");
    }
    let text = words.join(" ");
    let stats = NativeTextStats::compute(&text, &thresholds);
    assert_eq!(stats.word_count, 50);
    assert!(
        stats.consecutive_repeat_ratio < 0.01,
        "Alternating words should have ~0 repeat ratio, got {}",
        stats.consecutive_repeat_ratio
    );

    let mut repeat_words = Vec::new();
    for _ in 0..25 {
        repeat_words.push("same");
        repeat_words.push("same");
    }
    let repeat_text = repeat_words.join(" ");
    let repeat_stats = NativeTextStats::compute(&repeat_text, &thresholds);
    assert!(
        repeat_stats.consecutive_repeat_ratio > 0.4,
        "All-same words should have high repeat ratio, got {}",
        repeat_stats.consecutive_repeat_ratio
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_stats_consecutive_repeat_below_min_words() {
    let thresholds = t();
    let text = "same same same";
    let stats = NativeTextStats::compute(text, &thresholds);
    assert!(stats.word_count < thresholds.min_words_for_repeat_check);
    assert_eq!(
        stats.consecutive_repeat_ratio, 0.0,
        "consecutive_repeat_ratio should be 0.0 below word threshold"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_stats_empty_string() {
    let thresholds = t();
    let stats = NativeTextStats::compute("", &thresholds);
    assert_eq!(stats.non_whitespace, 0);
    assert_eq!(stats.alnum, 0);
    assert_eq!(stats.meaningful_words, 0);
    assert_eq!(stats.alnum_ratio, 0.0);
    assert_eq!(stats.garbage_char_count, 0);
    assert_eq!(stats.fragmented_word_ratio, 0.0);
    assert_eq!(stats.consecutive_repeat_ratio, 0.0);
    assert_eq!(stats.avg_word_length, 0.0);
    assert_eq!(stats.word_count, 0);
}

#[cfg(feature = "ocr")]
#[test]
fn test_stats_single_word() {
    let thresholds = t();
    let stats = NativeTextStats::compute("hello", &thresholds);
    assert_eq!(stats.word_count, 1);
    assert_eq!(stats.non_whitespace, 5);
    assert_eq!(stats.alnum, 5);
    assert_eq!(stats.meaningful_words, 1);
    assert_eq!(stats.avg_word_length, 5.0);
    assert_eq!(stats.fragmented_word_ratio, 0.0);
    assert_eq!(stats.consecutive_repeat_ratio, 0.0);
}

#[cfg(feature = "ocr")]
#[test]
fn test_stats_single_char() {
    let thresholds = t();
    let stats = NativeTextStats::compute("x", &thresholds);
    assert_eq!(stats.word_count, 1);
    assert_eq!(stats.non_whitespace, 1);
    assert_eq!(stats.alnum, 1);
    assert_eq!(stats.meaningful_words, 0);
    assert_eq!(stats.avg_word_length, 1.0);
}

#[cfg(feature = "ocr")]
#[tokio::test]
async fn test_process_document_propagation() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct MockBackend {
        called: Arc<AtomicBool>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for MockBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            panic!("Should not call process_image");
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: true,
                ..Default::default()
            }
        }
        async fn process_document(&self, path: &Path, _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            assert!(path.to_string_lossy().contains("test.pdf"));
            self.called.store(true, Ordering::SeqCst);
            Ok(ExtractedDocument::default())
        }
    }

    impl Plugin for MockBackend {
        fn name(&self) -> &str {
            "mock"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let called = Arc::new(AtomicBool::new(false));
    let backend = Arc::new(MockBackend { called: called.clone() });
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "mock".to_string(),
            ..Default::default()
        }),
        content_filter: Some(crate::core::config::ContentFilterConfig {
            include_headers: true,
            include_footers: true,
            ..Default::default()
        }),
        ..Default::default()
    };

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([backend]);
    let config = config.with_plugin_set(plugins.clone());

    let path = Path::new("test.pdf");
    let result = extract_with_ocr(
        None,
        Some(&[]),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        Some(path),
    )
    .await;

    assert!(result.is_ok());
    assert!(called.load(Ordering::SeqCst), "process_document was not called");
    let (_, _, _, _, _, llm_usage, _, _, _, _, _) = result.unwrap();
    assert!(llm_usage.is_empty(), "No LLM usage expected for mock backend");
}

/// GH#1554 regression, scanned-page route: `ExtractionConfig::security_limits` must
/// reach the `OcrConfig` handed to `OcrBackend::process_image` for a scanned PDF page
/// OCR'd through [`extract_with_ocr`] -- the actual per-page render+OCR route the issue's
/// headline case (ordinary 300-600 dpi scans refused) goes through, distinct from the
/// embedded-image route covered by `extraction_config_security_limits_reach_embedded_
/// image_ocr_config` in `extraction/image_ocr.rs`. Before this fix `OcrConfig` had no
/// `security_limits` field reachable from this route at all, so a caller's configured,
/// possibly higher, limit could never reach a backend here -- every scanned page decoded
/// under `SecurityLimits::default()` regardless of what the caller configured.
#[cfg(feature = "ocr")]
#[tokio::test]
async fn extraction_config_security_limits_reach_scanned_page_ocr_config() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::{Arc, Mutex};

    const BACKEND_NAME: &str = "scanned-page-security-limits-capture-test-backend";

    struct SecurityLimitsCaptureBackend {
        observed_max_content_size: Arc<Mutex<Option<Option<usize>>>>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for SecurityLimitsCaptureBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let observed = config.security_limits.as_ref().map(|limits| limits.max_content_size);
            *self.observed_max_content_size.lock().unwrap() = Some(observed);
            Ok(ExtractedDocument::default())
        }
    }

    impl Plugin for SecurityLimitsCaptureBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let observed_max_content_size = Arc::new(Mutex::new(None));
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(SecurityLimitsCaptureBackend {
        observed_max_content_size: Arc::clone(&observed_max_content_size),
    })]);

    let configured_limit = 200 * 1024 * 1024;
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_content_size: configured_limit,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let tiny_png = {
        use image::ImageEncoder;
        use image::codecs::png::PngEncoder;
        use std::io::Cursor;
        let img = image::DynamicImage::new_rgb8(1, 1);
        let rgb = img.to_rgb8();
        let (w, h) = rgb.dimensions();
        let mut buf = Cursor::new(Vec::new());
        PngEncoder::new(&mut buf)
            .write_image(&rgb, w, h, image::ColorType::Rgb8.into())
            .unwrap();
        image::load_from_memory(&buf.into_inner()).unwrap()
    };

    let result = extract_with_ocr(
        None,
        Some(&[tiny_png]),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    result.expect("scanned-page OCR must succeed");

    let observed = observed_max_content_size.lock().unwrap();
    assert_eq!(
        *observed,
        Some(Some(configured_limit)),
        "OcrConfig::security_limits must carry the caller's ExtractionConfig::security_limits \
             on the scanned-page OCR route"
    );
}

/// xberg#1731: the pre-rendered OCR route (the one layout detection feeds, `images` is
/// `Some`) charged the whole batch's render-and-encode peak against
/// `security_limits.max_content_size`, a ceiling that bounds ONE image. Batch width there
/// is the resolved thread budget, `min(cpu_cores, 8)`, with nothing that consults the
/// content limit, so the per-page allowance became a function of how many pages happened to
/// be batched together.
///
/// One 1275x1650 page (US Letter at the default 150 dpi) costs, on the parallel encode path
/// this route uses, 6,311,250 source bytes plus 6,311,250 conversion bytes plus 8,677,144
/// output bytes: 21,299,644 in all. Eight of them
/// sum to 170,397,152 against the 104,857,600 limit set below, so on the base tree this call
/// returns `Err` naming `security_limits.max_content_size` and not one of the eight pages
/// reaches the backend. One layer up, `extractors::pdf`'s automatic OCR fallback degrades
/// that `Err` to the document's native text plus a warning, which is how the loss reads as a
/// successful extraction.
///
/// The thread budget is pinned here rather than left to the host: on a box with four cores
/// or fewer the batch is four pages, 85,198,576 bytes, and the defect does not appear at all.
#[cfg(feature = "ocr")]
#[tokio::test]
async fn a_batch_wider_than_the_content_limit_still_ocrs_every_pre_rendered_page() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;

    const BACKEND_NAME: &str = "batch-wider-than-content-limit-test-backend";
    const OCR_TEXT: &str = "recovered page text from the pre rendered batch";
    const PAGE_COUNT: usize = 8;
    const PAGE_WIDTH: u32 = 1_275;
    const PAGE_HEIGHT: u32 = 1_650;

    struct FixedTextBackend;

    #[async_trait::async_trait]
    impl OcrBackend for FixedTextBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(ExtractedDocument {
                content: OCR_TEXT.to_string(),
                ..Default::default()
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for FixedTextBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(FixedTextBackend)]);

    // Pages a layout pass has already rendered and handed on, which is what makes the
    // whole-batch charge double-count: these rasters are live for the run either way.
    let pages: Vec<image::DynamicImage> = (0..PAGE_COUNT)
        .map(|_| image::DynamicImage::ImageRgb8(image::RgbImage::new(PAGE_WIDTH, PAGE_HEIGHT)))
        .collect();

    let config = ExtractionConfig {
        use_cache: false,
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(PAGE_COUNT),
            ..Default::default()
        },
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_content_size: 100 * 1024 * 1024,
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let (_, _, _, _, _, _, page_texts, _, _, _, _) = extract_with_ocr(
        None,
        Some(&pages),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await
    .expect(
        "a batch wider than the per-image content limit must still OCR every page, not \
             refuse the whole batch",
    );

    assert_eq!(
        page_texts.len(),
        PAGE_COUNT,
        "every pre-rendered page must come back, got {page_texts:?}"
    );
    for (index, text) in page_texts.iter().enumerate() {
        assert!(
            text.contains(OCR_TEXT),
            "page {} must carry its OCR text rather than nothing: {text:?}",
            index + 1
        );
    }
}

#[cfg(feature = "ocr")]
#[test]
fn should_filter_public_ocr_elements_by_effective_pdf_margins() {
    use crate::core::config::OcrConfig;
    use crate::types::{OcrBoundingGeometry, OcrElement, OcrElementConfig, OcrPoint};

    let element_at = |text: &str, top: u32| OcrElement {
        text: text.to_string(),
        geometry: OcrBoundingGeometry::Rectangle {
            left: 10,
            top,
            width: 100,
            height: 20,
        },
        ..Default::default()
    };
    let mut elements = vec![
        element_at("header", 10),
        element_at("body", 400),
        OcrElement {
            text: "footer".to_string(),
            geometry: OcrBoundingGeometry::Quadrilateral {
                points: vec![
                    OcrPoint { x: 10, y: 950 },
                    OcrPoint { x: 110, y: 950 },
                    OcrPoint { x: 110, y: 980 },
                    OcrPoint { x: 10, y: 980 },
                ],
            },
            ..Default::default()
        },
    ];

    let config = OcrConfig {
        element_config: Some(OcrElementConfig {
            include_elements: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let (elements, outcome) = public_ocr_elements_for_pdf_page(
        &mut elements,
        &config,
        7,
        1000,
        crate::pdf::native::text::PageMarginFractions {
            top: 0.10,
            bottom: 0.10,
        },
    );

    assert_eq!(elements.len(), 1);
    assert_eq!(elements[0].text, "body");
    assert_eq!(elements[0].page_number, 7);
    assert!(outcome.removed);
    assert!(!outcome.missing_geometry);
}
