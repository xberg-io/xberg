//! A page can draw the digits of a formula first, leave a gap for each decimal point, and draw the
//! points later in one string with wide character spacing. Each point belongs between its digits (#5105).

use xberg_native_pdf::document::PdfDocument;

/// A one-page document that shows `content` in Times-Roman.
fn extract(content: &[u8]) -> String {
    extract_in(content, b"/WinAnsiEncoding")
}

/// A one-page document that shows `content` in Times-Roman with `encoding`.
fn extract_in(content: &[u8], encoding: &[u8]) -> String {
    extract_on(content, encoding, "0 0 612 792")
}

/// The same, on a page of the given `/MediaBox`.
fn extract_on(content: &[u8], encoding: &[u8], media_box: &str) -> String {
    let page = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [{media_box}] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
    );
    let font = [
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding ".as_slice(),
        encoding,
        b" >>",
    ]
    .concat();
    let objects: [&[u8]; 5] = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        page.as_bytes(),
        &[
            format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(),
            content,
            b"\nendstream",
        ]
        .concat(),
        &font,
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        pdf.extend_from_slice(object);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let start = pdf.len();
    pdf.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n").as_bytes());
    PdfDocument::from_bytes(pdf)
        .expect("open fixture")
        .extract_text(0)
        .expect("extract_text")
}

/// The text of two pages that paint one Form XObject, which shows `content`. The second page reads
/// the Form from the span cache.
fn extract_from_a_shared_form(content: &[u8]) -> [String; 2] {
    extract_from_a_shared_form_in(content, "0 0 612 792")
}

/// The same, with the Form's `/BBox` given, which cuts what the Form shows.
fn extract_from_a_shared_form_in(content: &[u8], bbox: &str) -> [String; 2] {
    let form = [
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [{bbox}] \
             /Resources << /Font << /F1 7 0 R >> >> /Length {} >>\nstream\n",
            content.len()
        )
        .as_bytes(),
        content,
        b"\nendstream",
    ]
    .concat();
    let page: &[u8] = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R \
          /Resources << /XObject << /Fm0 6 0 R >> >> >>";
    let objects: [&[u8]; 7] = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        page,
        page,
        b"<< /Length 7 >>\nstream\n/Fm0 Do\nendstream",
        &form,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>",
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        pdf.extend_from_slice(object);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let start = pdf.len();
    pdf.extend_from_slice(b"xref\n0 8\n0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size 8 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n").as_bytes());
    let document = PdfDocument::from_bytes(pdf).expect("open fixture");
    [0, 1].map(|index| document.extract_text(index).expect("extract_text"))
}

/// The digits of "0.0044 + 0.018", with a gap where each point belongs.
const DIGITS: &str = "10 0 0 10 401.4062 395 Tm 0 Tc [(0) -250 (0044) -978.2 (0) -250 (018)] TJ \
                      10 0 0 10 431.03 395 Tm (+) Tj";
/// The two points and "Re" in one string with wide character spacing.
const POINTS: &str = "10 0 0 10 406.4062 395 Tm 3.4781 Tc [(..) 1846.9 (R) 3478.1 (e)] TJ 0 Tc";

fn formula(parts: &[&str]) -> String {
    let content = format!("BT /F1 1 Tf 10 0 0 10 378 395 Tm (D =) Tj {} ET", parts.join(" "));
    extract(content.as_bytes())
}

#[test]
fn points_drawn_after_their_digits_stand_between_them() {
    assert_eq!(formula(&[DIGITS, POINTS]).trim(), "D = 0.0044 + 0.018 Re");
}

#[test]
fn point_of_a_power_drawn_after_its_digits_stands_between_them() {
    let text = extract(
        b"BT /F1 1 Tf 7 0 0 7 478.0938 399.5 Tm 0.25 Tc [(01) 250 (5)] TJ \
          7 0 0 7 474.2812 399.5 Tm 0 Tc (\\226) Tj 7 0 0 7 481.5938 399.5 Tm (.) Tj ET",
    );
    assert_eq!(text.trim(), "\u{2013}0.15");
}

#[test]
fn points_drawn_late_by_a_plain_string_stand_between_their_digits() {
    let text = formula(&[DIGITS, "10 0 0 10 406.4062 395 Tm 3.4781 Tc (..) Tj 0 Tc"]);
    assert_eq!(text.trim(), "D = 0.0044 + 0.018");
}

#[test]
fn a_repeated_draw_of_the_points_is_cut_at_the_same_places() {
    assert_eq!(formula(&[DIGITS, POINTS, POINTS]), formula(&[DIGITS, POINTS]));
}

#[test]
fn a_wide_gap_with_nothing_inside_stays_as_drawn() {
    let text = extract(b"BT /F1 10 Tf 1 0 0 1 100 500 Tm [(Total) -1500 (15)] TJ 1 0 0 1 100 480 Tm (0044) Tj ET");
    assert_eq!(text.trim(), "Total 15\n\n0044");
}

#[test]
fn an_accent_drawn_over_a_letter_does_not_cut_the_word() {
    // "cafe" is 4.44 + 4.44 + 3.33 + 4.44 pt wide; the accent sits over the "e".
    let text = extract(
        b"BT /F1 10 Tf 1 0 0 1 100 500 Tm (cafe au lait) Tj ET BT /F1 10 Tf 1 0 0 1 112.76 500 Tm (\\264) Tj ET",
    );
    assert!(text.contains("au lait"), "{text:?}");
    assert!(text.contains("caf"), "{text:?}");
    assert!(!text.contains("caf e"), "{text:?}");
}

#[test]
fn an_underscore_on_the_baseline_under_a_word_does_not_cut_it() {
    let text = extract(b"BT /F1 10 Tf 1 0 0 1 100 500 Tm (Name) Tj ET BT /F1 10 Tf 1 0 0 1 101 500 Tm (_) Tj ET");
    assert!(text.contains("Name"), "{text:?}");
}

#[test]
fn a_raised_figure_in_a_gap_does_not_cut_the_line_below_it() {
    let text = extract(b"BT /F1 10 Tf 1 0 0 1 100 500 Tm 1.2 Tc (xy) Tj 0 Tc /F1 6 Tf 1 0 0 1 105.5 504 Tm (2) Tj ET");
    assert!(text.contains("xy"), "{text:?}");
}

#[test]
fn text_printed_twice_for_a_bold_look_reads_once() {
    let once = "BT /F1 10 Tf 1 0 0 1 100 500 Tm (Summary of results) Tj";
    let twice = format!("{once} ET BT /F1 10 Tf 1 0 0 1 100.3 500 Tm (Summary of results) Tj ET");
    assert_eq!(extract(twice.as_bytes()).trim(), "Summary of results");
}

#[test]
fn a_point_drawn_on_the_room_a_step_left_leaves_no_space() {
    let text =
        extract(b"BT /F1 1 Tf 10 0 0 10 401.4062 350 Tm [(0) -250 (0017)] TJ 10 0 0 10 406.4062 350 Tm (.) Tj ET");
    assert_eq!(text.trim(), "0.0017");
}

/// A point stands where a step left room after a colon. No number is near, so the space stays.
#[test]
fn a_point_after_a_word_keeps_the_step_s_space() {
    let text = extract(b"BT /F1 10 Tf 1 0 0 1 100 500 Tm [(Mail:) -250 (jo)] TJ 1 0 0 1 121.67 500 Tm (.) Tj ET");
    assert_eq!(text.trim(), "Mail: .jo");
}

/// The point opens the number that follows it, so it does not join the sign before the step.
#[test]
fn a_point_that_opens_a_number_keeps_the_step_s_space() {
    let text = extract(b"BT /F1 10 Tf 1 0 0 1 100 500 Tm [(p =) -250 (05)] TJ 1 0 0 1 113.14 500 Tm (.) Tj ET");
    assert_eq!(text.trim(), "p = .05");
}

/// The text before the step starts with a digit and ends in a letter, so no number stands before the point.
#[test]
fn a_point_after_a_run_that_ends_in_a_letter_keeps_the_step_s_space() {
    let text = extract(b"BT /F1 10 Tf 1 0 0 1 100 500 Tm [(2nd) -250 (5)] TJ 1 0 0 1 115 500 Tm (.) Tj ET");
    assert_eq!(text.trim(), "2nd .5");
}

/// A known limit: a space read from a positioning step is dropped only for text drawn after it, so a
/// point drawn before its digits keeps the space on one side.
#[test]
fn known_limit_a_point_drawn_before_its_digits_keeps_the_step_s_space() {
    let text =
        extract(b"BT /F1 1 Tf 10 0 0 10 406.4062 350 Tm (.) Tj 10 0 0 10 401.4062 350 Tm [(0) -250 (0017)] TJ ET");
    assert_eq!(text.trim(), "0. 0017");
}

#[test]
fn a_narrow_letter_of_another_label_drawn_over_a_word_does_not_cut_it() {
    let text = extract(b"BT /F1 10 Tf 1 0 0 1 100 500 Tm (Murder) Tj ET BT /F1 10 Tf 1 0 0 1 103 500 Tm (i) Tj ET");
    assert!(
        text.contains("urder") && text.contains('M') && !text.contains("M urder"),
        "{text:?}"
    );
}

#[test]
fn an_underlined_pair_of_words_keeps_its_space() {
    // The underscores start where the step between the words starts, and run under the second word.
    let text = extract(b"BT /F1 10 Tf 1 0 0 1 100 500 Tm [(ab) -600 (cd)] TJ 1 0 0 1 109.44 500 Tm (____) Tj ET");
    assert!(!text.contains("abcd") && !text.contains("ab_"), "{text:?}");
}

#[test]
fn a_label_over_a_letter_spaced_word_does_not_cut_it() {
    let plain = extract(b"BT /F1 10 Tf 1 0 0 1 100 500 Tm 3 Tc (TOTAL) Tj ET");
    let labelled = extract(
        b"BT /F1 10 Tf 1 0 0 1 100 500 Tm 3 Tc (TOTAL) Tj 0 Tc ET BT /F1 10 Tf 1 0 0 1 108 500 Tm (mean) Tj ET",
    );
    assert!(labelled.contains(plain.trim()), "{labelled:?} lost {plain:?}");
}

#[test]
fn a_cached_form_cuts_around_the_same_ink_as_its_first_read() {
    let content = format!("BT /F1 1 Tf 10 0 0 10 378 395 Tm (D =) Tj {DIGITS} {POINTS} ET");
    let [cold, warm] = extract_from_a_shared_form(content.as_bytes());
    assert_eq!(cold.trim(), "D = 0.0044 + 0.018 Re");
    assert_eq!(warm, cold);
}

#[test]
fn a_letter_of_other_text_in_the_character_spacing_does_not_cut_the_word() {
    let text = extract(
        b"BT /F1 10 Tf 1 0 0 1 100 500 Tm 3 Tc (Murder) Tj 0 Tc ET BT /F1 10 Tf 1 0 0 1 108.8 500 Tm (i) Tj ET",
    );
    assert!(text.starts_with("Murder"), "{text:?}");
}

#[test]
fn marks_drawn_in_the_spacing_of_other_marks_do_not_cut_them() {
    let text =
        extract(b"BT /F1 10 Tf 1 0 0 1 100 500 Tm 8 Tc (||) Tj 0 Tc ET BT /F1 10 Tf 1 0 0 1 104 500 Tm (|) Tj ET");
    assert!(text.contains("||"), "{text:?}");
}

/// `count` cells, each with "12" in character spacing. A point for each cell is drawn after the last
/// pair of digits, so that no point joins its digits in drawing order.
fn cells_with_a_late_point(count: usize, after: &str) -> String {
    let place = |cell: usize| (10 + 20 * (cell % 25), 20 + 7 * (cell / 25));
    let digits: String = (0..count)
        .map(|cell| {
            let (x, y) = place(cell);
            format!("1 0 0 1 {x} {y} Tm (12) Tj ")
        })
        .collect();
    let points: String = (0..count)
        .map(|cell| {
            let (x, y) = place(cell);
            format!("1 0 0 1 {}.6 {y} Tm (.) Tj ", x + 2)
        })
        .collect();
    extract(format!("BT /F1 5 Tf 1.5 Tc {digits}0 Tc {points}{after}ET").as_bytes())
}

#[test]
fn a_page_with_too_many_strings_to_cut_reads_as_without_the_cut() {
    let under = cells_with_a_late_point(1000, "");
    assert!(under.contains("1.2"), "{:?}", &under[..40]);
    let over = cells_with_a_late_point(1000 + 1, "");
    assert!(over.contains("12") && !over.contains("1.2"), "{:?}", &over[..40]);
}

/// A number written with a positioning step, and its point drawn later in that step. The string has
/// no character spacing, so it is not one of the strings to cut.
const STEPPED: &str = "/F1 10 Tf 1 0 0 1 100 500 Tm [(0) -250 (0044)] TJ 1 0 0 1 105 500 Tm (.) Tj ";

#[test]
fn a_page_with_too_many_strings_to_cut_keeps_the_space_a_late_point_fills() {
    let under = cells_with_a_late_point(1000, STEPPED);
    assert!(under.contains("0.0044"), "{:?}", under.lines().next());
    let over = cells_with_a_late_point(1000 + 1, STEPPED);
    assert!(
        over.contains("0 .0044") && !over.contains("0.0044"),
        "{:?}",
        over.lines().next()
    );
}

#[test]
fn a_point_over_a_digit_whose_spacing_a_tj_offset_takes_back_does_not_cut_it() {
    for offset in ["1000", "500", "500 500"] {
        let content =
            format!("BT /F1 10 Tf 10 Tc 1 0 0 1 100 500 Tm [(1) {offset} (2)] TJ 0 Tc 1 0 0 1 102 500 Tm (.) Tj ET");
        assert_eq!(extract(content.as_bytes()).trim(), "12.", "offset {offset}");
    }
}

#[test]
fn a_point_over_a_digit_drawn_before_a_wider_tm_does_not_cut_it() {
    let text = extract(
        b"BT /F1 10 Tf 1 Tc 1 0 0 1 100 500 Tm (12) Tj 10 0 0 1 112 500 Tm (A) Tj ET \
          BT /F1 10 Tf 0 Tc 1 0 0 1 103 500 Tm (.) Tj ET",
    );
    assert_eq!(text.trim(), "12A\n.");
}

#[test]
fn a_point_over_a_digit_drawn_back_by_a_tm_does_not_cut_it() {
    let text = extract(
        b"BT /F1 10 Tf 10 Tc 1 0 0 1 100 500 Tm (1) Tj 1 0 0 1 105 500 Tm (2) Tj ET \
          BT /F1 10 Tf 0 Tc 1 0 0 1 107 500 Tm (.) Tj ET",
    );
    assert_eq!(text.trim(), "12.");
}

#[test]
fn a_baseline_with_right_to_left_letters_is_not_cut() {
    // Codes 129 to 132 are the Hebrew letters alef to dalet.
    let hebrew = b"<< /BaseEncoding /WinAnsiEncoding /Differences [129 /uni05D0 /uni05D1 /uni05D2 /uni05D3] >>";
    let content = format!(
        "BT /F1 1 Tf 10 0 0 10 378 395 Tm (D =) Tj {DIGITS} {POINTS} \
         10 0 0 10 500 395 Tm (\\201\\202\\203) Tj ET"
    );
    let text = extract_in(content.as_bytes(), hebrew);
    assert!(text.contains("D = 0 .0044 + 0 018 .Re"), "{text:?}");
}

/// The `Tm` sets the pen back to the end of "1", so the digits after it stand left of where the
/// run's widths put them. The point is drawn over the last digit, in no free room.
#[test]
fn a_point_over_a_digit_that_follows_a_set_back_tm_does_not_cut_the_number() {
    for (digits, point, whole) in [("23", 121, "123 ."), ("234", 136, "1234 .")] {
        let content = format!(
            "BT /F1 10 Tf 10 Tc 1 0 0 1 100 500 Tm (1) Tj 1 0 0 1 105 500 Tm ({digits}) Tj ET \
             BT /F1 10 Tf 0 Tc 1 0 0 1 {point} 500 Tm (.) Tj ET"
        );
        assert_eq!(extract(content.as_bytes()).trim(), whole, "digits {digits}");
    }
}

/// The `Tm` sets the pen back by one glyph step, so "3" is drawn at the origin of "2" and the room
/// after it has the places that the widths give to an earlier pair.
#[test]
fn a_tm_set_back_by_one_glyph_step_does_not_move_a_cut_to_an_earlier_glyph() {
    let content = b"BT /F1 10 Tf 10 Tc 1 0 0 1 100 500 Tm (12) Tj 1 0 0 1 115 500 Tm (34) Tj ET \
        BT /F1 10 Tf 0 Tc 1 0 0 1 123 500 Tm (.) Tj ET";
    assert_eq!(extract(content).trim(), "1234 .");
}

/// The Form's box cuts the "1", so "2" is the first glyph of what is left. The point is drawn over
/// the "2", whose spacing the `TJ` offset takes back.
#[test]
fn a_point_over_a_digit_of_a_form_cut_at_its_box_does_not_cut_the_number() {
    let content = b"BT /F1 10 Tf 10 Tc 1 0 0 1 100 500 Tm [(1) (2) 1000 (3)] TJ 0 Tc 1 0 0 1 117 500 Tm (.) Tj ET";
    let [cold, warm] = extract_from_a_shared_form_in(content, "110 490 300 520");
    assert_eq!(cold.trim(), "23.");
    assert_eq!(warm, cold);
}

/// The formula above a long baseline of `count` strings, each with a room that nothing fills. Each
/// room looks at every string of the baseline, so the comparisons grow with the square of `count`.
fn formula_above_a_long_baseline(count: usize) -> String {
    let mut content = format!("BT /F1 1 Tf 10 0 0 10 378 395 Tm (D =) Tj {DIGITS} {POINTS} ");
    for index in 0..count {
        content.push_str(&format!("4 0 0 4 {} 100 Tm [(0) -978.2 (0)] TJ ", 20 + 12 * index));
    }
    content.push_str("ET");
    extract_on(content.as_bytes(), b"/WinAnsiEncoding", "0 0 40000 792")
}

/// 3,300 strings take more than the 10,000,000 comparisons that one call may make, and 100 do not.
#[test]
fn a_page_over_the_comparison_bound_keeps_its_text_as_drawn() {
    let under = formula_above_a_long_baseline(100);
    assert!(under.contains("D = 0.0044 + 0.018 Re"), "{:?}", under.lines().next());
    let over = formula_above_a_long_baseline(3300);
    assert!(!over.contains("0.0044"), "{:?}", over.lines().next());
    assert!(over.contains("0044"), "{:?}", over.lines().next());
}

/// The point of "1.2" in the room that the character spacing left after "1" at x 100, drawn last.
const LATE_POINT: &str = "BT /F1 10 Tf 0 Tc 0 Tw 10 Tz 1 0 0 1 105 500 Tm (.) Tj ET";

/// The word space after the number goes back by more than its advance, so the next word starts
/// 0.1 pt behind the digits. The drawn space is what keeps the two words apart.
#[test]
fn a_drawn_space_after_a_cut_number_keeps_the_next_word_apart() {
    for spacing in ["-2.4", "0", "3"] {
        let content = format!(
            "BT /F1 10 Tf 1 Tc {spacing} Tw 1 0 0 1 100 500 Tm (12 ) Tj ET \
             BT /F1 10 Tf 0 Tc 0 Tw 1 0 0 1 111.1 500 Tm (word) Tj ET {LATE_POINT}"
        );
        assert_eq!(extract(content.as_bytes()).trim(), "1.2 word", "word spacing {spacing}");
    }
}

#[test]
fn a_drawn_space_before_a_cut_number_keeps_the_word_before_it_apart() {
    let content = "BT /F1 10 Tf 1 0 0 1 81 500 Tm (word) Tj ET \
                   BT /F1 10 Tf 1 Tc -2.4 Tw 1 0 0 1 100 500 Tm ( 12) Tj ET \
                   BT /F1 10 Tf 0 Tc 0 Tw 10 Tz 1 0 0 1 106.1 500 Tm (.) Tj ET";
    assert_eq!(extract(content.as_bytes()).trim(), "word 1.2");
}

/// The control of the two tests above: the file draws no space, so nothing keeps the words apart.
#[test]
fn a_cut_number_with_no_drawn_space_joins_the_word_that_starts_behind_it() {
    let content = format!(
        "BT /F1 10 Tf 1 Tc 1 0 0 1 100 500 Tm (12) Tj ET \
         BT /F1 10 Tf 0 Tc 1 0 0 1 111.1 500 Tm (word) Tj ET {LATE_POINT}"
    );
    assert_eq!(extract(content.as_bytes()).trim(), "1.2word");
}
