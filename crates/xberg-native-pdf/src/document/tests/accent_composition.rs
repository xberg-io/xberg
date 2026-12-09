use super::super::span_postprocess::AccentAnchors;
use super::super::*;

fn measured_span(text: &str, origins: &[f32], advances: &[f32]) -> crate::layout::TextSpan {
    let left = origins.iter().copied().fold(f32::INFINITY, f32::min);
    let right = origins
        .iter()
        .zip(advances)
        .map(|(origin, advance)| origin + advance)
        .fold(f32::NEG_INFINITY, f32::max);
    crate::layout::TextSpan {
        text: text.to_owned(),
        bbox: crate::geometry::Rect::new(left, 98.93, right - left, 8.5),
        font_size: 10.0,
        char_widths: advances.to_vec(),
        ..Default::default()
    }
}

/// Anchors for the run at `index` as `(origin x, glyph width)`: its accent, its next letter
/// and the previous run's last letter.
fn anchored(
    index: usize,
    mark: (f32, f32),
    next_letter: (f32, f32),
    previous_letter: Option<(f32, f32)>,
) -> HashMap<usize, AccentAnchors> {
    HashMap::from([(
        index,
        AccentAnchors {
            mark: Some(mark),
            next_letter: Some(next_letter),
            previous_letter,
        },
    )])
}

fn composed(mut spans: Vec<crate::layout::TextSpan>, anchors: &HashMap<usize, AccentAnchors>) -> Vec<String> {
    PdfDocument::apply_combining_mark_composition(&mut spans, anchors);
    spans.into_iter().map(|span| span.text).collect()
}

fn plos_fro_hlich() -> Vec<crate::layout::TextSpan> {
    vec![
        measured_span("Fro", &[36.0, 40.25, 43.25], &[4.25, 3.0, 4.08]),
        measured_span(
            "\u{a8}hlich",
            &[43.71, 47.65, 51.9, 53.9, 56.06, 59.48],
            &[3.16, 4.25, 2.0, 2.16, 3.42, 4.25],
        ),
    ]
}

/// `plos-journal.pcbi.1010783` p11 draws `Fröhlich` as `(Fro)(¨hlich)`, the diaeresis back
/// inside the `o`; these are its measured runs.
#[test]
fn spacing_accent_over_the_previous_letter_folds_into_that_letter() {
    let mut spans = plos_fro_hlich();
    let right = spans[1].bbox.x + spans[1].bbox.width;

    PdfDocument::apply_combining_mark_composition(
        &mut spans,
        &anchored(1, (43.71, 3.16), (47.65, 4.25), Some((43.25, 4.08))),
    );

    let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(texts, ["Fr\u{f6}", "hlich"]);
    assert_eq!(spans[0].char_widths, [4.25, 3.0, 4.08]);
    assert_eq!(spans[1].char_widths, [4.25, 2.0, 2.16, 3.42, 4.25]);
    assert_eq!(spans[1].bbox.x, 47.65);
    assert!((spans[1].bbox.x + spans[1].bbox.width - right).abs() < 1e-4);
}

/// Without the page's chars, the runs' boxes and advances place the same glyphs.
#[test]
fn unmeasured_accent_over_the_previous_letter_still_folds() {
    assert_eq!(composed(plos_fro_hlich(), &HashMap::new()), ["Fr\u{f6}", "hlich"]);
}

/// An acute centred over a dotless `ı` overhangs the narrow letter on both sides; the
/// letter has no precomposed form, so the mark stays combining with no advance of its own.
#[test]
fn accent_centred_over_a_narrow_previous_letter_folds_into_it() {
    let mut spans = vec![
        measured_span("d\u{131}", &[0.0, 5.56], &[5.56, 2.78]),
        measured_span("\u{b4}r", &[4.45, 8.34], &[5.0, 3.33]),
    ];

    PdfDocument::apply_combining_mark_composition(
        &mut spans,
        &anchored(1, (4.45, 5.0), (8.34, 3.33), Some((5.56, 2.78))),
    );

    let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(texts, ["d\u{131}\u{301}", "r"]);
    assert_eq!(spans[0].char_widths, [5.56, 2.78, 0.0]);
}

/// A tilde that opens a word, after a word that ends well before it, advances the pen like
/// any character and stays one (#3925).
#[test]
fn spacing_tilde_after_a_gap_is_not_an_accent() {
    let spans = vec![
        measured_span("when", &[36.0, 42.0, 47.0, 51.5], &[6.0, 5.0, 4.5, 4.5]),
        measured_span("~half", &[58.5, 63.5, 68.5, 73.0, 75.0], &[5.0, 5.0, 4.5, 2.0, 4.5]),
    ];

    assert_eq!(
        composed(spans.clone(), &anchored(1, (58.5, 5.0), (63.5, 5.0), None)),
        ["when", "~half"]
    );
    assert_eq!(composed(spans, &HashMap::new()), ["when", "~half"]);
}

/// Kerning that tightens the end of the run makes its advances exceed its box, but the
/// page's chars put the tilde before `h`.
#[test]
fn kerning_later_in_the_run_does_not_make_a_tilde_an_accent() {
    let spans = vec![measured_span(
        "~half full",
        &[0.0, 5.84, 11.4, 16.96, 19.18, 20.96, 22.74, 24.52, 29.08, 30.3],
        &[5.84, 5.56, 5.56, 2.22, 2.78, 2.78, 2.78, 5.56, 2.22, 2.22],
    )];

    assert_eq!(
        composed(spans.clone(), &anchored(0, (0.0, 5.84), (5.84, 5.56), None)),
        ["~half full"]
    );
    assert_eq!(composed(spans, &HashMap::new()), ["~half full"]);
}

fn merged_acute_ecole() -> crate::layout::TextSpan {
    measured_span(
        "\u{b4}Ecole",
        &[100.0, 100.0, 106.67, 111.67, 117.23, 119.45],
        &[3.33, 6.67, 5.0, 5.56, 2.22, 5.56],
    )
}

/// A merged `(´)(Ecole)` run puts `E` back at the accent's origin; its advances exceed its
/// box, so it folds with or without the page's chars.
#[test]
fn spacing_accent_drawn_over_the_next_letter_folds_into_it() {
    assert_eq!(
        composed(
            vec![merged_acute_ecole()],
            &anchored(0, (100.0, 3.33), (100.0, 6.67), None)
        ),
        ["\u{c9}cole"]
    );
    assert_eq!(composed(vec![merged_acute_ecole()], &HashMap::new()), ["\u{c9}cole"]);
}

/// TeX's `\"u` centres a narrower accent over the `u`, so the accent starts right of it.
#[test]
fn accent_starting_inside_a_wider_letter_folds_into_it() {
    let spans = vec![measured_span(
        "\u{a8}uber",
        &[100.3, 100.0, 105.56, 111.12, 116.68],
        &[5.0, 5.56, 5.56, 5.56, 3.33],
    )];

    assert_eq!(
        composed(spans, &anchored(0, (100.3, 5.0), (100.0, 5.56), None)),
        ["\u{fc}ber"]
    );
}

/// Tracking widens the run past its advances, but the acute is still centred over `e`.
#[test]
fn tracking_does_not_hide_an_accent_over_the_next_letter() {
    let spans = vec![measured_span(
        "\u{b4}ecole",
        &[1.1, 0.0, 6.56, 12.56, 19.12, 22.34],
        &[3.33, 5.56, 5.0, 5.56, 2.22, 5.56],
    )];

    assert_eq!(
        composed(spans, &anchored(0, (1.1, 3.33), (0.0, 5.56), None)),
        ["\u{e9}cole"]
    );
}

/// A run without one advance per glyph cannot be measured and folds as before.
#[test]
fn unmeasurable_run_keeps_folding_its_accent() {
    let mut span = merged_acute_ecole();
    span.char_widths.clear();

    assert_eq!(composed(vec![span], &HashMap::new()), ["\u{c9}cole"]);
}

/// Origins along a rotated or vertical run do not say whether an accent sits over a
/// letter, so the accent is kept as drawn.
#[test]
fn rotated_and_vertical_runs_keep_a_leading_accent() {
    let mut rotated = merged_acute_ecole();
    let mut vertical = rotated.clone();
    rotated.rotation_degrees = 90.0;
    vertical.wmode = 1;

    assert_eq!(composed(vec![rotated], &HashMap::new()), ["\u{b4}Ecole"]);
    assert_eq!(composed(vec![vertical], &HashMap::new()), ["\u{b4}Ecole"]);
}

/// Folding an accent into the next letter drops the accent's advance, and keeps a zero
/// advance for the combining mark when the pair has no precomposed form.
#[test]
fn accent_folded_into_the_next_letter_keeps_one_advance_per_character() {
    let mut spans = vec![merged_acute_ecole()];
    PdfDocument::apply_combining_mark_composition(&mut spans, &HashMap::new());
    assert_eq!(spans[0].text, "\u{c9}cole");
    assert_eq!(spans[0].char_widths, [6.67, 5.0, 5.56, 2.22, 5.56]);

    let mut spans = vec![measured_span("\u{b4}qa", &[100.0, 100.0, 105.56], &[3.33, 5.56, 5.56])];
    PdfDocument::apply_combining_mark_composition(&mut spans, &HashMap::new());
    assert_eq!(spans[0].text, "q\u{301}a");
    assert_eq!(spans[0].char_widths, [5.56, 0.0, 5.56]);
}

/// A run whose advances are out of step with its text cannot be measured; a tilde that
/// opens a word stays, a dedicated spacing accent still folds.
#[test]
fn unmeasurable_word_opening_tilde_stays_a_character() {
    let mut tilde = measured_span("~half", &[0.0, 5.0, 10.0, 14.5, 16.5], &[5.0, 5.0, 4.5, 2.0, 4.5]);
    tilde.char_widths.truncate(3);
    let mut acute = merged_acute_ecole();
    acute.char_widths.truncate(3);

    assert_eq!(composed(vec![tilde], &HashMap::new()), ["~half"]);
    assert_eq!(composed(vec![acute], &HashMap::new()), ["\u{c9}cole"]);
}

/// A letter the page's chars place inside the previous run is not taken as the folded
/// run's left edge; the edge moves by the accent's advance instead.
#[test]
fn folded_run_does_not_move_left_over_the_previous_run() {
    let mut spans = plos_fro_hlich();

    PdfDocument::apply_combining_mark_composition(
        &mut spans,
        &anchored(1, (43.71, 3.16), (40.25, 3.0), Some((43.25, 4.08))),
    );

    assert_eq!(spans[1].text, "hlich");
    assert!((spans[1].bbox.x - (43.71 + 3.16)).abs() < 1e-4, "{}", spans[1].bbox.x);
}

fn page_char(glyph: char, origin_x: f32, origin_y: f32, width: f32, rotation_degrees: f32) -> crate::layout::TextChar {
    crate::layout::TextChar {
        char: glyph,
        bbox: crate::geometry::Rect::new(origin_x, origin_y, width, 8.5),
        font_name: "F1".into(),
        font_size: 10.0,
        font_weight: crate::layout::FontWeight::Normal,
        color: crate::layout::Color::black(),
        mcid: None,
        is_italic: false,
        is_monospace: false,
        origin_x,
        origin_y,
        rotation_degrees,
        advance_width: width,
        rendered_advance: width,
        ascent: 7.2,
        descent: -2.1,
        matrix: None,
    }
}

/// The accent and its letters are matched by character on the run's baseline, upright: the
/// accent nearest the run's start, the next letter right of the previous run (so an `h`
/// ending that run is not taken for it), and the previous letter nearest that run's end.
#[test]
fn accent_anchors_pick_the_nearest_upright_glyph_on_the_baseline() {
    let spans = vec![
        measured_span("Fah", &[30.0, 36.11, 40.0], &[6.11, 3.89, 3.71]),
        measured_span(
            "\u{a8}hlich",
            &[43.71, 47.65, 51.9, 53.9, 56.06, 59.48],
            &[3.94, 4.25, 2.0, 2.16, 3.42, 4.25],
        ),
    ];
    let chars = vec![
        page_char('h', 40.0, 98.93, 3.71, 0.0),
        page_char('\u{a8}', 43.7, 98.93, 3.16, 90.0),
        page_char('\u{a8}', 43.71, 108.0, 3.16, 0.0),
        page_char('\u{a8}', 43.9, 98.93, 3.16, 0.0),
        page_char('h', 47.65, 98.93, 4.25, 0.0),
        page_char('\u{a8}', 43.8, -f32::NAN, 3.16, 0.0),
        page_char('\u{a8}', 43.8, f32::NAN, 3.16, 0.0),
    ];

    let anchors = PdfDocument::accent_anchors_from_chars(&chars, &spans);

    assert_eq!(anchors.keys().collect::<Vec<_>>(), [&1]);
    let run = anchors[&1];
    assert_eq!(run.mark, Some((43.9, 3.16)));
    assert_eq!(run.next_letter, Some((47.65, 4.25)));
    assert_eq!(run.previous_letter, Some((40.0, 3.71)));
}

/// TeX's `\\^e` before a doubled letter (`lêem`): the accent sits over the first `e`, and
/// the second `e`, nearer where the accent's own advance would put the pen, is not taken for
/// its letter. A word-opening tilde laid out from the same chars stays.
#[test]
fn accent_before_a_doubled_letter_composes_with_the_letter_under_it() {
    let spans = vec![
        measured_span("\u{2c6}eem", &[101.2, 100.0, 105.56, 111.12], &[5.0, 5.56, 5.56, 8.33]),
        measured_span(
            "~half",
            &[200.0, 205.84, 211.4, 216.96, 219.18],
            &[5.84, 5.56, 5.56, 2.22, 2.78],
        ),
    ];
    let chars = vec![
        page_char('\u{2c6}', 101.2, 98.93, 3.33, 0.0),
        page_char('e', 100.0, 98.93, 5.56, 0.0),
        page_char('e', 105.56, 98.93, 5.56, 0.0),
        page_char('m', 111.12, 98.93, 8.33, 0.0),
        page_char('~', 200.0, 98.93, 5.84, 0.0),
        page_char('h', 205.84, 98.93, 5.56, 0.0),
    ];

    let anchors = PdfDocument::accent_anchors_from_chars(&chars, &spans);

    assert_eq!(anchors[&0].next_letter, Some((100.0, 5.56)));
    assert_eq!(composed(spans, &anchors), ["\u{ea}em", "~half"]);
}

/// A copy of the letter left of the accent is not taken just for being leftmost: the letter
/// is the copy whose box holds the accent's centre.
#[test]
fn accent_composes_with_the_copy_under_its_centre_not_the_leftmost() {
    let spans = vec![measured_span("\u{2c6}e", &[101.2, 100.0], &[3.33, 5.56])];
    let chars = vec![
        page_char('e', 94.0, 98.93, 5.56, 0.0),
        page_char('\u{2c6}', 101.2, 98.93, 3.33, 0.0),
        page_char('e', 100.0, 98.93, 5.56, 0.0),
    ];

    let anchors = PdfDocument::accent_anchors_from_chars(&chars, &spans);

    assert_eq!(anchors[&0].next_letter, Some((100.0, 5.56)));
    assert_eq!(composed(spans, &anchors), ["\u{ea}"]);
}

/// An accent glyph with no width (a zero `/Widths` entry) drawn at the letter's origin sits
/// over that letter, before it in the run or as the start of the next run.
#[test]
fn zero_width_accent_composes_with_its_letter() {
    let next = vec![measured_span("\u{b4}e", &[100.0, 100.0], &[0.0, 5.56])];
    assert_eq!(
        composed(next, &anchored(0, (100.0, 0.0), (100.0, 5.56), None)),
        ["\u{e9}"]
    );

    let previous = vec![
        measured_span("ca", &[90.0, 95.0], &[5.0, 5.56]),
        measured_span("\u{b4}fe", &[95.0, 100.56, 103.34], &[0.0, 2.78, 5.56]),
    ];
    assert_eq!(
        composed(previous, &anchored(1, (95.0, 0.0), (100.56, 2.78), Some((95.0, 5.56)))),
        ["c\u{e1}", "fe"]
    );
}

/// A zero-width accent at the boundary of two letters is drawn at the next letter's origin,
/// so it composes with that letter, not with the one ending there.
#[test]
fn zero_width_accent_at_a_letter_boundary_composes_with_the_next_letter() {
    let spans = vec![
        measured_span("ca", &[90.0, 95.0], &[5.0, 5.56]),
        measured_span("\u{b4}e", &[100.56, 100.56], &[0.0, 5.56]),
    ];

    assert_eq!(
        composed(
            spans.clone(),
            &anchored(1, (100.56, 0.0), (100.56, 5.56), Some((95.0, 5.56)))
        ),
        ["ca", "\u{e9}"]
    );
    assert_eq!(composed(spans, &HashMap::new()), ["ca", "\u{e9}"]);
}

/// A zero-width `~` that a text move carries to the next word widens the run's box past its
/// advances; without the page's chars that gap shows it is not over the letter.
#[test]
fn zero_width_tilde_moved_to_its_word_stays_a_character() {
    let mut span = measured_span(
        "~half",
        &[100.0, 105.84, 111.4, 116.96, 119.18],
        &[0.0, 5.56, 5.56, 2.22, 2.78],
    );
    span.bbox = crate::geometry::Rect::new(100.0, 98.93, 21.96, 8.5);

    assert_eq!(composed(vec![span], &HashMap::new()), ["~half"]);
}

/// A zero-width `~` followed by a `TJ` kern to the word advances the pen by the kern, with
/// or without the page's chars.
#[test]
fn zero_width_tilde_kerned_to_its_word_stays_a_character() {
    let spans = vec![measured_span(
        "~half",
        &[100.0, 105.84, 111.4, 116.96, 119.18],
        &[5.84, 5.56, 5.56, 2.22, 2.78],
    )];
    let chars = vec![
        page_char('~', 100.0, 98.93, 0.0, 0.0),
        page_char('h', 105.84, 98.93, 5.56, 0.0),
    ];

    let anchors = PdfDocument::accent_anchors_from_chars(&chars, &spans);

    assert_eq!(composed(spans.clone(), &anchors), ["~half"]);
    assert_eq!(composed(spans, &HashMap::new()), ["~half"]);
}

/// Folding an accent into the next letter also composes the rest of the run, keeping one
/// advance per character.
#[test]
fn accent_fold_composes_the_rest_of_the_run() {
    let mut spans = vec![measured_span(
        "\u{b4}Ecafe\u{301}",
        &[100.0, 100.0, 106.67, 111.67, 117.23, 120.01, 125.57],
        &[3.33, 6.67, 5.0, 5.56, 2.78, 5.56, 0.0],
    )];

    PdfDocument::apply_combining_mark_composition(&mut spans, &HashMap::new());

    assert_eq!(spans[0].text, "\u{c9}caf\u{e9}");
    assert_eq!(spans[0].char_widths, [6.67, 5.0, 5.56, 2.78, 5.56]);
}

/// The base's own marks later in the run reach it: `´` then `a` with a dot below composes in
/// canonical order, as NFC of the whole run, with one advance per character.
#[test]
fn accent_fold_composes_with_the_marks_already_on_its_letter() {
    let mut spans = vec![measured_span(
        "\u{b4}a\u{323}x",
        &[100.0, 100.0, 105.56, 105.56],
        &[3.33, 5.56, 0.0, 5.0],
    )];

    PdfDocument::apply_combining_mark_composition(&mut spans, &HashMap::new());

    assert_eq!(spans[0].text, "\u{1ea1}\u{301}x");
    assert_eq!(spans[0].char_widths, [5.56, 0.0, 5.0]);
}

/// A letter whose NFC decomposes (Devanagari qa) still leaves one advance per character.
#[test]
fn accent_fold_onto_a_decomposing_letter_keeps_one_advance_per_character() {
    let mut spans = vec![measured_span(
        "\u{b4}\u{958}x",
        &[100.0, 100.0, 106.0],
        &[3.33, 6.0, 5.0],
    )];

    PdfDocument::apply_combining_mark_composition(&mut spans, &HashMap::new());

    assert_eq!(spans[0].text, "\u{915}\u{93c}\u{301}x");
    assert_eq!(spans[0].char_widths.len(), spans[0].text.chars().count());
}

/// An accent drawn back over a letter whose NFC decomposes (Devanagari qa) leaves the run
/// before it one advance per character.
#[test]
fn accent_folded_into_a_decomposing_previous_letter_keeps_one_advance_per_character() {
    let mut spans = vec![
        measured_span("k\u{958}", &[90.0, 95.0], &[5.0, 6.0]),
        measured_span("\u{b4}x", &[96.5, 101.0], &[3.0, 5.0]),
    ];

    PdfDocument::apply_combining_mark_composition(&mut spans, &HashMap::new());

    assert_eq!(spans[0].text, "k\u{915}\u{93c}\u{301}");
    assert_eq!(spans[0].char_widths, [5.0, 6.0, 0.0, 0.0]);
    assert_eq!(spans[1].text, "x");
}

/// An accent whose advance is small but positive takes the pen back over its letter, even
/// though the run's advances do not exceed its box.
#[test]
fn accent_with_a_tiny_advance_composes_without_the_page_chars() {
    let spans = vec![measured_span("\u{b4}e", &[100.0, 100.1], &[0.1, 5.56])];

    assert_eq!(composed(spans, &HashMap::new()), ["\u{e9}"]);
}

/// Advances that exceed the run's box by more than half the accent's advance, though less
/// than all of it, still put the accent over its letter.
#[test]
fn accent_taking_back_part_of_its_advance_composes_without_the_page_chars() {
    let spans = vec![measured_span("\u{b4}e", &[100.0, 101.5], &[3.33, 5.56])];

    assert_eq!(composed(spans, &HashMap::new()), ["\u{e9}"]);
}

/// An accent with a negative advance is centred at its origin, not left of it, so it stays
/// over the previous run's last letter.
#[test]
fn accent_with_a_negative_advance_is_centred_at_its_origin() {
    let spans = vec![
        measured_span("ca", &[90.0, 95.0], &[5.0, 5.56]),
        measured_span("\u{b4}x", &[95.2, 95.2], &[-3.0, 5.0]),
    ];

    assert_eq!(composed(spans, &HashMap::new()), ["c\u{e1}", "x"]);
}

/// A letter glyph with no width has no box for an accent to be over.
#[test]
fn accent_over_a_zero_width_letter_stays_a_character() {
    let spans = vec![measured_span("\u{b4}e", &[99.0, 100.0], &[2.0, 0.0])];

    assert_eq!(
        composed(spans, &anchored(0, (99.0, 2.0), (100.0, 0.0), None)),
        ["\u{b4}e"]
    );
}

/// A narrow accent with a width of its own that starts just before the previous letter's
/// right edge and is centred on that edge belongs to the previous letter.
#[test]
fn narrow_accent_centred_on_a_letter_boundary_composes_with_the_previous_letter() {
    let spans = vec![
        measured_span("ca", &[90.0, 95.0], &[5.0, 5.56]),
        measured_span("\u{b4}e", &[100.46, 100.56], &[0.4, 5.56]),
    ];

    assert_eq!(
        composed(spans, &anchored(1, (100.46, 0.4), (100.56, 5.56), Some((95.0, 5.56)))),
        ["c\u{e1}", "e"]
    );
}

/// An accent on the line below a run that ends over it is not that run's accent.
#[test]
fn accent_on_the_line_below_does_not_fold_into_the_run_above() {
    let mut above = measured_span("ca", &[90.0, 95.0], &[5.0, 5.56]);
    above.bbox.y += 12.0;
    let spans = vec![above, measured_span("\u{b4}e", &[96.0, 96.0], &[3.33, 5.56])];

    assert_eq!(composed(spans, &HashMap::new()), ["ca", "\u{e9}"]);
}

/// An accent over a digit that ends the previous run is not composed with the digit.
#[test]
fn accent_over_a_previous_digit_composes_with_its_next_letter() {
    let spans = vec![
        measured_span("c1", &[90.0, 95.0], &[5.0, 5.56]),
        measured_span("\u{b4}e", &[96.0, 96.0], &[3.33, 5.56]),
    ];

    assert_eq!(composed(spans, &HashMap::new()), ["c1", "\u{e9}"]);
}

/// A copy of the accent further along the line than the font size is not the run's accent.
#[test]
fn accent_anchors_ignore_a_copy_beyond_reach() {
    let spans = vec![measured_span("\u{b4}e", &[100.0, 100.0], &[3.33, 5.56])];
    let chars = vec![
        page_char('\u{b4}', 300.0, 98.93, 3.33, 0.0),
        page_char('e', 100.0, 98.93, 5.56, 0.0),
    ];

    let anchors = PdfDocument::accent_anchors_from_chars(&chars, &spans);

    assert_eq!(anchors[&0].mark, None);
}

/// A run on the line above that reaches past the accent does not hide the accent's letter.
#[test]
fn accent_anchors_ignore_a_previous_run_on_another_line() {
    let mut above = measured_span("Heading", &[0.0, 190.0], &[190.0, 10.0]);
    above.bbox.y += 12.0;
    let spans = vec![above, measured_span("\u{b4}e", &[100.0, 100.0], &[3.33, 5.56])];
    let chars = vec![
        page_char('\u{b4}', 100.0, 98.93, 3.33, 0.0),
        page_char('e', 100.0, 98.93, 5.56, 0.0),
    ];

    let anchors = PdfDocument::accent_anchors_from_chars(&chars, &spans);

    assert_eq!(anchors[&1].next_letter, Some((100.0, 5.56)));
}

/// With no copy of the letter under the accent's centre, the leftmost copy is its letter.
#[test]
fn accent_anchors_fall_back_to_the_leftmost_copy_of_the_letter() {
    let spans = vec![measured_span("\u{b4}e", &[90.0, 95.0], &[3.33, 5.56])];
    let chars = vec![
        page_char('\u{b4}', 90.0, 98.93, 3.33, 0.0),
        page_char('e', 99.0, 98.93, 5.56, 0.0),
        page_char('e', 95.0, 98.93, 5.56, 0.0),
    ];

    let anchors = PdfDocument::accent_anchors_from_chars(&chars, &spans);

    assert_eq!(anchors[&0].next_letter, Some((95.0, 5.56)));
}

/// A run with fewer advances than characters keeps the advances it has when its accent
/// folds: they are its only width evidence.
#[test]
fn unmeasurable_run_keeps_its_advances_when_its_accent_folds() {
    let mut span = merged_acute_ecole();
    span.char_widths.truncate(3);
    let mut spans = vec![span];

    PdfDocument::apply_combining_mark_composition(&mut spans, &HashMap::new());

    assert_eq!(spans[0].text, "\u{c9}cole");
    assert_eq!(spans[0].char_widths, [3.33, 6.67, 5.0]);
}

/// Letters that compose with each other (Hangul jamo) leave no advance per character, and
/// neither do advances out of step with the text.
#[test]
fn nfc_with_widths_returns_no_advances_it_cannot_assign() {
    assert_eq!(
        PdfDocument::nfc_with_widths("\u{1100}\u{1161}x", &[5.0, 5.0, 3.0]),
        ("\u{ac00}x".to_owned(), Vec::new())
    );
    assert_eq!(
        PdfDocument::nfc_with_widths("e\u{301}", &[5.0, 0.0, 9.0]),
        ("\u{e9}".to_owned(), Vec::new())
    );
}
