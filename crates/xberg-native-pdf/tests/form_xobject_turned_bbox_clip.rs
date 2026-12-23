//! The Form XObject `/BBox` clip (ISO 32000-1:2008 §8.10.1) judges each glyph box where the page shows it.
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

// The names of the next tests state the reading that was reported. The clip no longer snaps an angle:
// it judges each glyph where its own matrix puts it.

/// Turned by 4 degrees, the middle of the glyph is 5.2 above its start, not 5.
#[test]
fn both_layers_read_a_turn_of_4_degrees_as_level() {
    assert_glyph_in_both_layers("0.997564 0.069756 -0.069756 0.997564 170 5.7", true);
    assert_glyph_in_both_layers("0.997564 0.069756 -0.069756 0.997564 170 5.9", false);
    assert_glyph_in_both_layers("0.997564 0.069756 -0.069756 0.997564 170 6.1", false);
}

/// Turned by 88 degrees, the middle of the glyph is 3.17 above its start, not 3.
#[test]
fn both_layers_read_a_turn_of_88_degrees_as_a_quarter_turn() {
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
fn both_layers_read_a_turn_of_6_degrees_as_a_turn() {
    assert_glyph_in_both_layers("0.994522 0.104528 -0.104528 0.994522 170 5.6", true);
    assert_glyph_in_both_layers("0.994522 0.104528 -0.104528 0.994522 170 5.9", false);
}

/// A form that covers most of the page keeps the text outside its box.
#[test]
fn a_form_that_wraps_the_page_keeps_its_text() {
    let wrapper = form([0.0, 0.0, 612.0, 600.0], "", "BT /F1 10 Tf 0 700 Td (body) Tj ET");
    let page = "q /Fm0 Do Q".to_string();
    assert_holds(&document(&[wrapper], &[(page, 4)]), 0, "body", "page wrapper");
}
