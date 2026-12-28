use super::super::PdfDocument;
use super::common::*;

const LINE: &str = "The ferry leaves at noon and returns at dusk.";
const LINE_Y: f32 = 450.0;

/// The issue #5356 fixture: a form holds one Courier line; its `/BBox` ends at `edge`.
fn cut_line_pdf(edge: u32) -> Vec<u8> {
    let form = format!("BT /F1 10 Tf 100 50 Td ({LINE}) Tj ET");
    let page = "BT /F1 10 Tf 100 700 Td (Timetable) Tj ET q 1 0 0 1 0 400 cm /Fm0 Do Q";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 6 0 R >> /XObject << /Fm0 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{page}\nendstream", page.len()),
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [90 40 {edge} 65] \
             /Resources << /Font << /F1 6 0 R >> >> /Length {} >>\nstream\n{form}\nendstream",
            form.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_string(),
    ];
    pdf_from_objects(&objects)
}

fn line_spans(document: &PdfDocument, page: usize) -> Vec<crate::layout::TextSpan> {
    document
        .extract_spans(page)
        .expect("extract spans")
        .into_iter()
        .filter(|span| (span.bbox.y - LINE_Y).abs() < 1.0)
        .collect()
}

fn line_text_from_spans(document: &PdfDocument, page: usize) -> String {
    line_spans(document, page).into_iter().map(|span| span.text).collect()
}

fn line_text_from_chars(document: &PdfDocument, page: usize) -> String {
    document
        .extract_chars(page)
        .expect("extract chars")
        .into_iter()
        .filter(|character| (character.origin_y - LINE_Y).abs() < 1.0)
        .map(|character| character.char)
        .collect()
}

#[test]
fn form_bbox_cuts_a_line_at_the_box_by_glyph() {
    for (edge, expected) in [(200, "The ferry leaves"), (298, "The ferry leaves at noon and retu")] {
        let document = PdfDocument::from_bytes(cut_line_pdf(edge)).expect("open cut-line PDF");
        let spans = line_spans(&document, 0);
        let span_text: String = spans.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(span_text.trim_end(), expected, "span text at edge {edge}");
        assert_eq!(
            line_text_from_chars(&document, 0).trim_end(),
            expected,
            "chars at edge {edge}"
        );
        assert_eq!(
            line_text_from_spans(&document, 0),
            line_text_from_chars(&document, 0),
            "span and char layers agree at edge {edge}"
        );

        let line = spans.first().expect("kept form line");
        assert_eq!(line.bbox.x, 100.0, "clip keeps the first glyph origin at edge {edge}");
        let glyphs = line.text.chars().count();
        assert_eq!(line.char_widths.len(), glyphs, "widths stay in step at edge {edge}");
        let expected_width: f32 = line.char_widths.iter().sum();
        assert!(
            (line.bbox.width - expected_width).abs() < 0.01,
            "box width {} matches glyph widths {expected_width} at edge {edge}",
            line.bbox.width
        );
        assert!((line.bbox.width - glyphs as f32 * 6.0).abs() < 0.01);
        assert_eq!(line.font_size, 10.0);
        assert!(
            line.text.starts_with(expected),
            "text starts with expected at edge {edge}"
        );

        let text = document.extract_text(0).expect("extract page text");
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        assert_eq!(lines, vec!["Timetable", expected], "plain text at edge {edge}");
    }
}

fn cut_line_with_trailing_offset_pdf(bbox: &str, back: u32) -> Vec<u8> {
    let form = format!("BT /F2 10 Tf 100 50 Td [(The ferry leaves at noon.) {back}] TJ ET");
    let page = "BT /F2 10 Tf 100 700 Td (Timetable) Tj ET q 1 0 0 1 0 400 cm /Fm0 Do Q";
    build_pages_pdf(&[("[0 0 600 800]", page)], &[("Fm0", bbox, &form)], "", "")
}

#[test]
fn a_trailing_tj_offset_cuts_the_line_without_failing_or_keeping_the_removed_glyph() {
    for back in [20000, 11000] {
        let document = PdfDocument::from_bytes(cut_line_with_trailing_offset_pdf("[90 40 200 65]", back))
            .expect("open trailing-offset PDF");
        let text = document.extract_text(0).expect("extract page text");
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        assert_eq!(lines, vec!["Timetable", "The ferry leaves"], "offset {back}");
        assert_eq!(
            line_text_from_spans(&document, 0).trim_end(),
            "The ferry leaves",
            "offset {back}"
        );
        assert_eq!(
            line_text_from_chars(&document, 0).trim_end(),
            "The ferry leaves",
            "offset {back}"
        );
    }
}

fn cut_character_spaced_line_pdf(edge: u32) -> Vec<u8> {
    let form = "BT /F2 10 Tf 100 50 Td 3 Tc (01) Tj ET";
    let page = "BT /F2 10 Tf 100 700 Td (Timetable) Tj ET q 1 0 0 1 0 400 cm /Fm0 Do Q";
    build_pages_pdf(
        &[("[0 0 600 800]", page)],
        &[("Fm0", &format!("[90 40 {edge} 65]"), form)],
        "",
        "",
    )
}

#[test]
fn character_spacing_is_left_out_of_the_glyph_clip() {
    let cut = PdfDocument::from_bytes(cut_character_spaced_line_pdf(107)).expect("open spaced PDF");
    assert_eq!(line_text_from_spans(&cut, 0).trim_end(), "0");
    let whole = PdfDocument::from_bytes(cut_character_spaced_line_pdf(130)).expect("open spaced PDF");
    assert_eq!(line_text_from_spans(&whole, 0).trim_end(), "01");
}

#[test]
fn a_trailing_tj_offset_keeps_the_period_at_its_own_width_in_a_cut_line() {
    let document = PdfDocument::from_bytes(cut_line_with_trailing_offset_pdf("[240 40 300 65]", 20000))
        .expect("open trailing-offset PDF");
    let spans = line_spans(&document, 0);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].text, "n.");
    assert_eq!(spans[0].char_widths.len(), 2);
    assert!(spans[0].char_widths.iter().all(|width| (width - 6.0).abs() < 0.01));
    assert!((spans[0].bbox.width - 12.0).abs() < 0.01);
    assert_eq!(line_text_from_chars(&document, 0).trim_end(), "n.");
}

#[test]
fn a_trailing_tj_offset_keeps_a_line_that_its_box_holds_in_full() {
    let document = PdfDocument::from_bytes(cut_line_with_trailing_offset_pdf("[90 40 300 65]", 20000))
        .expect("open trailing-offset PDF");
    let text = document.extract_text(0).expect("extract page text");
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    assert_eq!(lines, vec!["Timetable", "The ferry leaves at noon."]);
    assert_eq!(
        line_text_from_spans(&document, 0).trim_end(),
        "The ferry leaves at noon."
    );
    assert_eq!(
        line_text_from_chars(&document, 0).trim_end(),
        "The ferry leaves at noon."
    );
}

fn vertical_form_pdf(turn: &str, whole: bool) -> Vec<u8> {
    let place = match turn {
        "0" => "1 0 0 1 100 300",
        "90" => "0 1 -1 0 400 100",
        "180" => "-1 0 0 -1 500 500",
        _ => "0 -1 1 0 100 500",
    };
    let bbox = if whole { "94 39 106 101" } else { "94 60 106 101" };
    let form = "BT /F2 10 Tf 100 100 Td <004100420043004400450046> Tj ET";
    let page = format!("BT /F1 10 Tf 100 700 Td (Timetable) Tj ET q {place} cm /Fm0 Do Q");
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap 1 begincodespacerange <0000> <FFFF> \
        endcodespacerange 1 beginbfrange <0041> <0046> <0041> endbfrange endcmap end end";
    let stream = |head: &str, body: &str| format!("<< {head} /Length {} >>\nstream\n{body}\nendstream", body.len());
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> /XObject << /Fm0 9 0 R >> >> >>"
            .to_string(),
        stream("", &page),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_string(),
        "<< /Type /Font /Subtype /Type0 /BaseFont /Courier /Encoding /Identity-V \
         /DescendantFonts [7 0 R] /ToUnicode 8 0 R >>"
            .to_string(),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Courier /DW 1000 \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>"
            .to_string(),
        stream("", cmap),
        stream(
            &format!("/Type /XObject /Subtype /Form /BBox [{bbox}] /Resources << /Font << /F2 6 0 R >> >>"),
            form,
        ),
    ];
    pdf_from_objects(&objects)
}

fn form_letters_pdf(kind: &str) -> Vec<u8> {
    let (bbox, form) = match kind {
        "level" => (
            "95 47 255 60",
            "BT /F1 10 Tf 1 0 0 1 100 50 Tm (The ferry leaves at noon.) Tj ET",
        ),
        "negative-size" => (
            "95 47 255 60",
            "BT /F1 -10 Tf -1 0 0 -1 100 50 Tm (The ferry leaves at noon.) Tj ET",
        ),
        _ => (
            "94 39 106 101",
            "BT /F2 10 Tf 100 100 Td <004100420043004400450046> Tj ET",
        ),
    };
    let page = "BT /F1 10 Tf 100 700 Td (Timetable) Tj ET q 1 0 0 1 100 300 cm /Fm0 Do Q";
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap 1 begincodespacerange <0000> <FFFF> \
        endcodespacerange 1 beginbfrange <0041> <0046> <0041> endbfrange endcmap end end";
    let stream = |head: &str, body: &str| format!("<< {head} /Length {} >>\nstream\n{body}\nendstream", body.len());
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> /XObject << /Fm0 9 0 R >> >> >>"
            .to_string(),
        stream("", page),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_string(),
        "<< /Type /Font /Subtype /Type0 /BaseFont /Courier /Encoding /Identity-V \
         /DescendantFonts [7 0 R] /ToUnicode 8 0 R >>"
            .to_string(),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Courier /DW 1000 \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>"
            .to_string(),
        stream("", cmap),
        stream(
            &format!("/Type /XObject /Subtype /Form /BBox [{bbox}] /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >>"),
            form,
        ),
    ];
    pdf_from_objects(&objects)
}

fn char_text(pdf: Vec<u8>) -> String {
    let document = PdfDocument::from_bytes(pdf).expect("open form letters PDF");
    document
        .extract_chars(0)
        .expect("extract characters")
        .into_iter()
        .map(|character| character.char)
        .collect()
}

#[test]
fn the_character_layer_keeps_lines_a_form_box_holds() {
    assert_eq!(
        char_text(form_letters_pdf("level")),
        "TimetableThe ferry leaves at noon."
    );
    assert_eq!(
        char_text(form_letters_pdf("negative-size")),
        "TimetableThe ferry leaves at noon."
    );
    assert_eq!(char_text(form_letters_pdf("vertical")), "TimetableABCDEF");
}

#[test]
fn turned_vertical_form_characters_all_survive() {
    for turn in ["0", "90", "180", "270"] {
        let chars = char_text(vertical_form_pdf(turn, true));
        for expected in "ABCDEF".chars() {
            assert!(
                chars.contains(expected),
                "turn {turn}: {expected} missing from {chars:?}"
            );
        }
    }
}

#[test]
fn vertical_lines_in_turned_forms_keep_the_boxed_letters() {
    for turn in ["0", "90", "180", "270"] {
        for (whole, expected) in [(true, "ABCDEF"), (false, "ABCD")] {
            let document = PdfDocument::from_bytes(vertical_form_pdf(turn, whole)).expect("open vertical form PDF");
            let text = document.extract_text(0).expect("extract page text");
            assert!(
                text.contains(expected),
                "turn {turn}, whole {whole}: expected {expected}, got {text:?}"
            );
        }
    }
}

fn cut_form_pages(first_stream: &str, second_stream: &str, outer_bbox: &str) -> Vec<u8> {
    let paint = format!("BT /F2 10 Tf 100 50 Td ({LINE}) Tj ET");
    let first = format!("q 1 0 0 1 0 400 cm {first_stream} Q");
    let second = format!("q 1 0 0 1 0 400 cm {second_stream} Q");
    build_pages_pdf(
        &[("[0 0 600 800]", first.as_str()), ("[0 0 600 800]", second.as_str())],
        &[("C", "[90 40 200 65]", &paint), ("Outer", outer_bbox, "/C Do\n")],
        "",
        "",
    )
}

#[test]
fn cached_cut_form_reuses_the_cut_line_on_another_page() {
    let pdf = cut_form_pages("/C Do\n", "/C Do\n", "[90 40 160 65]");
    let document = PdfDocument::from_bytes(pdf).expect("open shared cut-form PDF");
    assert_eq!(line_text_from_spans(&document, 0).trim_end(), "The ferry leaves");
    assert_eq!(document.xobject_spans_cache.lock().unwrap().len(), 1);
    document.clear_completed_span_caches();
    assert_eq!(line_text_from_spans(&document, 1).trim_end(), "The ferry leaves");
    assert_eq!(line_text_from_chars(&document, 1).trim_end(), "The ferry leaves");
    assert_eq!(document.xobject_spans_cache.lock().unwrap().len(), 1);
}

#[test]
fn cached_cut_form_can_be_cut_again_under_an_enclosing_form_box() {
    let pdf = cut_form_pages("/C Do\n", "/Outer Do\n", "[90 40 160 65]");
    let document = PdfDocument::from_bytes(pdf).expect("open nested cut-form PDF");
    assert_eq!(line_text_from_spans(&document, 0).trim_end(), "The ferry leaves");
    // The page-wide postprocess also reads the second page's form, so both C and Outer are cached. ~keep
    assert_eq!(document.xobject_spans_cache.lock().unwrap().len(), 2);
    document.clear_completed_span_caches();
    assert_eq!(line_text_from_spans(&document, 1).trim_end(), "The ferry");
    assert_eq!(line_text_from_chars(&document, 1).trim_end(), "The ferry");
    assert_eq!(document.xobject_spans_cache.lock().unwrap().len(), 2);
    let spans = line_spans(&document, 1);
    let line = spans.first().expect("kept nested form line");
    assert!((line.bbox.width - 10.0 * 6.0).abs() < 0.01, "nested cut width");
    assert_eq!(line.char_widths.len(), line.text.chars().count());
}
