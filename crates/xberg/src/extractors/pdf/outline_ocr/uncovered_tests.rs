use super::*;

fn page_with_content(content: &str) -> PdfDocument {
    page_with_media_box("0 0 612 792", content)
}

fn page_with_media_box(media_box: &str, content: &str) -> PdfDocument {
    page_with_xobjects(media_box, content, &[])
}

fn page_with_xobjects(media_box: &str, content: &str, xobjects: &[(&str, String)]) -> PdfDocument {
    page_with_rotation(media_box, content, xobjects, 0)
}

/// A page whose resources name each XObject of `xobjects`, as objects 6 and up, turned by `rotation`.
fn page_with_rotation(media_box: &str, content: &str, xobjects: &[(&str, String)], rotation: i32) -> PdfDocument {
    let names: Vec<_> = xobjects
        .iter()
        .enumerate()
        .map(|(index, (name, _))| format!("/{name} {} 0 R", 6 + index))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [{media_box}] /Rotate {rotation} /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> /XObject << {} >> >> >>",
            names.join(" ")
        ),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    objects.extend(xobjects.iter().map(|(_, body)| body.clone()));
    pdf_of_objects(&objects)
}

/// The document whose objects are `objects`, numbered from 1 in order, with the first as the catalog.
fn pdf_of_objects(objects: &[String]) -> PdfDocument {
    PdfDocument::from_bytes(bytes_of_objects(objects)).unwrap()
}

/// The file of the document that [`pdf_of_objects`] opens.
fn bytes_of_objects(objects: &[String]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

fn text_at(y: u32, text: &str) -> String {
    format!("BT /F1 10 Tf 72 {y} Td ({text}) Tj ET\n")
}

#[test]
fn text_inside_the_top_and_bottom_bands_is_not_body_text() {
    let page = page_with_content(&(text_at(750, "Running header") + &text_at(40, "Page 7")));
    assert_eq!(body_nonspace(&page, 0), Some(0));
}

#[test]
fn white_text_inside_a_band_is_body_text() {
    let page = page_with_content(&format!("1 g {}", text_at(760, "Whiteheading")));
    page.set_keep_white_text(true);
    assert_eq!(body_nonspace(&page, 0), Some("Whiteheading".len()));
}

#[test]
fn text_in_render_mode_3_inside_a_band_is_body_text() {
    let page = page_with_content(&format!("3 Tr {}", text_at(760, "Hiddenheading")));
    assert_eq!(body_nonspace(&page, 0), Some("Hiddenheading".len()));
}

#[test]
fn text_in_render_mode_7_inside_a_band_is_body_text() {
    let page = page_with_content(&format!("7 Tr {}", text_at(760, "Clippedheading")));
    assert_eq!(body_nonspace(&page, 0), Some("Clippedheading".len()));
}

#[test]
fn hidden_text_counts_beside_visible_margin_text() {
    let content = format!("{}3 Tr {}", text_at(780, "Visible"), text_at(30, "Hiddenfooter"));
    assert_eq!(
        body_nonspace(&page_with_content(&content), 0),
        Some("VisibleHiddenfooter".len())
    );
}

#[test]
fn hidden_margin_text_counts_beside_white_margin_text_the_read_drops() {
    // The read drops the white footer and keeps the render mode 3 one. Both hold 12 non-space
    // characters, so two reads under different white-text rules would count the same. ~keep
    let content = format!(
        "{}3 Tr {}0 Tr 1 g {}",
        text_at(780, "Visible"),
        text_at(30, "Hiddenfooter"),
        text_at(50, "Whitefooter1")
    );
    let page = page_with_content(&content);
    page.set_keep_white_text(false);
    let native = "VisibleHiddenfooter".len();

    let body = body_nonspace(&page, 0);

    assert_eq!(body, Some(native));
    assert_eq!(
        native_allowance(body, native),
        (native, false),
        "the page keeps the native-line check"
    );
}

#[test]
fn white_margin_text_the_read_drops_leaves_a_margin_only_page() {
    let page = page_with_content(&format!(
        "{}1 g {}",
        text_at(780, "Visible"),
        text_at(30, "Whitefooter1")
    ));
    page.set_keep_white_text(false);
    let body = body_nonspace(&page, 0);
    assert_eq!(body, Some(0));
    assert_eq!(native_allowance(body, "Visible".len()), (0, true));
}

#[test]
fn dark_text_inside_a_band_stays_margin_text() {
    let page = page_with_content(&format!("0.5 g {}", text_at(760, "Greyheading")));
    assert_eq!(body_nonspace(&page, 0), Some(0));
}

#[test]
fn text_between_the_bands_is_body_text() {
    let page = page_with_content(&(text_at(750, "Running header") + &text_at(400, "Body line")));
    assert_eq!(body_nonspace(&page, 0), Some("Bodyline".len()));
}

#[test]
fn text_just_inside_the_band_edge_is_body_text() {
    // The band starts at 712.8 pt on a 792 pt page; a line whose glyphs start below it is body text. ~keep
    let page = page_with_content(&text_at(700, "Almost header"));
    assert_eq!(body_nonspace(&page, 0), Some("Almostheader".len()));
    let page = page_with_content(&text_at(90, "Almost footer"));
    assert_eq!(body_nonspace(&page, 0), Some("Almostfooter".len()));
}

#[test]
fn artifact_text_between_the_bands_is_not_body_text() {
    let marked = format!(
        "/Artifact << /Type /Pagination >> BDC\n{}EMC\n",
        text_at(400, "Folio 12")
    );
    let page = page_with_content(&(marked + &text_at(300, "Real text")));
    assert_eq!(body_nonspace(&page, 0), Some("Realtext".len()));
}

#[test]
fn the_bands_follow_a_media_box_that_does_not_start_at_the_origin() {
    // The box spans y 200 to 992, so the bands are 200 to 279.2 and 912.8 to 992. ~keep
    let page = page_with_media_box(
        "0 200 612 992",
        &(text_at(960, "Running header") + &text_at(230, "Page 7")),
    );
    assert_eq!(body_nonspace(&page, 0), Some(0));
    let page = page_with_media_box(
        "0 200 612 992",
        &(text_at(960, "Running header") + &text_at(600, "Body line")),
    );
    assert_eq!(body_nonspace(&page, 0), Some("Bodyline".len()));
}

#[test]
fn a_page_with_margin_text_only_claims_no_native_allowance() {
    assert_eq!(native_allowance(Some(0), 14), (0, true));
    assert_eq!(native_allowance(Some(8), 14), (14, false));
    assert_eq!(native_allowance(None, 14), (14, false));
}

/// Three rows of 16 curved, glyph-sized outlines at the pitch of 10 pt text, under `header` in the
/// top margin, then `filler`.
fn outlined_rows_under(header: &str, filler: &str) -> PdfDocument {
    page_with_content(&(text_at(750, header) + &outlined_rows_ops() + filler))
}

fn glyph_outline(x: i32, y: i32) -> String {
    format!(
        "{x} {y} m {} {} {} {} {x} {} c h f\n",
        x + 8,
        y + 2,
        x + 8,
        y + 8,
        y + 10
    )
}

/// `rows` rows of `columns` outlines. `turned` draws each row as a column.
fn outlines(rows: i32, columns: i32, turned: bool) -> String {
    let mut content = String::new();
    for row in 0..rows {
        for column in 0..columns {
            let (x, y) = (72 + column * 12, 400 - row * 30);
            let (x, y) = if turned { (y, x) } else { (x, y) };
            content += &glyph_outline(x, y);
        }
    }
    content
}

fn outlined_rows_ops() -> String {
    outlines(3, 16, false)
}

fn form(content: &str) -> String {
    format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 612 792] /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    )
}

/// `rows` rows of 16 letters, each two crossing strokes.
fn stroked_letters(rows: i32) -> String {
    let mut content = String::new();
    for row in 0..rows {
        for letter in 0..16 {
            let (x, y) = (72 + letter * 12, 400 - row * 30);
            content += &format!(
                "{x} {y} m {} {} l S {x} {} m {} {y} l S\n",
                x + 8,
                y + 10,
                y + 10,
                x + 8
            );
        }
    }
    content
}

/// A page-sized gray image of hollow glyph boxes in three rows, coded in hex, `bits` to a sample.
fn hex_scan(bits: usize) -> String {
    let (width, height) = (612usize, 792usize);
    let ink = |x: usize, y: usize| {
        let (column, row) = (x.wrapping_sub(72), y.wrapping_sub(300));
        let inside = column < 240 && row < 80 && column % 12 < 7 && row % 30 < 9;
        inside && (column % 12 == 0 || column % 12 == 6 || row % 30 == 0 || row % 30 == 8)
    };
    let mut hex = String::new();
    for y in 0..height {
        if bits == 8 {
            (0..width).for_each(|x| hex += if ink(x, y) { "00" } else { "ff" });
        } else {
            for byte in 0..width.div_ceil(8) {
                let value = (0..8).fold(0u8, |value, bit| value << 1 | u8::from(!ink(byte * 8 + bit, y)));
                hex += &format!("{value:02x}");
            }
        }
    }
    format!(
        "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceGray \
         /BitsPerComponent {bits} /Filter /ASCIIHexDecode /Length {} >>\nstream\n{hex}>\nendstream",
        hex.len() + 1
    )
}

const SCAN: &[u8] = include_bytes!("../../../../tests/fixtures/ocr/raster_prose_stubs_2313.pdf");
const SCAN_TEXT: &str =
    "Minutes of the municipal library planning committee and public consultation working group Page 7";

/// The one-picture page of prose under its header and page number, with `extra` drawn after them.
fn scanned_page(extra: &str) -> PdfDocument {
    scanned_page_edited(|content| content, extra)
}

/// The page of [`scanned_page`] with its content stream changed by `edit`.
fn scanned_page_edited(edit: impl FnOnce(String) -> String, extra: &str) -> PdfDocument {
    let mut pdf = lopdf::Document::load_mem(SCAN).unwrap();
    let page = pdf.get_pages()[&1];
    let [stream] = <[_; 1]>::try_from(pdf.get_page_contents(page)).unwrap();
    let content = edit(String::from_utf8(pdf.get_page_content(page)).unwrap());
    pdf.get_object_mut(stream)
        .unwrap()
        .as_stream_mut()
        .unwrap()
        .set_plain_content(format!("{content}\n{extra}").into_bytes());
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    PdfDocument::from_bytes(bytes).unwrap()
}

fn pages_of(doc: &PdfDocument, text: &str) -> OutlinedPages {
    let config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Plain,
        ocr: Some(Default::default()),
        ..Default::default()
    };
    let boundaries = [PageBoundary {
        byte_start: 0,
        byte_end: text.len(),
        page_number: 1,
    }];
    candidates(doc, &config, text, &boundaries)
}

fn listed(pages: &OutlinedPages) -> Vec<u32> {
    let mut listed = pages.margin_only.clone();
    listed.extend(&pages.sparse_body);
    listed
}

/// Whether the page of `content`, whose native layer is `text`, goes to OCR.
fn is_sent(content: &str, text: &str) -> bool {
    !listed(&pages_of(&page_with_content(content), text)).is_empty()
}

fn under_header(content: &str) -> bool {
    is_sent(&(text_at(750, "Running header") + content), "Running header")
}

#[test]
fn a_scan_under_native_header_and_footer_is_sent_whatever_its_encoding() {
    assert_eq!(listed(&pages_of(&scanned_page(""), SCAN_TEXT)), vec![1], "Flate gray");
    let content = format!(
        "q 612 0 0 792 0 0 cm /Im0 Do Q\n{}{}",
        text_at(760, "Running header"),
        text_at(20, "Page 7")
    );
    for bits in [8, 1] {
        let page = page_with_xobjects("0 0 612 792", &content, &[("Im0", hex_scan(bits))]);
        let pages = pages_of(&page, "Running header Page 7");
        assert_eq!(pages.margin_only, vec![1], "{bits} bits, coded in hex");
    }
}

#[test]
fn rows_of_glyph_outlines_and_stroked_letters_are_sent() {
    assert!(under_header(&outlined_rows_ops()), "filled outlines");
    assert!(under_header(&stroked_letters(3)), "stroked letters");
    let layered = format!("/OC << /Type /OCG /Name (Notes) >> BDC\n{}EMC\n", stroked_letters(3));
    assert!(under_header(&layered), "a layer that the page shows");
}

#[test]
fn outlined_text_in_a_form_is_sent() {
    let content = text_at(750, "Running header") + "/Fm0 Do\n";
    let page = page_with_xobjects("0 0 612 792", &content, &[("Fm0", form(&outlined_rows_ops()))]);
    assert_eq!(pages_of(&page, "Running header").margin_only, vec![1]);
}

#[test]
fn outlined_text_on_a_rotated_page_is_sent() {
    for (rotation, turned) in [(90, true), (180, false), (270, true)] {
        let content = text_at(750, "Running header") + &outlines(3, 16, turned);
        let page = page_with_rotation("0 0 612 792", &content, &[], rotation);
        assert_eq!(listed(&pages_of(&page, "Running header")), vec![1], "turned {rotation}");
    }
}

#[test]
fn light_text_on_a_dark_scan_is_sent() {
    let content = format!("0 g 0 0 612 792 re f 1 g\n{}", outlined_rows_ops());
    assert!(is_sent(&(content + "0.5 g " + &text_at(20, "Page 7")), "Page 7"));
}

#[test]
fn short_rows_add_weight_but_prove_no_text() {
    let labels = |rows: i32| {
        let mut content = String::new();
        for row in 0..rows {
            (0..3).for_each(|column| content += &glyph_outline(400 + column * 12, 700 - row * 30));
        }
        content
    };
    // Three rows of 6 are 18 marks, under the 48 that a text weighs. Ten rows of 3 add 30. ~keep
    assert!(!under_header(&outlines(3, 6, false)));
    assert!(under_header(&(outlines(3, 6, false) + &labels(10))));
    assert!(!under_header(&labels(16)), "short rows alone");
}

#[test]
fn two_rows_of_lettering_on_a_photo_are_not_sent() {
    let photo = "0.5 g 0 100 612 600 re f 0 g\n";
    assert!(!under_header(&format!("{photo}{}", outlines(2, 40, false))));
    assert!(under_header(&format!("{photo}{}", outlines(3, 40, false))));
}

#[test]
fn a_stamp_beside_a_short_letter_is_not_sent() {
    let body = "Please find the signed copy of the agreement enclosed with this letter for your records";
    let stamp = text_at(600, body) + &outlined_rows_ops();
    assert!(
        !is_sent(&stamp, body),
        "48 marks are less than twice the characters of the body"
    );
    assert!(is_sent(&(text_at(600, body) + &outlines(5, 40, false)), body));
}

#[test]
fn a_table_grid_dotted_leaders_and_filled_squares_are_not_text() {
    let mut grid = String::new();
    for line in 0..20 {
        grid += &format!("72 {0} m 540 {0} l S\n", 200 + line * 20);
        grid += &format!("{0} 200 m {0} 580 l S\n", 72 + line * 24);
    }
    let mut dots = String::from("[1 3] 0 d\n");
    (0..6).for_each(|row| dots += &format!("72 {0} m 540 {0} l S\n", 400 - row * 20));
    let mut squares = String::new();
    for row in 0..6 {
        (0..16).for_each(|column| squares += &format!("{} {} 8 8 re f\n", 72 + column * 12, 400 - row * 30));
    }
    for (kind, content) in [("grid", grid), ("leaders", dots), ("squares", squares)] {
        assert!(!under_header(&content), "{kind}");
    }
}

/// The ink that the check finds on the page of `content`.
fn ink_of(content: &str) -> uncovered::Uncovered {
    uncovered::measure(&page_with_content(content), 0, usize::MAX, u64::MAX, true).expect("the page renders")
}

/// Rows of stroked boxes, `width` by `height` points, with a gap of 4 points.
fn hollow_boxes(rows: u32, columns: u32, width: u32, height: u32) -> String {
    spaced_boxes(rows, columns, width, height, 4)
}

/// [`hollow_boxes`] with a gap of `gap` points.
fn spaced_boxes(rows: u32, columns: u32, width: u32, height: u32, gap: u32) -> String {
    let mut content = String::from("0.5 w\n");
    for row in 0..rows {
        (0..columns).for_each(|column| {
            let (x, y) = (20 + column * (width + gap), 100 + row * (height + 10));
            content += &format!("{x} {y} {width} {height} re S\n");
        });
    }
    content
}

#[test]
fn a_mark_is_a_glyph_only_at_the_height_of_a_glyph() {
    assert_eq!(ink_of(&hollow_boxes(4, 16, 8, 8)).marks, 64);
    assert_eq!(ink_of(&hollow_boxes(4, 12, 30, 30)).marks, 0, "taller than a glyph");
    // A box of 1 point with its stroke is 1.5 points: under the least height at every pixel alignment.
    // The gap of 2 points lets boxes of that size chain into rows. ~keep
    assert_eq!(ink_of(&spaced_boxes(4, 16, 1, 1, 2)).marks, 0, "smaller than a glyph");
}

#[test]
fn a_mark_much_wider_than_high_is_not_a_glyph() {
    assert_eq!(ink_of(&hollow_boxes(4, 6, 40, 10)).marks, 24);
    assert_eq!(ink_of(&hollow_boxes(4, 6, 75, 10)).marks, 0);
}

#[test]
fn light_ink_on_a_dark_ground_is_measured() {
    let found = ink_of(&format!("0 g 0 0 612 792 re f 1 g\n{}", outlined_rows_ops()));
    assert_eq!((found.text_rows, found.marks), (3, 48));
}

#[test]
fn slanted_straight_strokes_are_not_marks() {
    let mut hatching = String::from("1 w\n");
    for row in 0..4 {
        (0..16).for_each(|column| {
            let (x, y) = (72 + column * 12, 400 - row * 30);
            hatching += &format!("{x} {y} m {} {} l S\n", x + 8, y + 8);
        });
    }
    assert_eq!(ink_of(&hatching).marks, 0);
    assert_eq!(ink_of(&stroked_letters(3)).marks, 48, "crossed strokes are letters");
}

#[test]
fn a_chart_under_margin_text_is_not_sent() {
    // Thin rules, wide bars and glyph-sized markers on a slope: vector ink that is not text. ~keep
    let mut chart = String::new();
    for rule in 0..20 {
        let y = 200 + rule * 20;
        chart += &format!("72 {y} m 540 {y} l S\n");
    }
    for bar in 0..12 {
        chart += &format!("{} 200 30 {} re f\n", 80 + bar * 38, 40 + bar * 15);
    }
    (0..20).for_each(|marker| chart += &glyph_outline(80 + marker * 22, 150 + marker * 25));
    let content = text_at(780, "Quarterly report") + &chart + &text_at(20, "Page 1");
    assert!(!is_sent(&content, "Quarterly report Page 1"));
}

#[test]
fn rows_that_a_page_clip_hides_are_not_sent() {
    let clipped = |clip: &str| under_header(&format!("q {clip} n\n{}Q\n", outlined_rows_ops()));
    assert!(clipped("0 0 612 792 re W"));
    assert!(clipped("50 300 500 200 re W*"));
    assert!(!clipped("0 0 50 50 re W"));
    assert!(!clipped("0 360 612 100 re W"), "two rows remain");
}

#[test]
fn a_margin_only_page_with_sparse_ink_is_still_sent() {
    // Three rows are 48 marks, the least that counts as a text. The long header would need 2 marks
    // per header character if the page kept its native allowance. ~keep
    let header = "Annual Report of the Planning Committee, Summary Tables of the Quarter";
    let native = header.chars().filter(|c| !c.is_whitespace()).count();
    assert!(native * MIN_MARKS_PER_NATIVE_CHARACTER > MIN_UNCOVERED_MARKS);
    assert_eq!(pages_of(&outlined_rows_under(header, ""), header).margin_only, vec![1]);
}

#[test]
fn a_page_with_body_text_beside_outlines_is_a_sparse_body_page() {
    let content = text_at(600, "Body line") + &outlined_rows_ops();
    let pages = pages_of(&page_with_content(&content), "Body line");
    assert_eq!(pages.sparse_body, vec![1]);
    assert!(pages.margin_only.is_empty() && pages.hidden_layer.is_empty());
}

#[test]
fn a_page_of_body_text_alone_is_not_sent() {
    let body = "Sheet title of the drawing set number twelve";
    assert!(!is_sent(&text_at(600, body), body));
}

#[test]
fn a_picture_of_prose_with_painted_body_text_is_a_sparse_body_page() {
    let body = "BT /F1 12 Tf 72 400 Td (Body line of the page) Tj ET\n";
    let pages = pages_of(&scanned_page(body), "Body line of the page");
    assert!(pages.margin_only.is_empty());
    assert_eq!(pages.sparse_body, vec![1]);
}

#[test]
fn a_picture_of_prose_with_hidden_margin_text_is_sent() {
    for hide in ["1 g ", "3 Tr "] {
        let hidden = format!("BT /F1 12 Tf {hide}72 780 Td (Hidden heading) Tj ET\n");
        let pages = pages_of(&scanned_page(&hidden), "Hidden heading");
        assert_eq!(listed(&pages), vec![1], "text drawn with `{hide}`");
    }
}

#[test]
fn hidden_text_on_a_page_with_painted_text_keeps_the_native_line_check() {
    let hidden = "BT /F1 12 Tf 3 Tr 72 400 Td (Hidden body line of the page) Tj ET\n";
    let pages = pages_of(&scanned_page(hidden), "Hidden body line of the page");
    assert!(pages.margin_only.is_empty());
    assert_eq!(pages.sparse_body, vec![1]);
}

#[test]
fn a_picture_of_prose_whose_text_layer_paints_nothing_goes_to_the_probe_then_the_band_rule() {
    let hidden = |content: String| content.replace("BT /F1 12 Tf", "BT /F1 12 Tf 3 Tr");
    let pages = pages_of(&scanned_page_edited(hidden, ""), SCAN_TEXT);
    assert_eq!(pages.margin_only, vec![1], "{:?}", pages.sparse_body);
    assert_eq!(
        pages.hidden_layer,
        vec![1],
        "the hidden-layer probe judges the page first"
    );
    assert!(pages.sparse_body.is_empty());
}

fn nonspace_count(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

#[test]
fn a_layer_of_200_characters_is_sent_and_one_of_201_is_not() {
    for (total, expected) in [(200, vec![1]), (201, vec![])] {
        let header = "x".repeat(60);
        let lines: Vec<String> = [60, 60, 60, total - 180]
            .into_iter()
            .map(|part| header[..part].to_string())
            .collect();
        let text = lines.join("\n");
        assert_eq!(nonspace_count(&text), total);
        let ops: String = lines
            .iter()
            .zip([780, 770, 760, 750])
            .map(|(line, y)| text_at(y, line))
            .collect();
        let page = page_with_content(&(ops + &outlined_rows_ops()));
        assert_eq!(
            listed(&pages_of(&page, &text)),
            expected,
            "a layer of {total} characters"
        );
    }
}

#[test]
fn a_page_with_no_text_layer_is_left_to_the_empty_page_route() {
    assert!(listed(&pages_of(&page_with_content(&outlined_rows_ops()), "")).is_empty());
}

#[test]
fn every_scan_of_a_long_document_is_sent() {
    let mut pdf = lopdf::Document::load_mem(SCAN).unwrap();
    let scan = pdf.get_pages()[&1];
    let page = pdf.get_object(scan).unwrap().as_dict().unwrap().clone();
    let parent = page.get(b"Parent").unwrap().as_reference().unwrap();
    let mut kids = vec![lopdf::Object::Reference(scan)];
    (1..12).for_each(|_| kids.push(lopdf::Object::Reference(pdf.add_object(page.clone()))));
    let pages = pdf.get_object_mut(parent).unwrap().as_dict_mut().unwrap();
    pages.set("Count", 12);
    pages.set("Kids", lopdf::Object::Array(kids));
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    let doc = PdfDocument::from_bytes(bytes).unwrap();
    let text = [SCAN_TEXT; 12].join("\n");
    let boundaries: Vec<PageBoundary> = (0..12)
        .map(|page| PageBoundary {
            byte_start: page * (SCAN_TEXT.len() + 1),
            byte_end: page * (SCAN_TEXT.len() + 1) + SCAN_TEXT.len(),
            page_number: page as u32 + 1,
        })
        .collect();
    let pages = candidates(&doc, &ocr_config(), &text, &boundaries);
    assert_eq!(listed(&pages), (1..=12).collect::<Vec<u32>>());
}

fn with_block(edit: impl FnOnce(&mut ExtractionConfig)) -> bool {
    let mut config = ocr_config();
    edit(&mut config);
    requested(&config)
}

#[test]
fn the_search_stops_at_each_refusal_of_the_automatic_route() {
    assert!(with_block(|_| {}));
    assert!(!with_block(|config| config.ocr_near_empty_fallback = Some(false)));
    assert!(!with_block(|config| config.ocr_mode = crate::OcrMode::Force));
    assert!(!with_block(
        |config| config.ocr_mode = crate::OcrMode::ForcePages { pages: vec![1] }
    ));
    assert!(!with_block(|config| config.ocr_mode = crate::OcrMode::Disabled));
    assert!(!with_block(
        |config| config.ocr_mode = crate::OcrMode::ScannedPages { min_confidence: 0.5 }
    ));
}

#[test]
fn a_config_without_an_ocr_block_needs_an_automatic_backend_for_the_search() {
    crate::plugins::ensure_ocr_backends_initialized();
    let without_block = ExtractionConfig::default();
    let with_block = ocr_config();
    assert!(crate::plugins::registry::automatic_ocr_backend_is_registered());
    assert!(requested(&without_block), "an automatic backend is registered");

    crate::plugins::registry::without_test_ocr_backends(|| {
        assert!(!crate::plugins::registry::automatic_ocr_backend_is_registered());
        assert!(!requested(&without_block), "no OCR block and no automatic backend");
        assert!(requested(&with_block), "an OCR block names its own backend");
    });
}

#[test]
fn a_page_that_paints_no_text_is_found_whatever_text_it_holds_that_does_not_paint() {
    let paints_nothing =
        |content: &str| super::super::ocr::VisibleRasterProof::paints_no_text(&page_with_content(content), 0);
    assert!(paints_nothing("q Q"), "no text at all");
    assert!(paints_nothing("BT /F1 12 Tf 72 400 Td (   ) Tj ET\n"), "blank text");
    assert!(
        paints_nothing("BT /F1 12 Tf 3 Tr 72 400 Td (Hidden) Tj ET\n"),
        "render mode 3"
    );
    assert!(!paints_nothing("BT /F1 12 Tf 72 400 Td (Shown) Tj ET\n"));
    assert!(!super::super::ocr::VisibleRasterProof::paints_no_text(
        &scanned_page(""),
        0
    ));
    let unreadable = super::super::ocr::VisibleRasterProof::paints_no_text(&page_with_content("q Q"), 5);
    assert!(!unreadable, "a page that cannot be read counts as painting");
}

/// A document with one page for each of `contents`, all sharing one Helvetica font.
fn document_of_pages(contents: &[String]) -> PdfDocument {
    let kids: Vec<_> = (0..contents.len())
        .map(|page| format!("{} 0 R", 4 + 2 * page))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            contents.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    for (page, content) in contents.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
             /Resources << /Font << /F1 3 0 R >> >> >>",
            5 + 2 * page
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
    }
    pdf_of_objects(&objects)
}

const BODY_LINE: &str = "Body line";

/// The candidates of a document whose pages each hold the native text `BODY_LINE`.
fn candidates_of_pages(contents: &[String], config: &ExtractionConfig) -> OutlinedPages {
    let text = vec![BODY_LINE; contents.len()].join("\n");
    let boundaries: Vec<PageBoundary> = (0..contents.len())
        .map(|page| PageBoundary {
            byte_start: page * (BODY_LINE.len() + 1),
            byte_end: page * (BODY_LINE.len() + 1) + BODY_LINE.len(),
            page_number: page as u32 + 1,
        })
        .collect();
    candidates(&document_of_pages(contents), config, &text, &boundaries)
}

fn ocr_config() -> ExtractionConfig {
    ExtractionConfig {
        ocr: Some(Default::default()),
        ..Default::default()
    }
}

/// Body text above three outlined rows.
fn outlined_page() -> String {
    text_at(600, BODY_LINE) + &outlined_rows_ops()
}

#[test]
fn every_outlined_page_of_a_long_document_is_sent() {
    let pages = candidates_of_pages(&vec![outlined_page(); 40], &ocr_config());
    assert_eq!(pages.sparse_body, (1..=40).collect::<Vec<u32>>());
}

#[test]
fn a_page_that_is_not_sent_takes_no_rank() {
    let mut contents = vec![text_at(600, BODY_LINE); 40];
    contents.extend(vec![outlined_page(); 3]);
    let pages = candidates_of_pages(&contents, &ocr_config());
    assert_eq!(pages.sparse_body, vec![41, 42, 43]);
}

#[test]
fn a_cancelled_run_reads_no_page() {
    let token = crate::cancellation::CancellationToken::new();
    let config = ExtractionConfig {
        cancel_token: Some(token.clone()),
        ..ocr_config()
    };
    let contents = vec![outlined_page(); 3];
    assert_eq!(candidates_of_pages(&contents, &config).sparse_body, vec![1, 2, 3]);
    token.cancel();
    assert!(listed(&candidates_of_pages(&contents, &config)).is_empty());
}

/// The picture of [`hex_scan`] drawn over `share` of the width and of the height, with `extra` beside it.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn picture_over(share: f64, extra: &str) -> PdfDocument {
    let content = format!(
        "q {} 0 0 {} 0 0 cm /Im0 Do Q\n{extra}{}",
        612.0 * share,
        792.0 * share,
        text_at(750, "Running header")
    );
    page_with_xobjects("0 0 612 792", &content, &[("Im0", hex_scan(8))])
}

/// 0.90 of each side is 81 % of the page and 0.95 is 90 %: the picture OCR leaves out a picture from 85 %.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[test]
fn a_picture_of_a_part_of_the_page_counts_only_when_an_ocr_block_turns_the_picture_ocr_off() {
    let without_picture_ocr = ExtractionConfig {
        ocr_embedded_images: Some(false),
        ..ocr_config()
    };
    // Four pictures, one in each corner, cover the page together, and each one covers 49 % of it. ~keep
    let corners: String = [(0.0, 0.0), (183.6, 0.0), (0.0, 237.6), (183.6, 237.6)]
        .iter()
        .map(|(x, y)| format!("q 428.4 0 0 554.4 {x} {y} cm /Im0 Do Q\n"))
        .collect();
    let corners = page_with_xobjects("0 0 612 792", &corners, &[("Im0", hex_scan(8))]);
    for (name, config, part_counts) in [
        ("an OCR block", ocr_config(), false),
        ("an OCR block without picture OCR", without_picture_ocr, true),
        ("no OCR block", ExtractionConfig::default(), false),
    ] {
        let page_wide_only = only_page_wide_pictures_count(&config);
        let added = |page: &PdfDocument| added_page(page, 0, usize::MAX, 0, page_wide_only);
        assert_eq!(added(&picture_over(0.90, "")), part_counts, "{name}: a picture of 81 %");
        assert_eq!(added(&corners), part_counts, "{name}: four pictures of 49 %");
        assert!(added(&picture_over(0.95, "")), "{name}: a picture of 90 %");
        assert!(added(&page_with_content(&short_rows())), "{name}: drawn letters");
    }
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[test]
fn drawn_letters_beside_a_picture_that_is_read_still_count() {
    let page = picture_over(0.5, &hollow_boxes(6, 10, 8, 8));
    assert!(added_page(&page, 0, usize::MAX, 0, true));
}

/// Six rows of ten boxes: under the sixteen that the stroke check needs in a row, so only the measure
/// takes the page. ~keep
fn short_rows() -> String {
    hollow_boxes(6, 10, 8, 8)
}

#[test]
fn an_added_page_is_read_as_textless_only_when_it_paints_text() {
    for (mode, textless) in [("", vec![1]), ("3 Tr ", vec![])] {
        let header = format!("BT /F1 12 Tf {mode}72 750 Td (Running header) Tj ET\n0 Tr\n");
        let page = page_with_content(&(header + &short_rows()));
        let pages = pages_of(&page, "Running header");
        assert_eq!(pages.uncovered, vec![1], "the measure adds the page, `{mode}`");
        assert_eq!(pages.textless, textless, "`{mode}`");
    }
}

/// The pages that the measure adds to a CCITT scan under `max_iterations`, when each page has a short text.
fn uncovered_scan_pages(pdf: &[u8], page_count: usize, max_iterations: usize) -> Vec<u32> {
    let doc = PdfDocument::from_bytes(pdf.to_vec()).unwrap();
    let text = vec![BODY_LINE; page_count].join("\n");
    let boundaries: Vec<PageBoundary> = (0..page_count)
        .map(|page| PageBoundary {
            byte_start: page * (BODY_LINE.len() + 1),
            byte_end: page * (BODY_LINE.len() + 1) + BODY_LINE.len(),
            page_number: page as u32 + 1,
        })
        .collect();
    candidates(&doc, &config_with_iterations(max_iterations), &text, &boundaries).uncovered
}

fn config_with_iterations(max_iterations: usize) -> ExtractionConfig {
    ExtractionConfig {
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_iterations,
            ..Default::default()
        }),
        ..ocr_config()
    }
}

/// The picture costs 9.7 million units of work, and one iteration buys 16.
#[test]
fn a_scan_that_costs_more_than_the_work_limit_of_a_page_is_not_measured() {
    let scan = include_bytes!("../../../../tests/fixtures/ocr/hidden_layer_ccitt_2425/ccitt-partial.pdf");
    assert_eq!(uncovered_scan_pages(scan, 1, 700_000), vec![1]);
    assert_eq!(uncovered_scan_pages(scan, 1, 500_000), Vec::<u32>::new());
}

/// A page costs 27 million units and the limit buys 30 million for each page, six times for the document.
#[test]
fn the_measure_stops_at_the_work_limit_of_a_document() {
    let scan = include_bytes!("../../../../tests/fixtures/ocr/hidden_layer_ccitt_2694/seven-page-junk-layer.pdf");
    assert_eq!(uncovered_scan_pages(scan, 7, 1_875_000), (1..=6).collect::<Vec<u32>>());
    assert_eq!(uncovered_scan_pages(scan, 7, 10_000_000), (1..=7).collect::<Vec<u32>>());
}

/// The first six pages hold more text than the measure looks at. The hidden-layer probe pays for them.
#[test]
fn the_pages_before_a_measured_page_spend_the_work_limit_first() {
    let scan = include_bytes!("../../../../tests/fixtures/ocr/hidden_layer_ccitt_2694/seven-page-junk-layer.pdf");
    let doc = PdfDocument::from_bytes(scan.to_vec()).unwrap();
    let boundaries = [PageBoundary {
        byte_start: 0,
        byte_end: BODY_LINE.len(),
        page_number: 7,
    }];
    let added =
        |max_iterations| candidates(&doc, &config_with_iterations(max_iterations), BODY_LINE, &boundaries).uncovered;
    assert_eq!(added(1_875_000), Vec::<u32>::new());
    assert_eq!(added(10_000_000), vec![7]);
}

#[test]
fn the_measure_looks_at_no_more_pages_than_the_iteration_limit() {
    let page = text_at(600, BODY_LINE) + &short_rows();
    let added =
        |max_iterations| candidates_of_pages(&vec![page.clone(); 3], &config_with_iterations(max_iterations)).uncovered;
    assert_eq!(added(0), Vec::<u32>::new());
    assert_eq!(added(2), vec![1, 2]);
    assert_eq!(added(3), vec![1, 2, 3]);
}

fn stream(dictionary: &str, content: &str) -> String {
    format!(
        "<< {dictionary} /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    )
}

/// A page of marks that also draws a small picture in a place that the list of its pictures leaves out.
fn page_with_picture_in(place: &str, filter: &str, samples: &str) -> PdfDocument {
    let box_and_picture = "/BBox [0 0 60 30] /Resources << /XObject << /P 6 0 R >> >>";
    let form = format!("/Type /XObject /Subtype /Form /Group << /S /Transparency /CS /DeviceGray >> {box_and_picture}");
    let draw = "q 60 0 0 30 0 0 cm /P Do Q";
    let (page, resources, ops, drawn) = match place {
        "annotation" => (
            "/Annots [<< /Type /Annot /Subtype /Stamp /F 4 /Rect [500 10 560 40] /AP << /N 7 0 R >> >>]",
            "",
            "",
            stream(&form, draw),
        ),
        "pattern" => (
            "",
            "/Pattern << /T 7 0 R >>",
            "/Pattern cs /T scn 500 10 60 30 re f\n",
            stream(
                &format!("/PatternType 1 /PaintType 1 /TilingType 1 /XStep 60 /YStep 30 {box_and_picture}"),
                draw,
            ),
        ),
        "soft mask" => (
            "",
            "/ExtGState << /M << /SMask << /S /Luminosity /G 7 0 R >> >> >>",
            "q /M gs 0 g 500 10 60 30 re f Q\n",
            stream(&form, draw),
        ),
        "font" => (
            "",
            "",
            "BT /F3 20 Tf 500 10 Td (a) Tj ET\n",
            stream("", "1000 0 d0 1000 0 0 1000 0 0 cm /P Do"),
        ),
        _ => unreachable!("{place}"),
    };
    let content = text_at(600, BODY_LINE) + &short_rows() + ops;
    pdf_of_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R {page} \
             /Resources << /Font << /F1 5 0 R /F3 8 0 R >> {resources} >> >>"
        ),
        stream("", &content),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width 8 /Height 8 /BitsPerComponent 1 /ColorSpace /DeviceGray {filter}"
            ),
            samples,
        ),
        drawn,
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 97 \
         /LastChar 97 /Widths [1000] /Encoding << /Type /Encoding /Differences [97 /a] >> /CharProcs << /a 7 0 R >> \
         /Resources << /XObject << /P 6 0 R >> >> >>"
            .to_string(),
    ])
}

/// The work limit counts the CCITT pictures in the list, and the render would decode these too.
#[test]
fn a_page_with_a_ccitt_picture_that_is_not_in_the_list_is_not_measured() {
    // Eight white rows of eight pixels, and the end of the block. ~keep
    let ccitt = "/Filter [/ASCIIHexDecode /CCITTFaxDecode] /DecodeParms [null << /K -1 /Columns 8 /Rows 8 >>]";
    let places = ["annotation", "pattern", "soft mask", "font"];
    let measured = |filter: &str, samples: &str| {
        let boundaries = [PageBoundary {
            byte_start: 0,
            byte_end: BODY_LINE.len(),
            page_number: 1,
        }];
        let mut measured = places.to_vec();
        measured.retain(|place| {
            let doc = page_with_picture_in(place, filter, samples);
            candidates(&doc, &ocr_config(), BODY_LINE, &boundaries).uncovered == [1]
        });
        measured
    };
    assert_eq!(measured("/Filter /ASCIIHexDecode", "ffffffffffffffff>"), places);
    assert_eq!(measured(ccitt, "ff001001>"), Vec::<&str>::new());
}

const STAMP: &str = "/Annots [<< /Type /Annot /Subtype /Stamp /Rect [0 0 9 9] /AP << /N 5 0 R >> >>]";

/// The objects of a page with the entries `page` and the content `content`. `others` are the objects from 5 on.
fn page_and_objects(page: &str, content: &str, others: &[String]) -> Vec<String> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R {page} >>"),
        stream("", content),
    ];
    objects.extend_from_slice(others);
    objects
}

/// A small picture with the entries `entries`.
fn small_picture(entries: &str) -> String {
    let size = "/Type /XObject /Subtype /Image /Width 8 /Height 8 /BitsPerComponent 1 /ColorSpace /DeviceGray";
    stream(&format!("{size} {entries}"), "ff001001>")
}

/// Each case is one page, with a CCITT filter and with a plain one.
#[test]
fn the_search_for_unlisted_pictures_follows_each_way_to_draw_one() {
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 9 9]";
    let draws = "/Resources << /XObject << /P 6 0 R >> >>";
    let pattern = "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9";
    let stamp = |picture: &str, mask: &str| {
        let drawn = stream(&format!("{form} {draws}"), "/P Do");
        let objects = [drawn, small_picture(picture), small_picture(mask)];
        page_and_objects(STAMP, "", &objects)
    };
    let cases = |ccitt: &str| {
        let filter = format!("/Filter [/AHx {ccitt}]");
        let inline = format!("BI /W 8 /H 8 /BPC 1 /CS /G /F [/AHx {ccitt}] ID ff001001> EI");
        [
            ("a picture", stamp(&filter, "")),
            ("a mask", stamp("/Filter /AHx /Mask 7 0 R", &filter)),
            ("a soft mask", stamp("/Filter /AHx /SMask 7 0 R", &filter)),
            (
                "an inline picture",
                page_and_objects(STAMP, "", &[stream(form, &inline)]),
            ),
            (
                "the font of a graphics state",
                page_and_objects(
                    "/Resources << /ExtGState << /G << /Font [5 0 R 9] >> >> >>",
                    "/G gs BT (a) Tj ET",
                    &[
                        format!("<< /Type /Font /Subtype /Type3 /CharProcs << /a 7 0 R >> {draws} >>"),
                        small_picture(&filter),
                        stream("", "/P Do"),
                    ],
                ),
            ),
            (
                "a name with an escape",
                page_and_objects(
                    "/Resources << /Pattern << /T 5 0 R >> >>",
                    "/Pattern cs /#54 scn 0 0 9 9 re f",
                    &[stream(&format!("{pattern} {draws}"), "/P Do"), small_picture(&filter)],
                ),
            ),
        ]
    };
    for (ccitt, admitted) in [("", true), ("/CCF", false), ("/CCITTFaxDecode", false)] {
        for (case, objects) in cases(ccitt) {
            assert_eq!(admits(&pdf_of_objects(&objects)), admitted, "{case}, {ccitt:?}");
        }
    }
}

/// The document decrypts a stream when it loads it. A stream that it cannot decrypt draws nothing.
#[test]
fn the_search_for_unlisted_pictures_reads_an_encrypted_file() {
    let encrypted = |stream_filter: &str, picture: &str, broken: bool| {
        let draws = "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << /XObject << /P 6 0 R >> >>";
        let others = [stream(draws, "/P Do"), small_picture(picture)];
        let source = bytes_of_objects(&page_and_objects(STAMP, "", &others));
        let mut document = lopdf::Document::load_mem(&source).unwrap();
        let id = lopdf::Object::string_literal(vec![7; 16]);
        document.trailer.set("ID", vec![id.clone(), id]);
        let aes: std::sync::Arc<dyn lopdf::encryption::crypt_filters::CryptFilter> =
            std::sync::Arc::new(lopdf::encryption::crypt_filters::Aes128CryptFilter);
        let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V4 {
            document: &document,
            encrypt_metadata: true,
            crypt_filters: [(b"StdCF".to_vec(), aes)].into(),
            stream_filter: stream_filter.as_bytes().to_vec(),
            string_filter: b"StdCF".to_vec(),
            owner_password: "owner",
            user_password: "",
            permissions: lopdf::Permissions::PRINTABLE,
        })
        .unwrap();
        document.encrypt(&state).unwrap();
        if broken {
            let form = document.get_object_mut((5, 0)).unwrap().as_stream_mut().unwrap();
            form.set_content(vec![0xff; 5]);
        }
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        let doc = PdfDocument::from_bytes(bytes).unwrap();
        assert!(doc.is_encrypted());
        doc
    };
    let (plain, ccitt) = ("/Filter /AHx", "/Filter [/AHx /CCF]");
    for (stream_filter, picture, broken, admitted) in [
        ("StdCF", plain, false, true),
        ("StdCF", ccitt, false, false),
        ("Identity", plain, false, true),
        ("Identity", ccitt, false, false),
        ("StdCF", ccitt, true, true),
    ] {
        assert_eq!(
            admits(&encrypted(stream_filter, picture, broken)),
            admitted,
            "{stream_filter}, {picture}, broken: {broken}"
        );
    }
}

/// A page that draws `forms` equal forms, and lists the first one under `more` other names. With such names, a
/// form has no resources of its own, so each form looks through those of the page.
fn page_of_forms(forms: usize, form: &str, more: usize) -> PdfDocument {
    let content: String = (0..forms).map(|at| format!("/F{at} Do\n")).collect();
    let drawn: String = (0..forms).map(|at| format!("/F{at} {} 0 R ", at + 6)).collect();
    let others: String = (0..more).map(|at| format!("/G{at} 6 0 R ")).collect();
    let own = if more == 0 { "/Resources << >>" } else { "" };
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources 5 0 R >>".to_string(),
        stream("", &content),
        format!("<< /XObject << {drawn} {others} >> >>"),
    ];
    let form = stream(&format!("/Type /XObject /Subtype /Form /BBox [0 0 9 9] {own}"), form);
    objects.extend(std::iter::repeat_n(form, forms));
    pdf_of_objects(&objects)
}

fn admits(doc: &PdfDocument) -> bool {
    super::super::ocr::PageAdmission::new(&ocr_config()).admits(doc, 0)
}

#[test]
fn the_search_for_unlisted_pictures_has_a_work_limit() {
    // One form costs 16 KiB, 13 objects of 64, and one for each byte: the first case is the limit itself. ~keep
    let long = " ".repeat((64 << 20) - (16 << 10) - 13 * 64 + 1);
    let named: String = (0..50_000).map(|at| format!("/N{at} ")).collect();
    for (forms, form, more, admitted) in [
        (1, &long[1..], 0, true),
        (1, long.as_str(), 0, false),
        (10, named.as_str(), 0, true),
        (40, named.as_str(), 0, false),
        (1, "", 40_000, true),
        (200, "", 40_000, false),
        (1_000, "", 0, true),
        (5_000, "", 0, false),
    ] {
        assert_eq!(
            admits(&page_of_forms(forms, form, more)),
            admitted,
            "{forms} forms of {} bytes, {more} more names",
            form.len()
        );
    }
}

/// The last page draws an empty form. The pages before it draw one form that is a little too long for the search.
#[test]
fn the_pages_that_the_search_refuses_share_a_work_limit() {
    let long = " ".repeat(64 << 20);
    let doc_of = |costly: usize| {
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            String::new(),
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 9 9] /Length {} >>\nstream\n{long}\nendstream",
                long.len()
            ),
            "<< /Length 5 >>\nstream\n/F Do\nendstream".to_string(),
        ];
        let kids: String = (0..=costly).map(|at| format!("{} 0 R ", at + 5)).collect();
        objects[1] = format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", costly + 1);
        let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]";
        let drawing = |form: usize| format!("{page} /Contents 4 0 R /Resources << /XObject << /F {form} 0 R >> >> >>");
        objects.extend(std::iter::repeat_n(drawing(3), costly));
        objects.push(drawing(costly + 6));
        objects.push("<< /Type /XObject /Subtype /Form /BBox [0 0 9 9] /Length 0 >>\nstream\n\nendstream".to_string());
        pdf_of_objects(&objects)
    };
    for (costly, last_admitted) in [(5, true), (6, false)] {
        let doc = doc_of(costly);
        let mut admission = super::super::ocr::PageAdmission::new(&ocr_config());
        let admitted: Vec<bool> = (0..=costly).map(|page| admission.admits(&doc, page)).collect();
        let mut expected = vec![false; costly];
        expected.push(last_admitted);
        assert_eq!(admitted, expected);
    }
}

/// A form with the pictures and forms `entries`.
fn form_with(entries: &str, content: &str) -> String {
    let resources = format!("/Resources << /XObject << {entries} >> >>");
    stream(
        &format!("/Type /XObject /Subtype /Form /BBox [0 0 9 9] {resources}"),
        content,
    )
}

/// Two forms draw one form that takes more than half of the work of a page.
#[test]
fn the_search_for_unlisted_pictures_opens_a_form_once() {
    let long = " ".repeat(40 << 20);
    let outer = form_with("/S 7 0 R", "/S Do");
    let forms = [outer.clone(), outer, form_with("", &long)];
    let page = "/Resources << /XObject << /A 5 0 R /B 6 0 R >> >>";
    assert!(admits(&pdf_of_objects(&page_and_objects(page, "/A Do /B Do", &forms))));
}

/// The page draws a form that also fills the cell of a pattern. The list holds the picture of the form, but not
/// that of the pattern.
#[test]
fn the_search_for_unlisted_pictures_opens_a_listed_form_again_in_a_pattern() {
    let cell = "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9";
    let cell = stream(&format!("{cell} /Resources << /XObject << /F 5 0 R >> >>"), "/F Do");
    let page = "/Resources << /XObject << /F 5 0 R >> /Pattern << /T 6 0 R >> >>";
    for (filter, content, admitted) in [
        ("/AHx", "/F Do /Pattern cs /T scn 0 0 9 9 re f", true),
        ("[/AHx /CCF]", "/F Do", true),
        ("[/AHx /CCF]", "/F Do /Pattern cs /T scn 0 0 9 9 re f", false),
    ] {
        let picture = small_picture(&format!("/Filter {filter}"));
        let objects = [form_with("/P 7 0 R", "/P Do"), cell.clone(), picture];
        let doc = pdf_of_objects(&page_and_objects(page, content, &objects));
        assert_eq!(admits(&doc), admitted, "{filter}, {content}");
    }
}

/// The page draws form 5. The check does not measure a page with a form that draws itself; the page keeps its old
/// result.
#[test]
fn a_page_with_a_form_that_draws_itself_is_not_measured() {
    let all = "/A 5 0 R /B 6 0 R /C 7 0 R";
    let page = format!("/Resources << /XObject << {all} >> >>");
    for (case, contents, admitted) in [
        ("a form in a form", ["/B Do", "/C Do", ""], true),
        ("a form that draws another one twice", ["/B Do /B Do", "", ""], true),
        ("two ways to one form", ["/B Do /C Do", "/C Do", ""], true),
        ("a form in itself", ["/A Do", "", ""], false),
        (
            "a form in itself under a name with an escape",
            ["/#41 Do", "", ""],
            false,
        ),
        ("a form in the form that it draws", ["/B Do", "/A Do", ""], false),
        (
            "two forms in one another, both in a third",
            ["/B Do /C Do", "/C Do", "/B Do"],
            false,
        ),
    ] {
        let forms = contents.map(|content| form_with(all, content));
        let doc = pdf_of_objects(&page_and_objects(&page, "/A Do", &forms));
        assert_eq!(admits(&doc), admitted, "{case}");
    }
}

/// The work of the pages that the search refuses is limited for a document. Two thousand pages with a form that
/// draws itself leave enough of it for the last page.
#[test]
fn a_page_with_a_form_that_draws_itself_takes_little_work() {
    const PAGES: usize = 2_000;
    let kids: String = (0..=PAGES).map(|at| format!("{} 0 R ", at + 6)).collect();
    let drawing = |form: usize| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R \
             /Resources << /XObject << /A {form} 0 R >> >> >>"
        )
    };
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", PAGES + 1),
        form_with("/A 3 0 R", "/A Do"),
        form_with("", ""),
        stream("", "/A Do"),
    ];
    objects.extend(std::iter::repeat_n(drawing(3), PAGES));
    objects.push(drawing(4));
    let doc = pdf_of_objects(&objects);
    let mut admission = super::super::ocr::PageAdmission::new(&ocr_config());
    let admitted: Vec<usize> = (0..=PAGES).filter(|&page| admission.admits(&doc, page)).collect();
    assert_eq!(admitted, [PAGES]);
}

/// Two forms draw one form that inherits its resources, and only those of the second hold a CCITT picture.
#[test]
fn the_search_for_unlisted_pictures_opens_a_form_again_with_other_resources() {
    let form = |resources: &str, content: &str| {
        let resources = match resources {
            "" => String::new(),
            entries => format!("/Resources << /XObject << {entries} >> >>"),
        };
        stream(
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 9 9] {resources}"),
            content,
        )
    };
    let picture = |filter: &str| {
        let entries = "/Type /XObject /Subtype /Image /Width 8 /Height 8 /BitsPerComponent 1 /ColorSpace /DeviceGray";
        stream(&format!("{entries} /Filter {filter}"), "ff001001>")
    };
    let doc_of = |first: &str, second: &str| {
        pdf_of_objects(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Annots [\
             << /Type /Annot /Subtype /Stamp /Rect [0 0 9 9] /AP << /N 5 0 R >> >> \
             << /Type /Annot /Subtype /Stamp /Rect [0 0 9 9] /AP << /N 6 0 R >> >>] >>"
                .to_string(),
            stream("", ""),
            form("/S 7 0 R /P 8 0 R", "/S Do"),
            form("/S 7 0 R /P 9 0 R", "/S Do"),
            form("", "/P Do"),
            picture(first),
            picture(second),
        ])
    };
    let (plain, ccitt) = ("/ASCIIHexDecode", "[/ASCIIHexDecode /CCITTFaxDecode]");
    for (first, second, admitted) in [(plain, plain, true), (plain, ccitt, false), (ccitt, plain, false)] {
        assert_eq!(admits(&doc_of(first, second)), admitted, "{first} {second}");
    }
}

#[test]
fn a_page_whose_listed_pictures_cost_too_much_to_count_is_not_measured() {
    let doc_of = |side: u32| {
        pdf_of_objects(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /XObject << /P 5 0 R >> >> >>"
                .to_string(),
            "<< /Length 5 >>\nstream\n/P Do\nendstream".to_string(),
            format!(
                "<< /Type /XObject /Subtype /Image /Width {side} /Height {side} /BitsPerComponent 1 \
                 /ColorSpace /DeviceGray /Filter /CCITTFaxDecode /Length 3 >>\nstream\n\0\x10\x01\nendstream"
            ),
        ])
    };
    assert!(admits(&doc_of(8)));
    assert!(!admits(&doc_of(u32::MAX)));
}

/// A letter page at 100 dpi takes 3.7 MB of pixels.
#[test]
fn a_page_that_renders_past_the_byte_limit_is_not_measured() {
    let page = text_at(600, BODY_LINE) + &short_rows();
    let added = |max_content_size| {
        let mut config = ocr_config();
        config.security_limits = Some(crate::extractors::security::SecurityLimits {
            max_content_size,
            ..Default::default()
        });
        candidates_of_pages(std::slice::from_ref(&page), &config).uncovered
    };
    assert_eq!(added(1_000_000), Vec::<u32>::new());
    assert_eq!(added(100_000_000), vec![1]);
}

/// A letter page with a press profile and overprint, painted in `paints` paths: the boxes of
/// [`short_rows`], then small squares in a corner.
fn press_page(paints: usize) -> PdfDocument {
    let rows = short_rows();
    let content = rows.clone() + &"0 0 1 1 re f\n".repeat(paints - rows.matches(" re S").count());
    // The header alone names a CMYK profile. ~keep
    let zeros = |count| "\0".repeat(count);
    let profile = zeros(8) + "\x02\x40\0\0prtrCMYKLab " + &zeros(12) + "acsp" + &zeros(88);
    pdf_of_objects(&[
        "<< /Type /Catalog /Pages 2 0 R /OutputIntents [<< /S /GTS_PDFX /DestOutputProfile 5 0 R >>] >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /ExtGState << /G << /OP true /op true >> >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!("<< /N 4 /Length {} >>\nstream\n{profile}\nendstream", profile.len()),
    ])
}

/// The colour plane counts for each path paint, and the limit is 574 paints of a letter page.
#[test]
fn a_page_of_spot_colour_that_needs_too_much_work_is_not_measured() {
    let measured = |paints| added_page(&press_page(paints), 0, usize::MAX, 0, false);
    assert!(measured(500));
    assert!(!measured(650));
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[test]
fn the_checks_of_a_document_take_half_a_second_of_a_limit_of_five_seconds() {
    let token = crate::cancellation::CancellationToken::new();
    token.set_used_deadline(Duration::ZERO, Duration::from_secs(5));
    let config = |cancel_token| ExtractionConfig {
        cancel_token,
        ..Default::default()
    };
    assert_eq!(check_budget(&config(Some(token))), Some(Duration::from_millis(500)));
    assert_eq!(check_budget(&config(None)), None, "no limit, no bound");
}

/// The clock moves one hour at each reading, so the time that the renders really take does not count. A page
/// takes four readings, and its check spans one of them: ten checks use the tenth of the limit after forty
/// hours, before half of the limit.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[test]
fn the_checks_of_a_document_stop_at_a_tenth_of_its_time_limit() {
    const PAGES: usize = 20;
    const HEADER: &str = "Running header";
    const HOUR: Duration = Duration::from_secs(3600);
    let content = format!("{}{}", text_at(750, HEADER), short_rows());
    let kids: String = (0..PAGES).map(|page| format!("{} 0 R ", 5 + page)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {PAGES} >>"),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    objects.extend((0..PAGES).map(|_| {
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 3 0 R \
         /Resources << /Font << /F1 4 0 R >> >> >>"
            .to_string()
    }));
    let document = pdf_of_objects(&objects);
    let text = [HEADER; PAGES].join("\n");
    let boundaries: Vec<PageBoundary> = (0..PAGES)
        .map(|page| PageBoundary {
            byte_start: page * (HEADER.len() + 1),
            byte_end: page * (HEADER.len() + 1) + HEADER.len(),
            page_number: page as u32 + 1,
        })
        .collect();
    let token = crate::cancellation::CancellationToken::new();
    token.set_used_deadline(Duration::ZERO, 100 * HOUR);
    let config = ExtractionConfig {
        ocr: Some(Default::default()),
        cancel_token: Some(token.clone()),
        ..Default::default()
    };

    let pages = crate::core::clock::stepping::by(HOUR, || candidates(&document, &config, &text, &boundaries));

    assert_eq!(pages.uncovered, (1..=10).collect::<Vec<u32>>());
    assert_eq!(pages.unchecked, 10);
    assert!(token.result_is_partial());
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[test]
fn the_check_render_gives_way_to_a_close_time_limit() {
    let content = format!("{}{}", text_at(750, "Running header"), short_rows());
    let token = crate::cancellation::CancellationToken::new();
    token.set_deadline(web_time::Instant::now());
    let config = ExtractionConfig {
        ocr: Some(Default::default()),
        cancel_token: Some(token.clone()),
        ..Default::default()
    };
    let boundaries = [PageBoundary {
        byte_start: 0,
        byte_end: "Running header".len(),
        page_number: 1,
    }];
    let pages = candidates(&page_with_content(&content), &config, "Running header", &boundaries);
    assert!(pages.uncovered.is_empty());
    assert_eq!(pages.unchecked, 1);
    assert!(token.result_is_partial());
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[tokio::test]
async fn an_extraction_past_half_of_its_time_limit_names_the_pages_it_did_not_check() {
    use crate::plugins::InternalDocumentExtractor;
    use std::time::Duration;

    let content = format!("{}{}", text_at(750, "Running header"), short_rows());
    let pdf = bytes_of_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ]);
    let token = crate::cancellation::CancellationToken::new();
    token.set_used_deadline(Duration::from_secs(60), Duration::from_secs(30));
    let config = ExtractionConfig {
        ocr: Some(Default::default()),
        use_cache: false,
        cancel_token: Some(token),
        ..Default::default()
    };

    let document = crate::extractors::pdf::PdfExtractor::new()
        .extract_content(&pdf, "application/pdf", &config)
        .await
        .expect("the time limit is not an error");

    let warnings: Vec<_> = document
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "pdf_time_limit")
        .map(|warning| warning.message.to_string())
        .collect();
    assert_eq!(
        warnings,
        [
            "The check for text in pictures reached its share of extraction_timeout_secs, so 1 pages were \
          not checked for text in pictures."
        ]
    );
}
