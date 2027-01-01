//! A typed line beside a table that OCR reads prints on the side of the table where the page shows it (#5582).
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use lopdf::{Document, Object, Stream, content::Content, dictionary};
use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, OutputFormat, PageConfig};

/// The typed lines.
const UPPER: &str = "Zephyr bulletin";
const LOWER: &str = "Harbour ledger";
/// Read text above the table and below it.
const TITLE: &str = "Quarterly overview";
const NOTE: &str = "Posted at the lock house door";
/// A word of the first row and of the last row of a table.
const FIRST: &str = "Family";
const LAST: &str = "Vasquez";

/// Extract `pdf` and check that each part prints once and that the parts stand in this order, in the text of the
/// document, in the text of the page and in the document tree.
async fn assert_order(case: &str, pdf: &[u8], parts: &[&str]) {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown, OutputFormat::Html] {
        let config = ExtractionConfig {
            use_cache: false,
            include_document_structure: true,
            output_format: output_format.clone(),
            pages: Some(PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
        let mut output = xberg::extract(input, &config).await.expect("extract the page");
        let result = output.results.remove(0);
        let tree = result.document.as_ref().expect("a document tree");
        let nodes = serde_json::to_string(&tree.nodes).expect("the nodes as JSON");
        for (view, text) in [
            ("text", &result.content),
            ("page", &result.pages[0].content),
            ("tree", &nodes),
        ] {
            let places: Vec<Vec<usize>> = parts
                .iter()
                .map(|part| text.match_indices(part).map(|(at, _)| at).collect())
                .collect();
            assert!(
                places.iter().all(|places| places.len() == 1) && places.is_sorted(),
                "{case}, {output_format:?}, {view}: {parts:?} are at {places:?} in {text}"
            );
        }
    }
}

/// Extract `pdf` to Plain text without a document tree, which follows the order of the page, and check the parts.
async fn assert_plain_order(case: &str, pdf: &[u8], parts: &[&str]) {
    assert_text_order(case, pdf, OutputFormat::Plain, parts).await;
}

/// Extract `pdf` to `output_format` without a document tree.
async fn extract_without_tree(pdf: &[u8], output_format: OutputFormat) -> ExtractedDocument {
    let config = ExtractionConfig {
        use_cache: false,
        output_format,
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
    let mut output = xberg::extract(input, &config).await.expect("extract the page");
    output.results.remove(0)
}

/// Extract `pdf` to `output_format` without a document tree and check that each part prints once, in this order.
async fn assert_text_order(case: &str, pdf: &[u8], output_format: OutputFormat, parts: &[&str]) {
    let text = extract_without_tree(pdf, output_format.clone()).await.content;
    let places: Vec<Vec<usize>> = parts
        .iter()
        .map(|part| text.match_indices(part).map(|(at, _)| at).collect())
        .collect();
    assert!(
        places.iter().all(|places| places.len() == 1) && places.is_sorted(),
        "{case}, {output_format:?} without a tree: {parts:?} are at {places:?} in {text}"
    );
}

#[tokio::test]
async fn a_typed_line_between_a_title_and_a_table_prints_between_them() {
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/title_above.pdf");
    assert_order("title above", pdf, &[TITLE, UPPER, FIRST, LAST]).await;
}

#[tokio::test]
async fn a_typed_line_between_a_table_and_a_note_prints_between_them() {
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/line_below.pdf");
    assert_order("line below", pdf, &[FIRST, LAST, UPPER, NOTE]).await;
}

#[tokio::test]
async fn typed_lines_on_both_sides_of_a_table_print_there() {
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/text_on_both_sides.pdf");
    assert_order("both sides", pdf, &[TITLE, UPPER, FIRST, LAST, LOWER, NOTE]).await;
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/table_alone.pdf");
    assert_order("a table alone", pdf, &[UPPER, FIRST, LAST, LOWER]).await;
}

#[tokio::test]
async fn a_typed_line_between_two_tables_prints_between_them() {
    // With some features the document holds the second table before the first one. The page still prints the tables
    // from the top. ~keep
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/two_tables.pdf");
    let order = [TITLE, FIRST, LAST, UPPER, "Marigold", "Halcyon", LOWER, NOTE];
    assert_order("two tables", pdf, &order).await;
    assert_plain_order("two tables", pdf, &order).await;
}

#[tokio::test]
async fn a_typed_line_below_a_table_stays_there_when_the_next_table_prints_cell_by_cell() {
    // With some features the document holds the cells of the second table before the first table. ~keep
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/loose_cells.pdf");
    assert_order("cells", pdf, &[TITLE, FIRST, LAST, UPPER, LOWER, NOTE]).await;
    let order = [TITLE, FIRST, LAST, UPPER, "Marigold", "Halcyon", LOWER, NOTE];
    assert_plain_order("cells", pdf, &order).await;
}

#[tokio::test]
async fn typed_lines_around_a_table_beside_a_text_column_print_around_them() {
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/text_column_beside.pdf");
    assert_order("a text column", pdf, &[TITLE, UPPER, FIRST, LAST, LOWER]).await;
    assert_order("a text column", pdf, &[TITLE, UPPER, "keeper", "basin", LOWER]).await;
}

#[tokio::test]
async fn typed_lines_around_a_table_on_a_turned_page_print_around_it() {
    for (turn, pdf) in [
        (
            "90",
            &include_bytes!("fixtures/ocr/line_beside_read_table_5582/turned.pdf")[..],
        ),
        (
            "180",
            include_bytes!("fixtures/ocr/line_beside_read_table_5582/turned180.pdf"),
        ),
        (
            "270",
            include_bytes!("fixtures/ocr/line_beside_read_table_5582/turned270.pdf"),
        ),
    ] {
        assert_plain_order(turn, pdf, &[TITLE, UPPER, FIRST, LAST, LOWER, NOTE]).await;
        // The document of a turned page holds the table before the title (#5623). No typed line goes above the
        // title there either. ~keep
        assert_order(turn, pdf, &[TITLE, UPPER, LOWER]).await;
        assert_order(turn, pdf, &[FIRST, LAST, LOWER]).await;
    }
}

#[tokio::test]
async fn typed_lines_around_a_table_on_a_page_with_a_moved_box_print_around_it() {
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/moved_box.pdf");
    assert_order("a moved box", pdf, &[TITLE, UPPER, FIRST, LAST, LOWER, NOTE]).await;
}

/// Two tables with one first row: each line stays between the tables where the page shows it.
#[tokio::test]
async fn typed_lines_around_tables_with_one_first_row_print_around_each() {
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/stacked_between.pdf");
    let parts = [TITLE, "Lindqvist", LAST, UPPER, "Marigold", "Halcyon", NOTE];
    assert_order("one line between", pdf, &parts).await;
    assert_plain_order("one line between", pdf, &parts).await;
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/same_head_stacked.pdf");
    let parts = [
        TITLE,
        UPPER,
        "Lindqvist",
        LAST,
        LOWER,
        "Marigold",
        "Halcyon",
        "Orchard memo",
        NOTE,
    ];
    assert_order("lines around two", pdf, &parts).await;
    assert_plain_order("lines around two", pdf, &parts).await;
}

/// OCR reads the middle table cell by cell. The other two print as rows and take their places by rank.
#[tokio::test]
async fn typed_lines_around_three_tables_with_one_first_row_print_around_each() {
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/three_stacked.pdf");
    let parts = [TITLE, "Tanaka", UPPER, "Thornbury", LOWER, "Corwen", NOTE];
    assert_plain_order("three tables", pdf, &parts).await;
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/same_head3_second_cells.pdf");
    let parts = [TITLE, "Novak", UPPER, "Marigold", "Kittiwake", LOWER, NOTE];
    assert_plain_order("second table cell by cell", pdf, &parts).await;
}

/// A painted line with the words of the header row takes no place of the table.
#[tokio::test]
async fn a_typed_line_stays_above_a_table_below_a_line_with_its_header_words() {
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/one_head_words_read.pdf");
    let parts = [TITLE, UPPER, "| Family", "Tanaka", LOWER, NOTE];
    assert_text_order("header words", pdf, OutputFormat::Markdown, &parts).await;
}

/// OCR reads two tables side by side cell by cell, so only the typed lines and the text around them have an order.
#[tokio::test]
async fn typed_lines_around_two_tables_side_by_side_print_around_them() {
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/side_same_head.pdf");
    assert_order("side by side", pdf, &[TITLE, UPPER, "Lindqvist", LOWER, NOTE]).await;
    assert_order("side by side", pdf, &[TITLE, UPPER, "Halcyon", LOWER, NOTE]).await;
    assert_plain_order("side by side", pdf, &[TITLE, UPPER, "Marigold", LOWER, NOTE]).await;
}

/// The page with its typed spaces drawn by glyphs whose text is a break, so each typed line holds one inside it.
fn with_a_break_in_each_typed_line(pdf: &[u8]) -> Vec<u8> {
    let mut pdf = Document::load_mem(pdf).expect("the fixture");
    let page = pdf.get_pages()[&1];
    let cmap = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
        1 begincodespacerange <00> <FF> endcodespacerange\n\
        2 beginbfchar <01> <0009000A0020> <02> <0009000D0020> endbfchar\n\
        endcmap CMapName currentdict /CMap defineresource pop end end";
    let cmap = pdf.add_object(Stream::new(dictionary! {}, cmap.to_vec()));
    let font = pdf
        .get_dictionary(page)
        .and_then(|page| page.get(b"Resources")?.as_dict()?.get(b"Font")?.as_dict()?.get(b"F1"))
        .and_then(Object::as_reference)
        .expect("the typed font");
    let font = pdf.get_dictionary_mut(font).expect("the typed font");
    font.set("ToUnicode", cmap);
    font.set(
        "Encoding",
        dictionary! {
            "Type" => "Encoding", "BaseEncoding" => "WinAnsiEncoding",
            "Differences" => vec![1.into(), Object::Name(b"space".to_vec()), Object::Name(b"space".to_vec())],
        },
    );
    let mut contents = Content::decode(&pdf.get_page_content(page)).expect("the page operators");
    let mut codes = [1, 2].into_iter();
    for op in contents.operations.iter_mut().filter(|op| op.operator == "Tj") {
        let code = codes.next().expect("two typed lines");
        let Some(Object::String(bytes, _)) = op.operands.first_mut() else {
            panic!("a typed string");
        };
        for byte in bytes.iter_mut().filter(|byte| **byte == b' ') {
            *byte = code;
        }
    }
    assert_eq!(codes.next(), None, "both typed lines");
    pdf.change_page_content(page, contents.encode().expect("the page operators"))
        .expect("the typed strings");
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("write the page");
    bytes
}

/// A break inside a typed line folds to a space, and the line still prints on its side of the table (#5754).
#[tokio::test]
async fn typed_lines_with_a_break_inside_print_on_their_sides_of_a_table() {
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/text_on_both_sides.pdf");
    let pdf = with_a_break_in_each_typed_line(pdf);
    let parts = [TITLE, UPPER, FIRST, LAST, LOWER, NOTE];
    assert_order("breaks", &pdf, &parts).await;
    assert_plain_order("breaks", &pdf, &parts).await;
}

/// The rows of a table are one block, so the line follows them.
#[tokio::test]
async fn a_typed_line_inside_a_table_follows_the_table() {
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/line_inside.pdf");
    assert_order("inside", pdf, &[TITLE, FIRST, LAST, UPPER, NOTE]).await;
}

/// A scan fed in upside down, without a `/Rotate`: the backend turns the read, so no table takes a new place.
#[cfg(feature = "auto-rotate")]
#[tokio::test]
async fn an_upside_down_scan_keeps_its_tables_in_the_order_of_the_read() {
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/upside_down_two_tables.pdf");
    // One table has no order to lose, so the page proves nothing unless OCR reads both. ~keep
    let read = extract_without_tree(pdf, OutputFormat::Markdown).await;
    assert_eq!(read.tables.len(), 2, "the tables that OCR reads in {}", read.content);
    let tables = ["| Depot", "| Stoat"];
    assert_text_order("upside down", pdf, OutputFormat::Markdown, &tables).await;
}
