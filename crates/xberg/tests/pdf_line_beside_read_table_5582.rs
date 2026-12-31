//! A typed line beside a table that OCR reads prints on the side of the table where the page shows it (#5582).
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use xberg::{ExtractInput, ExtractionConfig, OutputFormat, PageConfig};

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
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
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
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Plain,
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
    let mut output = xberg::extract(input, &config).await.expect("extract the page");
    let text = output.results.remove(0).content;
    let places: Vec<Vec<usize>> = parts
        .iter()
        .map(|part| text.match_indices(part).map(|(at, _)| at).collect())
        .collect();
    assert!(
        places.iter().all(|places| places.len() == 1) && places.is_sorted(),
        "{case}, Plain without a tree: {parts:?} are at {places:?} in {text}"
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
    // With some features the document holds the second table before the first one, so the test does not fix the
    // place of the second table. ~keep
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/two_tables.pdf");
    assert_order("two tables", pdf, &[TITLE, FIRST, LAST, UPPER, LOWER, NOTE]).await;
    let order = [TITLE, FIRST, LAST, UPPER, "Marigold", "Halcyon", LOWER, NOTE];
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
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/turned.pdf");
    // The Markdown of this page has the title after the table, with and without a typed line. ~keep
    assert_order("turned", pdf, &[UPPER, FIRST, LAST, LOWER]).await;
    assert_plain_order("turned", pdf, &[TITLE, UPPER, FIRST, LAST, LOWER, NOTE]).await;
}

/// The rows of a table are one block, so the line follows them.
#[tokio::test]
async fn a_typed_line_inside_a_table_follows_the_table() {
    let pdf = include_bytes!("fixtures/ocr/line_beside_read_table_5582/line_inside.pdf");
    assert_order("inside", pdf, &[TITLE, FIRST, LAST, UPPER, NOTE]).await;
}
