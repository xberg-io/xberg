//! The Form XObject `/BBox` clip (ISO 32000-1:2008 §8.10.1) judges turned text where it lies.
//!
//! The box of a turned run holds the run's own extents: the width is the advance along its baseline.
//! The clip once compared that box with the form's box on the page, so a turned line was judged at a
//! place where it is not: a line inside the box was dropped, and a line outside it could be kept.
//!
//! Every PDF here is built by hand.

use xberg_native_pdf::PdfDocument;

/// The form's box, in form space: room for a line of 30 Courier characters at 10 pt.
const FORM_BOX: &str = "[0 -3 200 10]";
/// The line the box holds. 24 characters, 144 pt at 10 pt Courier.
const INSIDE: &str = "footer line in the frame";

/// A page that places a form through `placement`. The form draws [`INSIDE`] at its origin and
/// `outside`, when given, at `outside_at` in form space.
fn pdf(placement: &str, outside: Option<(&str, f32, f32)>) -> Vec<u8> {
    let mut form = format!("BT /F1 10 Tf 0 0 Td ({INSIDE}) Tj ET\n");
    if let Some((text, x, y)) = outside {
        form.push_str(&format!("BT /F1 10 Tf {x} {y} Td ({text}) Tj ET\n"));
    }
    document(placement, &form)
}

/// A page that places a form through `placement`. The form draws [`INSIDE`] and one `Q` through the
/// text matrix `matrix`.
fn pdf_with_glyph(matrix: &str) -> Vec<u8> {
    let form = format!("BT /F1 10 Tf 0 0 Td ({INSIDE}) Tj ET\nBT /F1 10 Tf {matrix} Tm (Q) Tj ET\n");
    document("1 0 0 1 300 300", &form)
}

/// A one-page document whose form [`FORM_BOX`] draws `form` and is placed through `placement`.
fn document(placement: &str, form: &str) -> Vec<u8> {
    let page = format!("q {placement} cm /Fm0 Do Q\n");

    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> /XObject << /Fm0 6 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{page}\nendstream", page.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_string(),
        format!(
            "<< /Type /XObject /Subtype /Form /BBox {FORM_BOX} /Resources << /Font << /F1 5 0 R >> >> \
             /Length {} >>\nstream\n{form}\nendstream",
            form.len()
        ),
    ];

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
    buf
}

/// The non-space characters of the span layer and of the character layer.
fn layers(bytes: Vec<u8>) -> (String, String) {
    let document = PdfDocument::from_bytes(bytes).expect("parse");
    let spans = document
        .extract_spans(0)
        .expect("spans")
        .iter()
        .flat_map(|span| span.text.chars())
        .filter(|character| !character.is_whitespace())
        .collect();
    let characters = document
        .extract_chars(0)
        .expect("chars")
        .iter()
        .map(|character| character.char)
        .filter(|character| !character.is_whitespace())
        .collect();
    (spans, characters)
}

fn sorted(text: &str) -> Vec<char> {
    let mut characters: Vec<char> = text.chars().filter(|character| !character.is_whitespace()).collect();
    characters.sort_unstable();
    characters
}

/// Both layers hold the line inside the box, and nothing else.
fn assert_only_the_inside_line(bytes: Vec<u8>) {
    let (spans, characters) = layers(bytes);
    assert_eq!(sorted(&spans), sorted(INSIDE), "span layer: {spans:?}");
    assert_eq!(sorted(&characters), sorted(INSIDE), "character layer: {characters:?}");
}

#[test]
fn a_line_at_90_degrees_inside_the_box_is_kept() {
    assert_only_the_inside_line(pdf("0 1 -1 0 300 300", None));
}

#[test]
fn a_line_at_180_degrees_inside_the_box_is_kept() {
    assert_only_the_inside_line(pdf("-1 0 0 -1 400 400", None));
}

#[test]
fn a_line_at_270_degrees_inside_the_box_is_kept() {
    assert_only_the_inside_line(pdf("0 -1 1 0 300 500", None));
}

#[test]
fn a_slanted_line_inside_the_box_is_kept() {
    assert_only_the_inside_line(pdf("-0.70711 0.70711 -0.70711 -0.70711 400 300", None));
}

/// A mirrored line reads from right to left on the page, and its glyphs stand above the baseline.
#[test]
fn a_mirrored_line_inside_the_box_is_kept() {
    assert_only_the_inside_line(pdf("-1 0 0 1 400 400", None));
}

#[test]
fn an_upright_line_outside_the_box_is_dropped() {
    assert_only_the_inside_line(pdf("1 0 0 1 300 300", Some(("DRAFT COPY", 0.0, 300.0))));
}

/// The line stands 60 pt outside the box. Its width read as a page width puts its middle back inside.
#[test]
fn a_turned_line_outside_the_box_is_dropped() {
    let outside = "DRAFT COPY OF A PAGE";
    assert_only_the_inside_line(pdf("0 1 -1 0 300 300", Some((outside, 0.0, 60.0))));
    assert_only_the_inside_line(pdf("0 -1 1 0 300 500", Some((outside, 0.0, -60.0))));
}

/// The line stands just above the box. Each of its characters, read as an upright box, has its
/// middle inside.
#[test]
fn a_turned_line_just_outside_the_box_is_dropped() {
    assert_only_the_inside_line(pdf("0 1 -1 0 300 300", Some(("DRAFT COPY", 0.0, 12.0))));
}

#[test]
fn a_turned_line_far_from_the_box_is_dropped() {
    for placement in [
        "-1 0 0 -1 400 400",
        "-0.70711 0.70711 -0.70711 -0.70711 400 300",
        "-1 0 0 1 400 400",
    ] {
        assert_only_the_inside_line(pdf(placement, Some(("DRAFT COPY", 0.0, 100.0))));
    }
}

/// Each glyph below stands where the two layers once disagreed, a few tenths of a point from the
/// edge of the box. Both layers must give the same answer.
fn assert_glyph_in_both_layers(matrix: &str, kept: bool) {
    let (spans, characters) = layers(pdf_with_glyph(matrix));
    let expected = sorted(&format!("{INSIDE}{}", if kept { "Q" } else { "" }));
    assert_eq!(sorted(&spans), expected, "span layer, {matrix}: {spans:?}");
    assert_eq!(
        sorted(&characters),
        expected,
        "character layer, {matrix}: {characters:?}"
    );
}

/// A turn of 4 degrees reads as level.
#[test]
fn both_layers_read_a_turn_of_4_degrees_as_level() {
    assert_glyph_in_both_layers("0.997564 0.069756 -0.069756 0.997564 170 5.9", true);
    assert_glyph_in_both_layers("0.997564 0.069756 -0.069756 0.997564 170 6.1", false);
}

/// A turn of 88 degrees reads as a quarter turn.
#[test]
fn both_layers_read_a_turn_of_88_degrees_as_a_quarter_turn() {
    assert_glyph_in_both_layers("0.034899 0.999391 -0.999391 0.034899 170 7.9", true);
    assert_glyph_in_both_layers("0.034899 0.999391 -0.999391 0.034899 170 8.1", false);
}

/// A mirrored glyph that is level hangs below its baseline.
#[test]
fn both_layers_hang_a_level_mirrored_glyph_below_its_baseline() {
    assert_glyph_in_both_layers("1 0 0 -1 170 12", true);
    assert_glyph_in_both_layers("1 0 0 -1 170 0", false);
}

#[test]
fn both_layers_hang_a_nearly_level_mirrored_glyph_below_its_baseline() {
    assert_glyph_in_both_layers("0.998630 0.052336 0.052336 -0.998630 170 12", true);
    // Read as level, this glyph is a tenth of a point inside the box. Turned by its 3 degrees it is out.
    assert_glyph_in_both_layers("0.998630 0.052336 0.052336 -0.998630 170 15.9", true);
    assert_glyph_in_both_layers("0.998630 0.052336 0.052336 -0.998630 170 17", false);
}

/// A turn of 6 degrees stays a turn.
#[test]
fn both_layers_read_a_turn_of_6_degrees_as_a_turn() {
    assert_glyph_in_both_layers("0.994522 0.104528 -0.104528 0.994522 170 5.6", true);
    assert_glyph_in_both_layers("0.994522 0.104528 -0.104528 0.994522 170 5.9", false);
}

/// Both layers hold [`INSIDE`], shown by `show` in a form placed through `placement`.
///
/// A negative font size draws the glyphs back from their start and below their baseline, and negative
/// horizontal scaling turns the advance around. Each line below still lies inside the box.
fn assert_the_line_is_kept(placement: &str, show: &str) {
    assert_only_the_inside_line(document(placement, &format!("BT /F1 {show} ({INSIDE}) Tj ET\n")));
}

#[test]
fn a_negative_size_under_a_flipped_text_matrix_is_kept() {
    assert_the_line_is_kept("1 0 0 1 300 300", "-10 Tf -100 Tz 1 0 0 -1 0 0 Tm");
}

#[test]
fn a_negative_size_under_a_flipped_form_is_kept() {
    assert_the_line_is_kept("1 0 0 -1 300 300", "-10 Tf -100 Tz 0 5 Td");
}

#[test]
fn a_negative_size_at_90_degrees_is_kept() {
    assert_the_line_is_kept("0 1 -1 0 300 300", "-10 Tf 150 5 Td");
}

#[test]
fn a_negative_size_at_180_degrees_is_kept() {
    assert_the_line_is_kept("-1 0 0 -1 400 400", "-10 Tf 150 5 Td");
}

/// The line runs from the right edge of the box back to x 56, a point above the bottom of the box.
#[test]
fn a_negative_horizontal_scaling_at_90_degrees_is_kept() {
    assert_the_line_is_kept("0 1 -1 0 300 300", "10 Tf -100 Tz 200 1 Td");
}

/// The line stands 30 pt above the box.
#[test]
fn a_turned_line_with_a_negative_size_outside_the_box_is_dropped() {
    let form = format!("BT /F1 10 Tf 0 0 Td ({INSIDE}) Tj ET\nBT /F1 -10 Tf 150 40 Td (DRAFT COPY) Tj ET\n");
    assert_only_the_inside_line(document("0 1 -1 0 300 300", &form));
}
