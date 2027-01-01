use super::*;
use crate::pdf::native::added_page_work::MAX_PAGE_WORK;

#[path = "uncovered_tests/short_cell_tests.rs"]
mod short_cell_tests;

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
        ..ocr_config()
    };
    let boundaries = [PageBoundary {
        byte_start: 0,
        byte_end: text.len(),
        page_number: 1,
    }];
    candidates(doc, &config, text, &boundaries, &[])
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

/// The dark and light ink measured on the page of `content`.
fn ink_of(content: &str) -> [uncovered::Uncovered; 2] {
    uncovered::measure(&page_with_content(content), 0, usize::MAX, true).expect("the page renders")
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
    assert_eq!(ink_of(&hollow_boxes(4, 16, 8, 8))[0].marks, 64);
    assert_eq!(ink_of(&hollow_boxes(4, 12, 30, 30))[0].marks, 0, "taller than a glyph");
    // A box of 1 point with its stroke is 1.5 points: under the least height at every pixel alignment.
    // The gap of 2 points lets boxes of that size chain into rows. ~keep
    assert_eq!(
        ink_of(&spaced_boxes(4, 16, 1, 1, 2))[0].marks,
        0,
        "smaller than a glyph"
    );
}

#[test]
fn a_mark_much_wider_than_high_is_not_a_glyph() {
    assert_eq!(ink_of(&hollow_boxes(4, 6, 40, 10))[0].marks, 24);
    assert_eq!(ink_of(&hollow_boxes(4, 6, 75, 10))[0].marks, 0);
}

#[test]
fn light_ink_on_a_dark_ground_is_measured() {
    let [_, found] = ink_of(&format!("0 g 0 0 612 792 re f 1 g\n{}", outlined_rows_ops()));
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
    assert_eq!(ink_of(&hatching)[0].marks, 0);
    assert_eq!(ink_of(&stroked_letters(3))[0].marks, 48, "crossed strokes are letters");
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
fn row_matching_of_rendered_outlines_beside_native_body_checks_fewer_rows() {
    let body = "Body line";
    let content = text_at(600, body) + &outlined_rows_ops();
    let ink = uncovered::with_page_work_comparison(|| ink_of(&content));
    assert!(
        sends(ink, nonspace_count(body)),
        "the rendered raster contains uncovered text rows"
    );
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
    let pages = candidates(&doc, &ocr_config(), &text, &boundaries, &[]);
    assert_eq!(listed(&pages), (1..=12).collect::<Vec<u32>>());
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
    candidates(&document_of_pages(contents), config, &text, &boundaries, &[])
}

/// OCR with the work limit that the extractor installs.
pub(super) fn ocr_config() -> ExtractionConfig {
    ExtractionConfig {
        ocr: Some(Default::default()),
        runtime: crate::core::config::ExtractionRuntime {
            added_page_work: Some(Default::default()),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Body text above three outlined rows.
fn outlined_page() -> String {
    text_at(600, BODY_LINE) + &outlined_rows_ops()
}

fn candidates_with_table(content: &str, tables: &[Table]) -> OutlinedPages {
    let boundaries = [PageBoundary {
        byte_start: 0,
        byte_end: BODY_LINE.len(),
        page_number: 1,
    }];
    candidates(
        &page_with_content(content),
        &ocr_config(),
        BODY_LINE,
        &boundaries,
        tables,
    )
}

/// A typed table keeps a page out of the pages that only the measure of uncovered marks adds. A page that another
/// check sends goes to OCR with its table.
#[test]
fn a_typed_table_keeps_only_an_added_page_unread() {
    let table = [Table {
        page_number: 1,
        ..Default::default()
    }];
    let added = text_at(600, BODY_LINE) + &short_rows();
    assert_eq!(candidates_with_table(&added, &[]).uncovered, vec![1]);
    assert!(listed(&candidates_with_table(&added, &table)).is_empty());
    let stroked = text_at(600, BODY_LINE) + &stroked_letters(3);
    for content in [outlined_page(), stroked] {
        let pages = candidates_with_table(&content, &table);
        assert_eq!((listed(&pages), pages.uncovered), (vec![1], vec![]), "{content}");
    }
}

/// A page whose typed lines later paint covers is on the list of covered pages alone, also when the drawn letters
/// stand where the covered lines are, and when the page holds a typed table.
#[test]
fn a_page_with_a_covered_layer_goes_to_no_other_list() {
    let above: String = [640, 620, 600].map(|y| text_at(y, BODY_LINE)).concat();
    let under_the_letters: String = [400, 370, 340]
        .map(|y| text_at(y, "Covered line of the old notice"))
        .concat();
    let table = [Table {
        page_number: 1,
        ..Default::default()
    }];
    for typed in [above, under_the_letters] {
        let content = typed + "1 1 1 rg 0 0 612 792 re f 0 0 0 rg\n" + &outlined_rows_ops();
        for tables in [&[][..], &table] {
            let pages = candidates_with_table(&content, tables);
            assert_eq!(pages.covered_layer, vec![1], "{content}");
            assert!(listed(&pages).is_empty(), "{content}");
            assert!(pages.uncovered.is_empty() && pages.textless.is_empty(), "{content}");
        }
    }
}

/// The pages with a covered layer and the added pages that the extraction of `pdf` finds.
fn covered_and_added(pdf: &[u8]) -> (Vec<u32>, Vec<u32>) {
    let mut doc = crate::pdf::native::NativeDocument::open_bytes(pdf).unwrap();
    let extraction = crate::extractors::pdf::extraction::extract_all_from_native_document(
        &mut doc,
        &ocr_config(),
        &[],
        false,
        #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
        &mut Default::default(),
        #[cfg(feature = "layout-detection")]
        crate::extractors::pdf::extraction::NativeLayoutInput {
            hints: None,
            images: None,
            results: None,
            acceleration: None,
            region_text: None,
        },
    )
    .unwrap();
    let pages = extraction.outlined_ocr_pages;
    (pages.covered_layer, pages.uncovered)
}

#[test]
fn one_polarity_must_supply_both_rows_and_marks_for_the_native_allowance() {
    let allowance = MIN_UNCOVERED_MARKS / MIN_MARKS_PER_NATIVE_CHARACTER + 1;
    let required_marks = allowance * MIN_MARKS_PER_NATIVE_CHARACTER;
    let text = uncovered::Uncovered {
        text_rows: MIN_UNCOVERED_ROWS,
        marks: required_marks - 1,
        short_cell_marks: 0,
    };
    let decoration = uncovered::Uncovered {
        text_rows: MIN_UNCOVERED_ROWS - 1,
        marks: required_marks * 2,
        short_cell_marks: required_marks * 2,
    };
    assert!(!sends([text, decoration], allowance));
    let enough_text = uncovered::Uncovered {
        marks: required_marks,
        ..text
    };
    assert!(sends([enough_text, decoration], allowance));
    assert!(sends([decoration, enough_text], allowance));
}

#[test]
fn opposite_polarity_decoration_preserves_uncovered_drawn_text_evidence() {
    let cases: [(&str, &[u8], bool); 4] = [
        (
            "letters only",
            include_bytes!("../../../../tests/fixtures/ocr/drawn_polarity_5751/letters.pdf"),
            true,
        ),
        (
            "letters and decoration",
            include_bytes!("../../../../tests/fixtures/ocr/drawn_polarity_5751/letters-and-decoration.pdf"),
            true,
        ),
        (
            "decoration only",
            include_bytes!("../../../../tests/fixtures/ocr/drawn_polarity_5751/decoration.pdf"),
            false,
        ),
        (
            "split polarity",
            include_bytes!("../../../../tests/fixtures/ocr/drawn_polarity_5751/split-polarity.pdf"),
            false,
        ),
    ];
    let max_bytes = super::super::ocr::preview_byte_limit(&ocr_config());
    let routes = cases.map(|(name, pdf, expected)| {
        let doc = PdfDocument::from_bytes(pdf.to_vec()).expect("open polarity fixture");
        assert_eq!(doc.page_count().unwrap(), 1, "{name}");
        let [dark, light] = uncovered::measure(&doc, 0, max_bytes, false).expect("measure polarity fixture");
        let (covered, added) = covered_and_added(pdf);
        eprintln!("polarity route {name}: dark={dark:?}, light={light:?}, covered={covered:?}, uncovered={added:?}",);
        (name, expected, covered, added)
    });
    for (name, expected, covered, added) in routes {
        assert!(covered.is_empty(), "{name} must never enter covered-layer OCR");
        assert_eq!(added, if expected { vec![1] } else { vec![] }, "{name}");
    }
}

/// The drawn letters of page 9 stand over a typed table that a white box covers, and those of page 10 over no table.
#[test]
fn a_page_with_a_covered_table_is_no_added_page() {
    let pdf = include_bytes!("../../../../tests/fixtures/ocr/mixed_structure_4836/covered_table_beside_added.pdf");
    assert_eq!(covered_and_added(pdf), (vec![9], vec![10]));
}

/// The picture of page 2 is painted over the typed text of the page, and page 3 holds drawn letters.
#[test]
fn a_page_whose_text_lies_under_its_picture_is_no_added_page() {
    let pdf = include_bytes!("../../../../tests/fixtures/ocr/mixed_structure_4836/picture_over_text_beside_added.pdf");
    assert_eq!(covered_and_added(pdf), (vec![2], vec![3]));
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
        runtime: crate::core::config::ExtractionRuntime::with_token(token.clone()),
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
fn archive_member_override_does_not_change_partial_picture_page_admission() {
    let content = format!(
        "{}q 489.6 0 0 633.6 0 0 cm /Im0 Do Q\n",
        text_at(550, "Native body text remains available from the text layer.")
    );
    let page = page_with_xobjects("0 0 612 792", &content, &[("Im0", hex_scan(8))]);

    let configured_on = ocr_config();
    assert!(only_page_wide_pictures_count(&configured_on));
    assert!(!added_page(
        &page,
        0,
        usize::MAX,
        0,
        only_page_wide_pictures_count(&configured_on)
    ));

    let mut member_off = configured_on.clone();
    member_off.runtime.archive_member_image_ocr_override = Some(false);
    assert!(!member_off.runs_ocr_on_embedded_images());
    assert!(only_page_wide_pictures_count(&member_off));
    assert!(!added_page(
        &page,
        0,
        usize::MAX,
        0,
        only_page_wide_pictures_count(&member_off)
    ));

    let configured_off = ExtractionConfig {
        images: Some(crate::core::config::ImageExtractionConfig {
            run_ocr_on_images: false,
            ..Default::default()
        }),
        ..ocr_config()
    };
    assert!(!only_page_wide_pictures_count(&configured_off));
    assert!(added_page(
        &page,
        0,
        usize::MAX,
        0,
        only_page_wide_pictures_count(&configured_off)
    ));

    let mut member_on = configured_off;
    member_on.runtime.archive_member_image_ocr_override = Some(true);
    assert!(member_on.runs_ocr_on_embedded_images());
    assert!(!only_page_wide_pictures_count(&member_on));
    assert!(added_page(
        &page,
        0,
        usize::MAX,
        0,
        only_page_wide_pictures_count(&member_on)
    ));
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
    candidates(&doc, &config_with_iterations(max_iterations), &text, &boundaries, &[]).uncovered
}

fn config_with_iterations(max_iterations: usize) -> ExtractionConfig {
    ExtractionConfig {
        security_limits: Some(crate::security::SecurityLimits {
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
    let added = |max_iterations| {
        candidates(
            &doc,
            &config_with_iterations(max_iterations),
            BODY_LINE,
            &boundaries,
            &[],
        )
        .uncovered
    };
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
            candidates(&doc, &ocr_config(), BODY_LINE, &boundaries, &[]).uncovered == [1]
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
    // One form costs 16 KiB and one for each byte. The search also looks at 26 objects and keeps one name, each for 64,
    // with 93 bytes of keys and names, and the page has 7 bytes. So the first case is the limit itself. ~keep
    let long = " ".repeat((64 << 20) - (16 << 10) - 27 * 64 - 93 - 7 + 1);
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

/// The page draws marks, and a stamp whose form decodes to 12 MiB. Each limit here is enough for the render of
/// the page itself.
#[test]
fn the_search_for_unlisted_pictures_keeps_the_decode_limit_of_the_document() {
    let pdf = include_bytes!("../../../../tests/fixtures/ocr/unlisted_form_5758/form_of_12_mib.pdf");
    let boundaries = [PageBoundary {
        byte_start: 0,
        byte_end: BODY_LINE.len(),
        page_number: 1,
    }];
    let form = 12 << 20;
    let default = crate::security::SecurityLimits::default().max_content_size;
    for (max_content_size, uncovered) in [
        (default, vec![1]),
        (form, vec![1]),
        (form - 1, vec![]),
        (10_000_000, vec![]),
    ] {
        let config = ExtractionConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_content_size,
                ..Default::default()
            }),
            ..ocr_config()
        };
        let limits = crate::pdf::native::limits::config_native_limits(&config);
        let doc = PdfDocument::from_bytes_with_limits(pdf.to_vec(), limits).unwrap();
        let pages = candidates(&doc, &config, BODY_LINE, &boundaries, &[]);
        assert_eq!(pages.uncovered, uncovered, "{max_content_size} bytes");
    }
}

/// `bytes` spaces as run-length codes that copy them, 128 for each code.
fn copied_spaces(bytes: usize) -> String {
    let codes = "\x7f".to_string() + &" ".repeat(128);
    let rest = match bytes % 128 {
        0 => String::new(),
        rest => char::from(rest as u8 - 1).to_string() + &" ".repeat(rest),
    };
    codes.repeat(bytes / 128) + &rest
}

/// A form of exactly the limit is read, and one byte more is refused, for the limit of the document and for the work
/// of a page.
#[test]
fn the_search_for_unlisted_pictures_has_exact_limits_for_plain_and_compressed_forms() {
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << >>";
    let admits = |form: String, limit| {
        let page = "/Resources << /XObject << /F0 5 0 R >> >>";
        let limits = xberg_native_pdf::ResourceLimits::default().with_max_decompressed_size(limit);
        let bytes = bytes_of_objects(&page_and_objects(page, "/F0 Do", &[form]));
        admits(&PdfDocument::from_bytes_with_limits(bytes, limits).unwrap())
    };
    let plain = |bytes| stream(form, &" ".repeat(bytes));
    let compressed = |bytes| stream(&format!("{form} /Filter /RL"), &copied_spaces(bytes));
    for limit in [1_000, 100_000] {
        assert!(
            admits(plain(limit), limit) && admits(compressed(limit), limit),
            "{limit}"
        );
        assert!(!admits(plain(limit + 1), limit), "{limit}");
        assert!(!admits(compressed(limit + 1), limit), "{limit}");
    }
    // The work beside the content of the form is that of the first case of the test
    // `the_search_for_unlisted_pictures_has_a_work_limit`, but the page has 6 bytes, and 137 for the
    // resources, which the page holds itself. A filter adds a key of 6 bytes and a name of 64 and 2. ~keep
    let left = (64 << 20) - (16 << 10) - 27 * 64 - 93 - 6 - 137;
    for (filter, form) in [(0, &plain as &dyn Fn(usize) -> String), (72, &compressed)] {
        let own = left - filter;
        assert!(admits(form(own), 0), "{filter}");
        assert!(!admits(form(own + 1), 0), "{filter}");
    }
}

/// Each page but the last draws one long form that cannot be read, and the last one draws an empty form. What the
/// decoder wrote until it stopped counts for the work that the refused pages share: 384 MiB.
#[test]
fn a_form_that_cannot_be_read_costs_the_work_until_the_decoder_stopped() {
    let limits = |bytes, ratio| {
        xberg_native_pdf::ResourceLimits::default()
            .with_max_decompressed_size(bytes)
            .with_max_decompression_ratio(ratio)
    };
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << >>";
    // Four digits stand for 128 spaces: 64 KiB of digits, so 16 times their size is 1 MiB. ~keep
    let long = stream(&format!("{form} /Filter [/AHx /RL]"), &"8120".repeat((2 << 20) / 128));
    // The second filter fails at the end, where the code 81 has no byte after it. It does not say what it wrote, so
    // each page costs the 16 MiB that it may have written. ~keep
    let broken = "0020".repeat((1 << 20) / 8) + "81>";
    let broken = stream(&format!("{form} /Filter [/AHx /RL]"), &broken);
    let last_admitted = |long: &str, costly: usize, limits| {
        let kids: String = (0..=costly).map(|at| format!("{} 0 R ", at + 6)).collect();
        let page = |form: usize| {
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R \
                 /Resources << /XObject << /F {form} 0 R >> >> >>"
            )
        };
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", costly + 1),
            long.to_string(),
            stream(form, ""),
            stream("", "/F Do"),
        ];
        objects.extend(std::iter::repeat_n(page(3), costly));
        objects.push(page(4));
        let doc = PdfDocument::from_bytes_with_limits(bytes_of_objects(&objects), limits).unwrap();
        let mut admission = super::super::ocr::PageAdmission::new(&ocr_config());
        let admitted: Vec<usize> = (0..=costly).filter(|&page| admission.admits(&doc, page)).collect();
        assert!(admitted.iter().all(|&page| page == costly), "{admitted:?}");
        !admitted.is_empty()
    };
    for (case, form, few, many, bytes, ratio) in [
        ("the size limit", &long, 300, 400, 1 << 20, 0),
        ("the ratio limit", &long, 300, 400, 0, 16),
        ("a filter that fails", &broken, 20, 25, 16 << 20, 100),
    ] {
        assert!(last_admitted(form, few, limits(bytes, ratio)), "{case}");
        assert!(!last_admitted(form, many, limits(bytes, ratio)), "{case}");
    }
    // A low limit makes each stop cheap. ~keep
    assert!(last_admitted(&long, 400, limits(1 << 10, 100)));
}

/// The search pays for each byte of the content of the page, also when a name comes again and when the document has
/// decoded the content before.
#[test]
fn the_search_for_unlisted_pictures_counts_the_content_of_the_page() {
    for (bytes, admitted) in [(32 << 20, true), (64 << 20, false)] {
        let content = "/N ".to_string() + &" ".repeat(bytes - 6) + "/N ";
        let doc = pdf_of_objects(&page_and_objects("", &content, &[]));
        for read in ["first", "second"] {
            assert_eq!(admits(&doc), admitted, "{bytes} bytes, {read} read");
        }
    }
}

/// A dictionary costs the bytes of its keys and names, and the content of the page those of its names.
#[test]
fn the_search_for_unlisted_pictures_counts_names_and_keys() {
    let long = "N".repeat(1 << 20);
    let draws = |entry: &str, draws: usize| {
        let drawn: String = (0..draws).map(|at| format!("/F{at} 5 0 R ")).collect();
        let content: String = (0..draws).map(|at| format!("/F{at} Do\n")).collect();
        let page = format!("/Resources << /XObject << {drawn} >> >>");
        let form = format!("/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << >> {entry}");
        admits(&pdf_of_objects(&page_and_objects(
            &page,
            &content,
            &[stream(&form, "")],
        )))
    };
    for entry in [format!("/{long} 0"), format!("/N /{long}")] {
        assert!(draws(&entry, 10));
        assert!(!draws(&entry, 70));
    }
    let named = |names: usize| {
        let content: String = (0..names).map(|at| format!("/N{at} ")).collect();
        admits(&pdf_of_objects(&page_and_objects("", &content, &[])))
    };
    assert!(named(100_000));
    assert!(!named(1_000_000));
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

/// A page of marks that also draws `ops` with `resources`. `others` are the objects from 5 on.
fn page_of_marks_and(resources: &str, ops: &str, others: &[String]) -> PdfDocument {
    let font = "/F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
    let page = format!("/Resources << /Font << {font} /F3 5 0 R >> {resources} >>");
    let content = text_at(600, BODY_LINE) + &short_rows() + ops;
    pdf_of_objects(&page_and_objects(&page, &content, others))
}

/// Whether the first page of `doc` is measured when its renders may do `limit` units of work.
fn measures_within(doc: &PdfDocument, limit: u64) -> bool {
    let (doc, _) = crate::pdf::native::added_page_work::testing::document_within(doc.source_bytes(), limit);
    uncovered::measure(&doc, 0, usize::MAX, true).is_some()
}

/// The limit of work counts what the page draws itself and what a form, a pattern or a glyph draws. The limit here
/// is a small part of the true one.
#[test]
fn the_limit_of_work_counts_forms_patterns_and_glyphs() {
    let empty = || form_with("", "");
    let forms = |draws: usize| "/A Do ".repeat(draws);
    let fills = |draws: usize| format!("/Pattern cs /T scn {}", "500 10 9 9 re f ".repeat(draws));
    let glyphs = |draws: usize| format!("BT /F3 1 Tf 500 10 Td ({}) Tj ET", "a".repeat(draws));
    let cell = "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 /Resources << >>";
    let font = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 9 9] /FontMatrix [0.1 0 0 0.1 0 0] /FirstChar 97 \
                /LastChar 97 /Widths [1] /Encoding << /Type /Encoding /Differences [97 /a] >> \
                /CharProcs << /a 6 0 R >> /Resources << >> >>";
    let glyph = || vec![font.to_string(), stream("", "1 0 d0")];
    let entries = "/XObject << /A 5 0 R >> /Pattern << /T 5 0 R >>";
    let wrong: Vec<&str> = [
        ("few forms", forms(100), vec![empty()], true),
        ("more forms", forms(200), vec![empty()], false),
        (
            "few forms that each draw another one",
            forms(100),
            vec![form_with("/A 6 0 R", "/A Do"), empty()],
            false,
        ),
        ("few patterns", fills(100), vec![stream(cell, "")], true),
        ("more patterns", fills(1_600), vec![stream(cell, "")], false),
        ("few glyphs", glyphs(100), glyph(), true),
        ("more glyphs", glyphs(3_000), glyph(), false),
    ]
    .into_iter()
    .filter(|(_, ops, others, measured)| {
        let doc = page_of_marks_and(entries, ops, others);
        measures_within(&doc, MAX_PAGE_WORK / 400) != *measured
    })
    .map(|(case, ..)| case)
    .collect();
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// The picture declares 40 million samples, five units each, so 85 draws of it are the whole limit.
#[test]
fn a_page_just_under_the_limit_of_work_is_measured_and_one_over_it_is_not() {
    let size = "/Type /XObject /Subtype /Image /Width 5000 /Height 8000 /BitsPerComponent 8 /ColorSpace /DeviceGray";
    let picture = stream(size, "");
    for (draws, measured) in [(84, true), (85, false)] {
        let doc = page_of_marks_and(
            "/XObject << /A 5 0 R >>",
            &"/A Do ".repeat(draws),
            std::slice::from_ref(&picture),
        );
        assert_eq!(measures_within(&doc, MAX_PAGE_WORK), measured, "{draws} draws");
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
        config.security_limits = Some(crate::security::SecurityLimits {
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

/// The colour plane counts for each path paint. The limit here is a twentieth of the true one: 90 paints.
#[test]
fn a_page_of_spot_colour_that_needs_too_much_work_is_not_measured() {
    let measured = |paints| measures_within(&press_page(paints), MAX_PAGE_WORK / 20);
    assert!(measured(80));
    assert!(!measured(95));
}

/// One page of the file may use 17 billion units and each page of the file adds 2 billion, so the checks of this file
/// share 19.5 billion. A white fill of the page costs 5.2 million units, and each page has 1,600 under its rows.
#[test]
fn the_checks_of_a_document_stop_at_half_of_its_work() {
    const PAGES: usize = 11;
    let fills = format!("q 1 g {}Q\n", "0 0 612 792 re f\n".repeat(1_600));
    let content = fills + &text_at(600, BODY_LINE) + &short_rows();
    let kids: String = (0..PAGES).map(|page| format!("{} 0 R ", 5 + page)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {PAGES} >>"),
        stream("", &content),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    objects.extend((0..PAGES).map(|_| {
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 3 0 R \
         /Resources << /Font << /F1 4 0 R >> >> >>"
            .to_string()
    }));
    let config = ocr_config();
    let limits = crate::pdf::native::limits::config_native_limits(&config);
    let document = PdfDocument::from_bytes_with_limits(bytes_of_objects(&objects), limits).unwrap();
    let text = [BODY_LINE; PAGES].join("\n");
    let boundaries: Vec<PageBoundary> = (0..PAGES)
        .map(|page| PageBoundary {
            byte_start: page * (BODY_LINE.len() + 1),
            byte_end: page * (BODY_LINE.len() + 1) + BODY_LINE.len(),
            page_number: page as u32 + 1,
        })
        .collect();

    let pages = candidates(&document, &config, &text, &boundaries, &[]);

    assert_eq!(pages.uncovered, [1, 2]);
    assert_eq!(
        pages.unchecked, 0,
        "a page over the work limit is no page past the time limit"
    );
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[test]
fn the_check_render_gives_way_to_a_close_time_limit() {
    let content = format!("{}{}", text_at(750, "Running header"), short_rows());
    let token = crate::cancellation::CancellationToken::new();
    token.set_deadline(web_time::Instant::now());
    let config = ExtractionConfig {
        ocr: Some(Default::default()),
        runtime: crate::core::config::ExtractionRuntime::with_token(token.clone()),
        ..Default::default()
    };
    let boundaries = [PageBoundary {
        byte_start: 0,
        byte_end: "Running header".len(),
        page_number: 1,
    }];
    let pages = candidates(
        &page_with_content(&content),
        &config,
        "Running header",
        &boundaries,
        &[],
    );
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
        runtime: crate::core::config::ExtractionRuntime::with_token(token),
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
