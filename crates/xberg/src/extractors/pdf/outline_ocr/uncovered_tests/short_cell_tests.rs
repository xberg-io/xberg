use super::*;
use std::fmt::Write as _;

const LABEL: &str = "Zephyr bulletin";

fn short_cells_image(rows: usize, stagger: usize, pitch: usize) -> String {
    short_cells_image_with_columns(&vec![0b1111; rows], stagger, pitch)
}

fn short_cells_image_with_columns(columns: &[u8], stagger: usize, pitch: usize) -> String {
    short_cells_image_with_polarity(columns, stagger, pitch, false)
}

fn short_cells_image_with_polarity(columns: &[u8], stagger: usize, pitch: usize, light: bool) -> String {
    let (width, height) = (612usize, 792usize);
    let is_ink = |x: usize, y: usize| {
        let y = y.wrapping_sub(167);
        let x = x.wrapping_sub(105 + (y / pitch % 2) * stagger);
        if x >= 400 || y >= columns.len() * pitch || columns[y / pitch] & (1 << (x / 100)) == 0 {
            return false;
        }
        let (x, y) = (x % 100, y % pitch);
        if x >= 36 || y >= 10 {
            return false;
        }
        let glyph_x = x % 12;
        glyph_x < 8 && (glyph_x <= 1 || glyph_x >= 6 || y <= 1 || y >= 8)
    };
    let mut hex = String::new();
    for y in 0..height {
        for byte in 0..width.div_ceil(8) {
            let ink = (0..8).fold(0u8, |bits, bit| {
                bits << 1 | u8::from(is_ink(byte * 8 + bit, y) == light)
            });
            write!(hex, "{ink:02x}").unwrap();
        }
    }
    format!(
        "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /ASCIIHexDecode /Length {} >>\nstream\n{hex}>\nendstream",
        hex.len() + 1
    )
}

fn page_with_short_cells(image: String, label_y: u32) -> PdfDocument {
    let content = "q 612 0 0 792 0 0 cm /Im0 Do Q\n".to_string() + &text_at(label_y, LABEL);
    page_with_xobjects("0 0 612 792", &content, &[("Im0", image)])
}

fn measure_dark_short_cell_ink(doc: &PdfDocument) -> uncovered::Uncovered {
    let polarities = uncovered::measure(doc, 0, usize::MAX, true).expect("render the short-cell fixture");
    assert!(!sends(polarities, 0), "the fixture must exercise short-cell evidence");
    polarities[0]
}

#[test]
fn repeated_short_cell_rows_add_the_scanned_page_beside_native_text() {
    let image = short_cells_image(8, 0, 36);
    for (label_y, margin_only) in [(750, true), (255, false)] {
        let doc = page_with_short_cells(image.clone(), label_y);
        let ink = measure_dark_short_cell_ink(&doc);
        assert_eq!(ink.marks, 8 * 4 * 3);
        assert_eq!(ink.short_cell_marks, ink.marks);
        assert_eq!(
            ink.text_rows, 0,
            "wide table gutters make each short cell a distinct group"
        );

        let pages = pages_of(&doc, LABEL);
        assert_eq!(pages.uncovered, [1], "the aligned short groups prove a missed table");
        if margin_only {
            assert_eq!(pages.margin_only, [1]);
            assert!(pages.sparse_body.is_empty());
        } else {
            assert_eq!(pages.sparse_body, [1]);
            assert!(pages.margin_only.is_empty());
        }
    }
}

#[test]
fn alternating_missing_cells_keep_the_scan_with_repeated_full_rows() {
    let columns = [0b1111, 0b1110, 0b1111, 0b1011, 0b1111, 0b1110, 0b1111, 0b1111];
    let doc = page_with_short_cells(short_cells_image_with_columns(&columns, 0, 36), 255);
    let ink = measure_dark_short_cell_ink(&doc);
    assert_eq!(ink.marks, 29 * 3);
    assert_eq!(ink.text_rows, 0);
    assert_eq!(
        ink.short_cell_marks, ink.marks,
        "full rows establish the fixed cell edges"
    );

    let pages = pages_of(&doc, LABEL);
    assert_eq!(pages.uncovered, [1]);
    assert_eq!(pages.sparse_body, [1]);
    assert!(pages.margin_only.is_empty());
}

#[test]
fn two_full_rows_cannot_certify_alternating_missing_cells() {
    let columns = [0b1111, 0b1110, 0b1011, 0b1110, 0b1111, 0b1110, 0b1011, 0b1110];
    let doc = page_with_short_cells(short_cells_image_with_columns(&columns, 0, 36), 255);
    let ink = measure_dark_short_cell_ink(&doc);
    assert_eq!(ink.marks, 26 * 3);
    assert_eq!(ink.text_rows, 0);
    assert_eq!(ink.short_cell_marks, 0);
    assert!(listed(&pages_of(&doc, LABEL)).is_empty());
}

#[test]
fn an_opaque_soft_mask_does_not_count_as_a_second_scanned_page_image() {
    let content = "q 612 0 0 792 0 0 cm /Im0 Do Q\n".to_string() + &text_at(750, LABEL);
    // The page builder assigns the scan to object 6 and its soft mask to object 7. ~keep
    let image = short_cells_image(8, 0, 36).replacen("/ColorSpace", "/SMask 7 0 R /ColorSpace", 1);
    let samples = "ff".repeat(612 * 792);
    let mask = format!(
        "<< /Type /XObject /Subtype /Image /Width 612 /Height 792 /ColorSpace /DeviceGray \
         /BitsPerComponent 8 /Filter /ASCIIHexDecode /Length {} >>\nstream\n{samples}>\nendstream",
        samples.len() + 1
    );
    let doc = page_with_xobjects("0 0 612 792", &content, &[("Im0", image), ("Opacity", mask)]);
    let handles = doc.page_image_handles(0).expect("list the painted image and its mask");
    assert_eq!(handles.len(), 2);
    assert_eq!(handles.iter().filter(|handle| handle.is_mask()).count(), 1);
    assert_eq!(handles.iter().filter(|handle| handle.is_soft_mask()).count(), 1);
    let ink = measure_dark_short_cell_ink(&doc);
    assert_eq!(ink.text_rows, 0);
    assert_eq!(ink.short_cell_marks, 8 * 4 * 3);
    assert_eq!(pages_of(&doc, LABEL).uncovered, [1]);
}

#[test]
fn one_row_of_short_groups_keeps_visible_native_text_without_ocr() {
    let doc = page_with_short_cells(short_cells_image(1, 0, 36), 750);
    let ink = measure_dark_short_cell_ink(&doc);
    assert_eq!(ink.marks, 4 * 3);
    assert_eq!(ink.text_rows, 0);
    assert!(listed(&pages_of(&doc, LABEL)).is_empty());
}

#[test]
fn staggered_short_groups_without_aligned_columns_keep_the_native_read() {
    let doc = page_with_short_cells(short_cells_image(8, 32, 36), 750);
    let ink = measure_dark_short_cell_ink(&doc);
    assert_eq!(ink.marks, 8 * 4 * 3);
    assert_eq!(ink.text_rows, 0);
    assert_eq!(ink.short_cell_marks, 0);
    assert!(listed(&pages_of(&doc, LABEL)).is_empty());
}

#[test]
fn distant_short_cell_bands_do_not_prove_one_scanned_table() {
    let doc = page_with_short_cells(short_cells_image(4, 0, 120), 750);
    let ink = measure_dark_short_cell_ink(&doc);
    assert_eq!(ink.marks, 4 * 4 * 3);
    assert_eq!(ink.text_rows, 0);
    assert!(
        listed(&pages_of(&doc, LABEL)).is_empty(),
        "vertical whitespace separates the groups into independent bands"
    );
}

fn short_vector_groups(top: i32) -> String {
    let mut artwork = text_at(750, LABEL);
    for row in 0..8 {
        for column in 0..4 {
            for glyph in 0..3 {
                artwork += &glyph_outline(105 + column * 100 + glyph * 12, top - row * 36);
            }
        }
    }
    artwork
}

#[test]
fn short_vector_groups_over_a_blank_full_page_image_do_not_prove_a_scan() {
    let artwork = short_vector_groups(600);
    assert!(
        listed(&pages_of(&page_with_content(&artwork), LABEL)).is_empty(),
        "the vector artwork does not reach the existing prose gate"
    );
    let content = "q 612 0 0 792 0 0 cm /Im0 Do Q\n".to_string() + &artwork;
    let doc = page_with_xobjects("0 0 612 792", &content, &[("Im0", short_cells_image(0, 0, 36))]);
    let ink = measure_dark_short_cell_ink(&doc);
    assert_eq!(ink.marks, 8 * 4 * 3);
    assert_eq!(ink.text_rows, 0);
    assert!(
        listed(&pages_of(&doc, LABEL)).is_empty(),
        "a blank image cannot prove ownership of vector groups"
    );
}

#[test]
fn short_vector_groups_over_a_fully_covered_scanned_table_do_not_prove_a_scan() {
    use xberg_native_pdf::rendering::render_image_paint_luminance;

    let content = "q 612 0 0 792 0 0 cm /Im0 Do Q\nq 1 g 0 0 612 792 re f Q\n".to_string() + &short_vector_groups(600);
    let doc = page_with_xobjects("0 0 612 792", &content, &[("Im0", short_cells_image(8, 0, 36))]);
    let handles = doc.page_image_handles(0).expect("list the scan paint");
    let [handle] = handles.as_slice() else {
        panic!("the page must have one image paint");
    };
    let image = handle
        .painted_object_reference()
        .expect("the scan is a painted XObject");
    let render = |include| {
        render_image_paint_luminance(&doc, 0, 100, usize::MAX, image, include).expect("render the controlled view")
    };
    let with_scan = render(None);
    let without_scan = render(Some(false));
    assert!(with_scan == without_scan, "the later fill hides every scan pixel");
    assert!(
        render(Some(true)).2.into_iter().any(|pixel| pixel < 128),
        "the source image itself contains dark ink"
    );
    let ink = measure_dark_short_cell_ink(&doc);
    assert_eq!(ink.text_rows, 0);
    assert_eq!(ink.short_cell_marks, 8 * 4 * 3);
    assert!(
        listed(&pages_of(&doc, LABEL)).is_empty(),
        "unrelated artwork does not make the hidden scan eligible"
    );
}

#[test]
fn three_visible_scan_rows_cannot_borrow_qualifying_vector_rows() {
    // The scan's top three rows stay visible. The vector grid sits below them, on the cover.
    let content = "q 612 0 0 792 0 0 cm /Im0 Do Q\nq 1 g 0 0 612 535 re f Q\n".to_string() + &short_vector_groups(395);
    let doc = page_with_xobjects("0 0 612 792", &content, &[("Im0", short_cells_image(8, 0, 36))]);
    let ink = measure_dark_short_cell_ink(&doc);
    assert_eq!(ink.text_rows, 0);
    assert_eq!(ink.short_cell_marks, 8 * 4 * 3);
    let handles = doc.page_image_handles(0).expect("list the scan paint");
    let image = handles[0]
        .painted_object_reference()
        .expect("the scan is a painted XObject");
    assert_eq!(
        uncovered::visible_short_cell_image_marks(&doc, 0, usize::MAX, image),
        Some(0)
    );
    assert!(listed(&pages_of(&doc, LABEL)).is_empty());
}

#[test]
fn reverse_polarity_short_cells_get_contrast_from_the_scan_background() {
    // The white glyph pixels match the paper in the omitted-image view.
    let image = short_cells_image_with_polarity(&[0b1111; 8], 0, 36, true);
    let doc = page_with_short_cells(image, 750);
    let polarities = uncovered::measure(&doc, 0, usize::MAX, true).expect("measure the light scan");
    assert_eq!(polarities[1].short_cell_marks, 8 * 4 * 3);
    assert!(!sends(polarities, 0), "the fixture must exercise short-cell evidence");
    let handles = doc.page_image_handles(0).expect("list the scan paint");
    let image = handles[0]
        .painted_object_reference()
        .expect("the scan is a painted XObject");
    assert_eq!(
        uncovered::visible_short_cell_image_marks(&doc, 0, usize::MAX, image),
        Some(8 * 4 * 3)
    );
    assert_eq!(pages_of(&doc, LABEL).uncovered, [1]);
}

#[test]
fn reverse_polarity_vector_groups_do_not_borrow_image_ownership() {
    let artwork = "0 g 0 0 612 792 re f 1 g
"
    .to_string()
        + &short_vector_groups(600);
    let vectors = page_with_content(&artwork);
    let polarities = uncovered::measure(&vectors, 0, usize::MAX, true).expect("measure the light vector groups");
    assert_eq!(polarities[1].short_cell_marks, 8 * 4 * 3);
    assert!(!sends(polarities, 0));
    assert!(listed(&pages_of(&vectors, LABEL)).is_empty());

    let image = short_cells_image_with_polarity(&[0b1111; 8], 0, 36, true);
    let cover = "q 612 0 0 792 0 0 cm /Im0 Do Q
"
    .to_string()
        + &artwork;
    let covered = page_with_xobjects("0 0 612 792", &cover, &[("Im0", image)]);
    let handles = covered.page_image_handles(0).expect("list the covered scan");
    let image = handles[0]
        .painted_object_reference()
        .expect("the scan is a painted XObject");
    assert_eq!(
        uncovered::visible_short_cell_image_marks(&covered, 0, usize::MAX, image),
        Some(0)
    );
    assert!(listed(&pages_of(&covered, LABEL)).is_empty());
}
