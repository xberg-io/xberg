//! The Form XObject `/BBox` clip (ISO 32000-1:2008 §8.10.1) judges text where the page shows it: a span by the
//! middle of its glyphs, a character by its own middle.
//!
//! The clip once read the box of a span or a character as a page rectangle. That box holds the run's own
//! extents, so a turned, flipped or mirrored line was judged at a place where it is not: a line inside the
//! form's box was dropped, and a line outside it could be kept.
//!
//! Every PDF here is built by hand. The tests read both layers: spans and characters.

use xberg_native_pdf::PdfDocument;

/// Twelve Courier characters; each one advances 0.6 of the size.
const LINE: &str = "KEEPKEEPKEEP";
/// Where the text matrix puts the line in form space.
const START: (f32, f32) = (100.0, 50.0);

/// The linear parts of the matrix that places the form on the page.
const PLACEMENTS: [(&str, [f32; 4]); 10] = [
    ("upright", [1.0, 0.0, 0.0, 1.0]),
    ("turned 90", [0.0, 1.0, -1.0, 0.0]),
    ("turned 180", [-1.0, 0.0, 0.0, -1.0]),
    ("turned 270", [0.0, -1.0, 1.0, 0.0]),
    ("mirrored", [-1.0, 0.0, 0.0, 1.0]),
    ("flipped", [1.0, 0.0, 0.0, -1.0]),
    ("swapped", [0.0, 1.0, 1.0, 0.0]),
    ("counter-swapped", [0.0, -1.0, -1.0, 0.0]),
    ("turned 30", [0.86603, 0.5, -0.5, 0.86603]),
    ("turned 6", [0.99452, 0.10453, -0.10453, 0.99452]),
];

/// The linear parts of the text matrix.
const TEXT_MATRICES: [(&str, [f32; 4]); 7] = [
    ("upright", [1.0, 0.0, 0.0, 1.0]),
    ("flipped", [1.0, 0.0, 0.0, -1.0]),
    ("mirrored", [-1.0, 0.0, 0.0, 1.0]),
    ("turned 90", [0.0, 1.0, -1.0, 0.0]),
    ("turned 180", [-1.0, 0.0, 0.0, -1.0]),
    ("turned 270", [0.0, -1.0, 1.0, 0.0]),
    ("slanted", [1.0, 0.0, 0.5, 1.0]),
];

/// How the content stream shows [`LINE`], and how many character widths the run covers.
const SHOWS: [(&str, &str, f32); 2] = [
    ("Tj", "(KEEPKEEPKEEP) Tj", 12.0),
    ("TJ with a word gap", "[(KEEPKE) -600 (EPKEEP)] TJ", 13.0),
];

/// The box, in form space, of the glyphs of a run of `widths` characters drawn from [`START`].
fn glyph_bounds(text_matrix: [f32; 4], size: f32, scaling: f32, widths: f32) -> [f32; 4] {
    let advance = widths * 0.6 * size * scaling / 100.0;
    let [a, b, c, d] = text_matrix;
    let corners = [(0.0, 0.0), (advance, 0.0), (0.0, size), (advance, size)]
        .map(|(x, y)| (START.0 + x * a + y * c, START.1 + x * b + y * d));
    let xs = corners.map(|corner| corner.0);
    let ys = corners.map(|corner| corner.1);
    [
        xs.into_iter().fold(f32::INFINITY, f32::min),
        ys.into_iter().fold(f32::INFINITY, f32::min),
        xs.into_iter().fold(f32::NEG_INFINITY, f32::max),
        ys.into_iter().fold(f32::NEG_INFINITY, f32::max),
    ]
}

/// A form XObject with the box `bbox`, its own font resources and the content `content`.
fn form(bbox: [f32; 4], resources: &str, content: &str) -> String {
    let [x0, y0, x1, y1] = bbox;
    format!(
        "<< /Type /XObject /Subtype /Form /BBox [{x0} {y0} {x1} {y1}] /Resources << /Font << /F1 3 0 R >> \
         {resources}>> /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    )
}

/// A document with one page for each of `pages`: a content stream that names its form `/Fm0`, and the
/// object number of that form. `forms` are the objects from number 4 up.
fn document(forms: &[String], pages: &[(String, usize)]) -> PdfDocument {
    document_in_font("", forms, pages)
}

/// [`document`] with `font` added to the dictionary of its Courier font.
fn document_in_font(font: &str, forms: &[String], pages: &[(String, usize)]) -> PdfDocument {
    let first_page = 4 + forms.len();
    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", first_page + 2 * i))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()),
        format!("<< /Type /Font /Subtype /Type1 /BaseFont /Courier {font}>>"),
    ];
    objects.extend_from_slice(forms);
    for (index, (content, form)) in pages.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
             /Resources << /Font << /F1 3 0 R >> /XObject << /Fm0 {form} 0 R >> >> >>",
            first_page + 2 * index + 1
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
    }

    let mut buf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(buf.len());
        buf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = buf.len();
    let size = objects.len() + 1;
    buf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        buf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    buf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    PdfDocument::from_bytes(buf).expect("parse")
}

fn sorted(characters: impl Iterator<Item = char>) -> String {
    let mut characters: Vec<char> = characters.filter(|c| !c.is_whitespace()).collect();
    characters.sort_unstable();
    characters.into_iter().collect()
}

/// The non-space characters of the span layer and of the character layer, each sorted.
fn layers(document: &PdfDocument, page: usize) -> (String, String) {
    let spans = document.extract_spans(page).expect("spans");
    let characters = document.extract_chars(page).expect("chars");
    (
        sorted(spans.iter().flat_map(|span| span.text.chars())),
        sorted(characters.iter().map(|character| character.char)),
    )
}

/// Both layers of page `page` hold the characters of `expected`, in any order.
fn assert_holds(document: &PdfDocument, page: usize, expected: &str, case: &str) {
    let expected = sorted(expected.chars());
    let (spans, characters) = layers(document, page);
    assert_eq!(spans, expected, "span layer, {case}");
    assert_eq!(characters, expected, "character layer, {case}");
}

/// Draw [`LINE`] in a form for every placement, text matrix, sign of the size and of the horizontal
/// scaling, and show operator, with the form's box `shift` away from the glyphs. Returns the cases whose
/// layers do not hold `expected`.
fn grid(shift: f32, expected: &str) -> Vec<String> {
    let mut failures = Vec::new();
    let expected = sorted(expected.chars());
    for (placement_name, [a, b, c, d]) in PLACEMENTS {
        let page = format!("q {a} {b} {c} {d} 300 400 cm /Fm0 Do Q");
        for (matrix_name, matrix) in TEXT_MATRICES {
            for (size, scaling) in [(10.0_f32, 100.0_f32), (10.0, -100.0), (-10.0, 100.0), (-10.0, -100.0)] {
                for (show_name, show, widths) in SHOWS {
                    let [x0, y0, x1, y1] = glyph_bounds(matrix, size, scaling, widths);
                    let [a, b, c, d] = matrix;
                    let content = format!(
                        "BT /F1 {size} Tf {scaling} Tz {a} {b} {c} {d} {} {} Tm {show} ET",
                        START.0, START.1
                    );
                    let form = form([x0 + shift, y0, x1 + shift, y1], "", &content);
                    let document = document(&[form], &[(page.clone(), 4)]);
                    let (spans, characters) = layers(&document, 0);
                    // With nothing to keep, a layer holds no space either.
                    let stray = expected.is_empty()
                        && !(document.extract_spans(0).expect("spans").is_empty()
                            && document.extract_chars(0).expect("chars").is_empty());
                    if spans != expected || characters != expected || stray {
                        failures.push(format!(
                            "placement {placement_name}, text {matrix_name}, size {size}, scaling {scaling}, \
                             {show_name}: spans {spans:?}, characters {characters:?}"
                        ));
                    }
                }
            }
        }
    }
    failures
}

#[test]
fn every_line_inside_the_box_is_kept() {
    let failures = grid(0.0, LINE);
    assert!(
        failures.is_empty(),
        "{} cases:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn every_line_outside_the_box_is_dropped() {
    let failures = grid(500.0, "");
    assert!(
        failures.is_empty(),
        "{} cases:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The line stands outside the box, close enough that its box read as a page rectangle has its middle
/// inside: a whole line for the span layer, and each character for the character layer.
#[test]
fn a_turned_line_just_outside_the_box_is_dropped() {
    for (outside, placement, y) in [
        ("DRAFT COPY OF A PAGE", "0 1 -1 0 300 300", 60),
        ("DRAFT COPY OF A PAGE", "0 -1 1 0 300 500", -60),
        ("DRAFT COPY", "0 1 -1 0 300 300", 12),
    ] {
        let content = format!("BT /F1 10 Tf 0 0 Td (inside) Tj ET BT /F1 10 Tf 0 {y} Td ({outside}) Tj ET");
        let page = format!("q {placement} cm /Fm0 Do Q");
        let document = document(&[form([0.0, -3.0, 200.0, 10.0], "", &content)], &[(page, 4)]);
        assert_holds(&document, 0, "inside", &format!("{outside} at {y} through {placement}"));
    }
}

/// Two forms: number 4 draws `hidden` high up in a large box, number 5 draws `shown` and then number 4
/// inside a box that does not reach `hidden`.
fn nested_forms() -> [String; 2] {
    [
        form([0.0, 0.0, 200.0, 200.0], "", "BT /F1 10 Tf 0 100 Td (hidden) Tj ET"),
        form(
            [0.0, 0.0, 200.0, 50.0],
            "/XObject << /Fm1 4 0 R >> ",
            "BT /F1 10 Tf 0 0 Td (shown) Tj ET /Fm1 Do",
        ),
    ]
}

fn placed(form: usize) -> (String, usize) {
    ("q 1 0 0 1 100 100 cm /Fm0 Do Q".to_string(), form)
}

#[test]
fn the_box_of_an_outer_form_clips_the_form_inside_it() {
    assert_holds(&document(&nested_forms(), &[placed(5)]), 0, "shown", "nested");
}

/// The box of a form clips nothing that the page draws after the form.
#[test]
fn the_box_of_a_form_does_not_clip_the_page_after_it() {
    let content = "q 1 0 0 1 100 100 cm /Fm0 Do Q BT /F1 10 Tf 300 700 Td (after) Tj ET";
    let page = (content.to_string(), 5);
    assert_holds(&document(&nested_forms(), &[page]), 0, "shownafter", "after the form");
}

/// A form whose box has no area keeps its text.
#[test]
fn a_form_with_an_empty_box_keeps_its_text() {
    let empty = form([10.0, 10.0, 10.0, 10.0], "", "BT /F1 10 Tf 0 100 Td (body) Tj ET");
    assert_holds(&document(&[empty], &[placed(4)]), 0, "body", "empty box");
}

/// A box whose place on the page is too large a number to calculate clips nothing. Each side is a finite
/// number in the file, and the scale of the page takes both past the largest one.
#[test]
fn a_form_whose_box_overflows_on_the_page_keeps_its_text() {
    let zeros = "0".repeat(38);
    let far = form([7.0, 40.0, 8.0, 60.0], "", "BT /F1 10 Tf 100 50 Td (body) Tj ET")
        .replace("[7 40 8 60]", &format!("[2{zeros}.0 40 3{zeros}.0 60]"));
    let page = ("q 2 0 0 2 0 0 cm /Fm0 Do Q".to_string(), 4);
    assert_holds(&document(&[far], &[page]), 0, "body", "a box past the largest number");
}

/// One form drawn at one place, alone on one page and inside a form with a small box on another. The
/// text read for one page must not serve the other.
#[test]
fn a_clipped_walk_of_a_form_is_not_reused_without_the_clip() {
    let clipped_first = document(&nested_forms(), &[placed(5), placed(4)]);
    assert_holds(&clipped_first, 0, "shown", "the outer form, read first");
    assert_holds(&clipped_first, 1, "hidden", "the inner form, read second");

    let alone_first = document(&nested_forms(), &[placed(4), placed(5)]);
    assert_holds(&alone_first, 0, "hidden", "the inner form, read first");
    assert_holds(&alone_first, 1, "shown", "the outer form, read second");
}

/// One glyph that stands for two letters is judged letter by letter: each takes its half of the advance.
#[test]
fn each_letter_of_a_ligature_is_judged_where_it_stands() {
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /T def /CMapType 2 def \
                1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <51> <00660069> endbfchar \
                endcmap end end";
    let cmap = format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len());
    // The glyph runs from 198.5 to 204.5 and the box ends at 200: the first letter is inside it.
    let content = "BT /F1 10 Tf 198.5 0 Td (Q) Tj ET";
    let forms = [cmap, form([0.0, -3.0, 200.0, 10.0], "", content)];
    let page = ("q 1 0 0 1 100 300 cm /Fm0 Do Q".to_string(), 5);
    let document = document_in_font("/ToUnicode 4 0 R ", &forms, &[page]);
    assert_eq!(layers(&document, 0).1, "f");
}

/// A line inside the box, and one `Q` through the text matrix `matrix`, a few tenths of a point from
/// the edge of the box. Both layers must give the same answer.
fn assert_glyph_in_both_layers(matrix: &str, kept: bool) {
    let line = "footer line in the frame";
    let content = format!("BT /F1 10 Tf 0 0 Td ({line}) Tj ET\nBT /F1 10 Tf {matrix} Tm (Q) Tj ET");
    let page = ("q 1 0 0 1 300 300 cm /Fm0 Do Q".to_string(), 4);
    let document = document(&[form([0.0, -3.0, 200.0, 10.0], "", &content)], &[page]);
    let expected = format!("{line}{}", if kept { "Q" } else { "" });
    assert_holds(&document, 0, &expected, matrix);
}

// The clip snaps no angle: it judges each glyph where its own matrix puts it.

/// Turned by 4 degrees, the middle of the glyph is 5.2 above its start, not 5.
#[test]
fn both_layers_judge_a_turn_of_4_degrees_where_it_stands() {
    assert_glyph_in_both_layers("0.997564 0.069756 -0.069756 0.997564 170 5.7", true);
    assert_glyph_in_both_layers("0.997564 0.069756 -0.069756 0.997564 170 5.9", false);
    assert_glyph_in_both_layers("0.997564 0.069756 -0.069756 0.997564 170 6.1", false);
}

/// Turned by 88 degrees, the middle of the glyph is 3.17 above its start, not 3.
#[test]
fn both_layers_judge_a_turn_of_88_degrees_where_it_stands() {
    assert_glyph_in_both_layers("0.034899 0.999391 -0.999391 0.034899 170 7.7", true);
    assert_glyph_in_both_layers("0.034899 0.999391 -0.999391 0.034899 170 7.9", false);
    assert_glyph_in_both_layers("0.034899 0.999391 -0.999391 0.034899 170 8.1", false);
}

/// A mirrored glyph that is level hangs below its baseline.
#[test]
fn both_layers_hang_a_level_mirrored_glyph_below_its_baseline() {
    assert_glyph_in_both_layers("1 0 0 -1 170 12", true);
    assert_glyph_in_both_layers("1 0 0 -1 170 0", false);
}

/// The middle of this glyph is 4.84 below its start.
#[test]
fn both_layers_hang_a_nearly_level_mirrored_glyph_below_its_baseline() {
    assert_glyph_in_both_layers("0.998630 0.052336 0.052336 -0.998630 170 12", true);
    assert_glyph_in_both_layers("0.998630 0.052336 0.052336 -0.998630 170 15.7", true);
    assert_glyph_in_both_layers("0.998630 0.052336 0.052336 -0.998630 170 15.9", false);
    assert_glyph_in_both_layers("0.998630 0.052336 0.052336 -0.998630 170 17", false);
}

#[test]
fn both_layers_judge_a_turn_of_6_degrees_where_it_stands() {
    assert_glyph_in_both_layers("0.994522 0.104528 -0.104528 0.994522 170 5.6", true);
    assert_glyph_in_both_layers("0.994522 0.104528 -0.104528 0.994522 170 5.9", false);
}

/// Every character of each layer, the spaces too, sorted.
fn with_spaces(document: &PdfDocument) -> (String, String) {
    let spans = document.extract_spans(0).expect("spans");
    let characters = document.extract_chars(0).expect("chars");
    let mut in_spans: Vec<char> = spans.iter().flat_map(|span| span.text.chars()).collect();
    let mut in_characters: Vec<char> = characters.iter().map(|character| character.char).collect();
    in_spans.sort_unstable();
    in_characters.sort_unstable();
    (in_spans.into_iter().collect(), in_characters.into_iter().collect())
}

/// The characters of both layers for two words with a `TJ` gap between them, shown by `text`, in a form
/// whose box ends at `right_edge`. The first word is bold and ends in a digit: the span layer then holds a
/// space only where the clip kept the space, and adds none of its own when it joins the two.
fn two_words(text: &str, right_edge: f32, placement: &str) -> (String, String) {
    let content = format!("BT {text} [(KE1) -600 (KE1)] TJ ET");
    let form = form([90.0, 40.0, right_edge, 52.0], "", &content);
    let page = (format!("q {placement} cm /Fm0 Do Q"), 4);
    with_spaces(&document_in_font("/BaseFont /Courier-Bold ", &[form], &[page]))
}

/// The word gap of a `TJ` array is a space in both layers, and the clip judges it in the middle of the gap,
/// here at 121. An edge at 118.5 lies
/// between the pen and that middle: both layers drop the space. The text matrix flips the line, so it hangs below y 50: in a turned form, the two matrices
/// give another place when they are taken in the wrong order.
#[test]
fn a_space_between_two_words_is_judged_where_it_stands() {
    let text = "/F1 10 Tf 1 0 0 -1 100 50 Tm";
    for placement in ["1 0 0 1 100 300", "0 1 -1 0 400 100", "-1 0 0 -1 500 500"] {
        assert_eq!(
            two_words(text, 121.0, placement),
            (" 1EK".into(), " 1EK".into()),
            "{placement}"
        );
        assert_eq!(
            two_words(text, 118.5, placement),
            ("1EK".into(), "1EK".into()),
            "{placement}"
        );
    }
}

/// A text matrix that scales the line scales the gap and its middle with it.
#[test]
fn a_space_under_a_scaled_text_matrix_is_judged_where_it_stands() {
    for text in ["/F1 100 Tf 0.1 0 0 -0.1 100 50 Tm", "/F1 1 Tf 10 0 0 -10 100 50 Tm"] {
        for placement in ["1 0 0 1 100 300", "0 1 -1 0 400 100"] {
            assert_eq!(
                two_words(text, 121.0, placement),
                (" 1EK".into(), " 1EK".into()),
                "{text}, {placement}"
            );
            assert_eq!(
                two_words(text, 118.5, placement),
                ("1EK".into(), "1EK".into()),
                "{text}, {placement}"
            );
        }
    }
}

/// A page matrix that scales the form scales the gap and its middle with it.
#[test]
fn a_space_under_a_scaled_page_matrix_is_judged_where_it_stands() {
    let text = "/F1 10 Tf 1 0 0 -1 100 50 Tm";
    for placement in ["3 0 0 3 10 100", "0 3 -3 0 400 100"] {
        assert_eq!(
            two_words(text, 121.0, placement),
            (" 1EK".into(), " 1EK".into()),
            "{placement}"
        );
        assert_eq!(
            two_words(text, 118.5, placement),
            ("1EK".into(), "1EK".into()),
            "{placement}"
        );
    }
}

/// A `TJ` lead at a pen set back into the drawn run: the space stands between the end of that run, at
/// 136, and the pen after the gap, at 144. The clip judges it there, at 140: an edge at 138 drops it.
#[test]
fn a_space_after_a_set_back_pen_is_judged_past_the_drawn_run() {
    let content = "BT /F1 10 Tf 100 50 Td (KE1KE1) Tj 1 0 0 1 124 50 Tm [-2000 (KE1)] TJ ET";
    for placement in ["1 0 0 1 100 300", "0 1 -1 0 400 100", "-1 0 0 -1 500 500"] {
        for (right_edge, expected) in [(141.0, " 11EEKK"), (138.0, "11EEKK")] {
            let form = form([90.0, 40.0, right_edge, 62.0], "", content);
            let page = (format!("q {placement} cm /Fm0 Do Q"), 4);
            let (spans, _) = with_spaces(&document_in_font("/BaseFont /Courier-Bold ", &[form], &[page]));
            assert_eq!(spans, expected, "{placement}, edge {right_edge}");
        }
    }
}

/// The characters of both layers for `content`, in a form with the box `bbox`.
fn shown(content: &str, bbox: [f32; 4], placement: &str) -> (String, String) {
    let form = form(bbox, "", content);
    let page = (format!("q {placement} cm /Fm0 Do Q"), 4);
    with_spaces(&document_in_font("/BaseFont /Courier ", &[form], &[page]))
}

/// A backward offset that ends a `TJ` array leaves the width of the word negative. The clip judges the word
/// by its glyphs: this one runs up from (100, 50) to (100, 68) in a turned text matrix.
#[test]
fn a_turned_word_before_a_backward_offset_is_judged_by_its_glyphs() {
    let content = "BT /F1 10 Tf 0 1 -1 0 100 50 Tm [(KE1) 6000] TJ ET";
    let word = |bbox| shown(content, bbox, "1 0 0 1 100 300");
    assert_eq!(word([85.0, 46.0, 105.0, 72.0]), ("1EK".into(), "1EK".into()));
    assert_eq!(word([85.0, 20.0, 105.0, 45.0]), (String::new(), String::new()));
}

/// A backward offset that starts a `TJ` array moves the pen before the first glyph: here from x 100 back to
/// x 40, so the word runs from x 40 to x 58. Both layers judge the word where its glyphs stand, not at the
/// start of the array.
#[test]
fn a_word_after_a_leading_backward_offset_is_judged_by_its_glyphs() {
    let content = "BT /F1 10 Tf 100 50 Td [6000 (KE1)] TJ ET";
    let word = |bbox| shown(content, bbox, "1 0 0 1 100 300");
    assert_eq!(word([35.0, 45.0, 62.0, 62.0]), ("1EK".into(), "1EK".into()));
    assert_eq!(word([95.0, 45.0, 122.0, 62.0]), (String::new(), String::new()));
}

/// The same for a level word that a page matrix turns. The reported box keeps the width with the offset.
#[test]
fn a_word_on_a_turned_page_before_a_backward_offset_is_judged_by_its_glyphs() {
    let content = "BT /F1 10 Tf 100 50 Td [(KE1) 6000] TJ ET";
    for placement in ["0 1 -1 0 400 100", "-1 0 0 -1 500 500"] {
        let word = |bbox| shown(content, bbox, placement);
        assert_eq!(
            word([96.0, 45.0, 122.0, 62.0]),
            ("1EK".into(), "1EK".into()),
            "{placement}"
        );
        assert_eq!(
            word([70.0, 45.0, 95.0, 62.0]),
            (String::new(), String::new()),
            "{placement}"
        );
    }
    let form = form([90.0, 40.0, 130.0, 62.0], "", content);
    let page = ("q 0 1 -1 0 400 100 cm /Fm0 Do Q".to_string(), 4);
    let spans = document_in_font("/BaseFont /Courier ", &[form], &[page])
        .extract_spans(0)
        .expect("spans");
    let widths: Vec<f32> = spans.iter().map(|span| span.bbox.width).collect();
    assert_eq!(widths, [-42.0]);
}

/// The same under `/ActualText`, where the replacement text takes its width from the `TJ` array.
#[test]
fn a_replaced_word_before_a_backward_offset_is_judged_by_its_glyphs() {
    for shows in ["[(abc) 6000] TJ", "(abc) Tj [6000] TJ", "[(abc) -6000] TJ"] {
        let content = format!("/Span << /ActualText (KE1) >> BDC BT /F1 10 Tf 0 1 -1 0 100 50 Tm {shows} ET EMC");
        let word = |bbox| shown(&content, bbox, "1 0 0 1 100 300");
        assert_eq!(word([85.0, 46.0, 105.0, 72.0]), ("1EK".into(), "1EK".into()), "{shows}");
        assert_eq!(
            word([85.0, 20.0, 105.0, 45.0]),
            (String::new(), String::new()),
            "{shows}"
        );
    }
}

/// The box cuts this line after its first word. The span layer judges a run by one centre, the middle of its
/// glyphs, so the run stays or goes whole: that middle is at x 160, past the edge at 140.2, and the word inside
/// the box goes with the run. A backward offset at the end changes nothing. The character layer judges each
/// character and keeps the word and the space after it.
#[test]
fn a_run_that_the_box_cuts_goes_whole_in_the_spans_with_or_without_a_backward_offset() {
    for shows in ["(ABCDEF GHIJKL MNOPQR) Tj", "[(ABCDEF GHIJKL MNOPQR) 8000] TJ"] {
        let content = format!("BT /F1 10 Tf 100 50 Td {shows} ET");
        assert_eq!(
            shown(&content, [70.0, 47.0, 140.2, 63.0], "1 0 0 1 100 400"),
            (String::new(), " ABCDEF".into()),
            "{shows}"
        );
    }
}

/// Only the offsets after the last glyph are left out: here the offset between the two words stays in the
/// run of 16 points, whose middle lies before the box.
#[test]
fn an_offset_between_glyphs_stays_in_the_run() {
    let content = "BT /F1 10 Tf 100 50 Td [(KE1) 2000 (KE1)] TJ ET";
    let (spans, _) = shown(content, [115.0, 45.0, 140.0, 62.0], "1 0 0 1 100 300");
    assert_eq!(spans, "");
}

/// In vertical writing the gap of a `TJ` array is along the line: here the offset moves the pen from
/// (100, 80) up to (100, 86), and the space stands in that gap, centred at y 83.
#[test]
fn a_space_in_a_vertical_line_is_judged_where_it_stands() {
    for placement in [
        "1 0 0 1 100 300",
        "0 1 -1 0 400 100",
        "-1 0 0 -1 500 500",
        "1 0 0 -1 100 500",
    ] {
        let content = "BT /F2 10 Tf 100 100 Td [<00410042> -600 <00430044>] TJ ET";
        assert_eq!(
            vertical_text([90.0, 40.0, 110.0, 83.0], placement, content),
            (" CD".into(), " CD".into()),
            "{placement}"
        );
    }
}

/// Horizontal scaling does not stretch a vertical line (ISO 32000-1 9.4.4): under `50 Tz` the offset still
/// moves the pen from (100, 80) up to (100, 86), and the space stands centred at y 83 in both layers. A box
/// that ends at y 81 drops it. With the scaling applied the pen would stop at y 83 and the space, centred at
/// y 81.5, would stay in the character layer only.
#[test]
fn a_space_in_a_vertical_line_ignores_horizontal_scaling() {
    let content = "BT /F2 10 Tf 50 Tz 100 100 Td [<00410042> -600 <00430044>] TJ ET";
    assert_eq!(
        vertical_text([90.0, 40.0, 110.0, 81.0], "1 0 0 1 100 300", content),
        ("CD".into(), "CD".into())
    );
}

/// The characters of both layers for six glyphs of a vertical-writing font, drawn down from the pen at
/// (100, 100) in a form with the box `bbox`, on a page that places the form with `placement`.
fn vertical_line(bbox: [f32; 4], placement: &str) -> (String, String) {
    let content = "BT /F2 10 Tf 100 100 Td <004100420043004400450046> Tj ET";
    vertical_text(bbox, placement, content)
}

/// The characters of both layers for `content` in a vertical-writing font, in a form with the box `bbox`.
fn vertical_text(bbox: [f32; 4], placement: &str, content: &str) -> (String, String) {
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap 1 begincodespacerange \
                <0000> <FFFF> endcodespacerange 1 beginbfrange <0041> <0046> <0041> endbfrange \
                endcmap end end";
    let [x0, y0, x1, y1] = bbox;
    let objects = [
        format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Courier /DW 1000 /CIDSystemInfo \
         << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>"
            .to_string(),
        "<< /Type /Font /Subtype /Type0 /BaseFont /Courier /Encoding /Identity-V /DescendantFonts [5 0 R] \
         /ToUnicode 4 0 R >>"
            .to_string(),
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [{x0} {y0} {x1} {y1}] /Resources << /Font << /F2 6 0 R >> >> \
             /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ),
    ];
    let page = (format!("q {placement} cm /Fm0 Do Q"), 7);
    with_spaces(&document(&objects, &[page]))
}

/// A vertical line runs down from the pen, centred on it: here from (100, 100) to (100, 40).
#[test]
fn a_vertical_line_is_judged_where_it_runs() {
    for placement in [
        "1 0 0 1 100 300",
        "0 1 -1 0 400 100",
        "-1 0 0 -1 500 500",
        "1 0 0 -1 100 500",
    ] {
        let (spans, characters) = vertical_line([90.0, 35.0, 110.0, 105.0], placement);
        assert_eq!(
            (spans.as_str(), characters.as_str()),
            ("ABCDEF", "ABCDEF"),
            "inside, {placement}"
        );
        // A box with no room above the pen or below the line: every character is judged inside its own place.
        let (spans, characters) = vertical_line([90.0, 39.0, 110.0, 101.0], placement);
        assert_eq!(
            (spans.as_str(), characters.as_str()),
            ("ABCDEF", "ABCDEF"),
            "tight, {placement}"
        );
        // A 4 pt window on the middle of one glyph holds that character only. The middles are at y 95 to 45.
        for (index, letter) in "ABCDEF".chars().enumerate() {
            let middle = 95.0 - 10.0 * index as f32;
            let (_, characters) = vertical_line([90.0, middle - 2.0, 110.0, middle + 2.0], placement);
            assert_eq!(characters, letter.to_string(), "window {letter}, {placement}");
        }
        // This box holds the place a level line of the same six glyphs would take.
        let (spans, characters) = vertical_line([60.0, 100.0, 80.0, 112.0], placement);
        assert_eq!((spans.as_str(), characters.as_str()), ("", ""), "outside, {placement}");
    }
}

/// A form that covers most of the page keeps the text outside its box.
#[test]
fn a_form_that_wraps_the_page_keeps_its_text() {
    let wrapper = form([0.0, 0.0, 612.0, 600.0], "", "BT /F1 10 Tf 0 700 Td (body) Tj ET");
    let page = "q /Fm0 Do Q".to_string();
    assert_holds(&document(&[wrapper], &[(page, 4)]), 0, "body", "page wrapper");
}

/// A vertical column that crosses the edge of a form's box: the span is judged by the middle of the column,
/// here (100, 70), and each character by its own middle.
#[test]
fn a_column_across_the_box_edge_is_judged_by_its_middle() {
    for placement in [
        "1 0 0 1 100 300",
        "0 1 -1 0 400 100",
        "-1 0 0 -1 500 500",
        "1 0 0 -1 100 500",
    ] {
        let (spans, characters) = vertical_line([90.0, 60.0, 110.0, 105.0], placement);
        assert_eq!(
            (spans.as_str(), characters.as_str()),
            ("ABCDEF", "ABCD"),
            "upper {placement}"
        );
        let (spans, characters) = vertical_line([90.0, 30.0, 110.0, 55.0], placement);
        assert_eq!((spans.as_str(), characters.as_str()), ("", "EF"), "lower {placement}");
    }
}
