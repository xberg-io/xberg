//! A page can draw the digits of a formula first, leave a gap for each decimal point, and draw the
//! points later in one string with wide character spacing. Each point belongs between its digits (#5105).

use xberg_native_pdf::document::PdfDocument;

/// A one-page document that shows `content` in Times-Roman.
fn extract(content: &[u8]) -> String {
    let objects: [&[u8]; 5] = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
          /Resources << /Font << /F1 5 0 R >> >> >>",
        &[
            format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(),
            content,
            b"\nendstream",
        ]
        .concat(),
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
    let form = [
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 612 792] \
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
    // "+0.018Re" without the two spaces of the page is how main spaces a Form XObject: it prints
    // "+0" there for the bytes that give "+ 0" on the page. ~keep
    let content = format!("BT /F1 1 Tf 10 0 0 10 378 395 Tm (D =) Tj {DIGITS} {POINTS} ET");
    let [cold, warm] = extract_from_a_shared_form(content.as_bytes());
    assert_eq!(cold.trim(), "D = 0.0044 +0.018Re");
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
