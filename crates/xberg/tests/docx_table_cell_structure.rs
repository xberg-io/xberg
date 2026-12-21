//! DOCX table cells keep their merge spans in the document structure (xberg-io/xberg#4352) and
//! the line breaks between their paragraphs (xberg-io/xberg#4356).

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test binaries print by design; org logging policy exempts tests
#![cfg(feature = "office")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use std::io::Write;
use xberg::types::{ExtractedDocument, NodeContent, TableGrid};
use xberg::{ExtractionConfig, OutputFormat};
use zip::write::{SimpleFileOptions, ZipWriter};

const WORD_MIME_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

/// A `.docx` with `body` as the contents of `<w:body>` and, if given, a header part.
fn build_docx(body: &str, header: Option<&str>) -> Vec<u8> {
    build_docx_with_styles(body, header, None)
}

fn build_docx_with_styles(body: &str, header: Option<&str>, styles: Option<&str>) -> Vec<u8> {
    let header_override = header.map_or("", |_| {
        r#"<Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>"#
    });
    let content_types = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>{header_override}</Types>"#
    );
    let mut parts = vec![
        ("[Content_Types].xml", content_types),
        (
            "word/document.xml",
            format!("<w:document {W}><w:body>{body}</w:body></w:document>"),
        ),
    ];
    if let Some(header) = header {
        parts.push(("word/header1.xml", format!("<w:hdr {W}>{header}</w:hdr>")));
        parts.push((
            "word/_rels/document.xml.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="h1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/></Relationships>"#
                .to_string(),
        ));
    }
    if let Some(styles) = styles {
        parts.push(("word/styles.xml", styles.to_string()));
    }

    let mut buffer = Vec::new();
    let mut zip = ZipWriter::new(std::io::Cursor::new(&mut buffer));
    for (name, xml) in parts {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    buffer
}

fn cell(properties: &str, paragraphs: &[&str]) -> String {
    let paragraphs: String = paragraphs
        .iter()
        .map(|text| format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>"))
        .collect();
    format!("<w:tc><w:tcPr>{properties}</w:tcPr>{paragraphs}</w:tc>")
}

fn table(rows: &[Vec<String>]) -> String {
    let rows: String = rows
        .iter()
        .map(|cells| format!("<w:tr>{}</w:tr>", cells.concat()))
        .collect();
    format!("<w:tbl>{rows}</w:tbl>")
}

fn extract(bytes: &[u8], output_format: OutputFormat) -> ExtractedDocument {
    let config = ExtractionConfig {
        use_cache: false,
        include_document_structure: true,
        output_format,
        ..Default::default()
    };
    extract_bytes_document_blocking(bytes, WORD_MIME_TYPE, &config).expect("extraction must succeed")
}

fn grids(result: &ExtractedDocument) -> Vec<&TableGrid> {
    let document = result.document.as_ref().expect("document structure");
    document
        .nodes
        .iter()
        .filter_map(|node| match &node.content {
            NodeContent::Table { grid } => Some(grid),
            _ => None,
        })
        .collect()
}

/// `(row, col, row_span, col_span, content)` of every cell of the grid.
fn spans(grid: &TableGrid) -> Vec<(u32, u32, u32, u32, &str)> {
    grid.cells
        .iter()
        .map(|c| (c.row, c.col, c.row_span, c.col_span, c.content.as_str()))
        .collect()
}

const RESTART: &str = r#"<w:vMerge w:val="restart"/>"#;
const CONTINUE: &str = "<w:vMerge/>";
const TWO_COLUMNS: &str = r#"<w:gridSpan w:val="2"/>"#;

fn merged_table() -> String {
    table(&[
        vec![cell("", &["Item"]), cell("", &["Detail"]), cell("", &["Price"])],
        vec![cell(TWO_COLUMNS, &["Across"]), cell("", &["100"])],
        vec![cell(RESTART, &["Down"]), cell("", &["First"]), cell("", &["10"])],
        vec![cell(CONTINUE, &[""]), cell("", &["Second"]), cell("", &["20"])],
    ])
}

#[test]
fn should_report_grid_span_and_vmerge_on_the_origin_cell() {
    let result = extract(&build_docx(&merged_table(), None), OutputFormat::Plain);

    assert_eq!(
        spans(grids(&result)[0]),
        vec![
            (0, 0, 1, 1, "Item"),
            (0, 1, 1, 1, "Detail"),
            (0, 2, 1, 1, "Price"),
            (1, 0, 1, 2, "Across"),
            (1, 2, 1, 1, "100"),
            (2, 0, 2, 1, "Down"),
            (2, 1, 1, 1, "First"),
            (2, 2, 1, 1, "10"),
            (3, 1, 1, 1, "Second"),
            (3, 2, 1, 1, "20"),
        ]
    );
    assert_eq!(result.tables[0].cells[3], vec!["", "Second", "20"]);
}

#[test]
fn should_write_docx_merges_as_html_spans() {
    let result = extract(&build_docx(&merged_table(), None), OutputFormat::Html);

    assert!(
        result.content.contains(r#"<td colspan="2">Across</td>"#),
        "{}",
        result.content
    );
    assert!(
        result.content.contains(r#"<td rowspan="2">Down</td>"#),
        "{}",
        result.content
    );
}

/// A merged table's grid cells carry the header flag, heading level and style name of their
/// source cell (#4352).
#[test]
fn should_keep_header_level_and_style_on_a_merged_table_grid() {
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:styles {W}>
            <w:style w:type="paragraph" w:styleId="BannerHeading"><w:name w:val="heading 2"/><w:pPr><w:outlineLvl w:val="1"/></w:pPr></w:style>
            <w:style w:type="paragraph" w:styleId="Callout"><w:name w:val="Callout"/></w:style>
        </w:styles>"#
    );
    let styled_cell = |properties: &str, style: &str, text: &str| {
        format!(
            r#"<w:tc><w:tcPr>{properties}</w:tcPr><w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>"#
        )
    };
    let body = format!(
        r#"<w:tbl>
            <w:tr><w:trPr><w:tblHeader/></w:trPr>
                {}<w:tc><w:p><w:r><w:t>Attr</w:t></w:r></w:p></w:tc>
            </w:tr>
            <w:tr>
                {}<w:tc><w:p><w:r><w:t>Value</w:t></w:r></w:p></w:tc>
            </w:tr>
        </w:tbl>"#,
        styled_cell(TWO_COLUMNS, "BannerHeading", "Banner"),
        styled_cell(TWO_COLUMNS, "Callout", "Merged body"),
    );
    let result = extract(&build_docx_with_styles(&body, None, Some(&styles)), OutputFormat::Plain);

    let grid = grids(&result)[0];
    let cell = |row: u32, col: u32| {
        grid.cells
            .iter()
            .find(|cell| cell.row == row && cell.col == col)
            .unwrap_or_else(|| panic!("no grid cell at ({row}, {col}): {grid:?}"))
    };
    let banner = cell(0, 0);
    assert_eq!((banner.row_span, banner.col_span), (1, 2));
    assert!(banner.is_header);
    assert_eq!(banner.heading_level, Some(2));
    assert_eq!(banner.style_name.as_deref(), Some("heading 2"));

    let attr = cell(0, 2);
    assert!(attr.is_header);
    assert_eq!(attr.heading_level, None);
    assert_eq!(attr.style_name, None);

    let merged_body = cell(1, 0);
    assert_eq!((merged_body.row_span, merged_body.col_span), (1, 2));
    assert!(!merged_body.is_header);
    assert_eq!(merged_body.heading_level, None);
    assert_eq!(merged_body.style_name.as_deref(), Some("Callout"));
}

/// A table that declares no header row keeps its first row as the Markdown header, merged or not.
#[test]
fn should_not_add_an_empty_markdown_header_to_a_merged_table() {
    let result = extract(&build_docx(&merged_table(), None), OutputFormat::Markdown);

    assert!(
        result.content.starts_with("| Item | Detail | Price |\n| --- |"),
        "{}",
        result.content
    );
}

/// A two-column block merged over three rows, a continuation with nothing to continue, and the
/// columns a row leaves empty with `w:gridBefore`, which are separate blank cells.
#[test]
fn should_end_a_vertical_merge_run_at_the_first_cell_that_does_not_continue_it() {
    let block = format!("{TWO_COLUMNS}{RESTART}");
    let covered = format!("{TWO_COLUMNS}{CONTINUE}");
    let body = format!(
        "<w:tbl><w:tr>{}{}</w:tr><w:tr>{}{}</w:tr><w:tr>{}{}</w:tr><w:tr>{}{}</w:tr>\
         <w:tr><w:trPr><w:gridBefore w:val=\"2\"/></w:trPr>{}</w:tr></w:tbl>",
        cell(&block, &["Block"]),
        cell("", &["a"]),
        cell(&covered, &[""]),
        cell("", &["b"]),
        cell(&covered, &[""]),
        cell("", &["c"]),
        cell(TWO_COLUMNS, &["After"]),
        cell(CONTINUE, &[""]),
        cell("", &["Last"]),
    );
    let result = extract(&build_docx(&body, None), OutputFormat::Plain);

    assert_eq!(
        spans(grids(&result)[0]),
        vec![
            (0, 0, 3, 2, "Block"),
            (0, 2, 1, 1, "a"),
            (1, 2, 1, 1, "b"),
            (2, 2, 1, 1, "c"),
            (3, 0, 1, 2, "After"),
            (3, 2, 1, 1, ""),
            (4, 0, 1, 1, ""),
            (4, 1, 1, 1, ""),
            (4, 2, 1, 1, "Last"),
        ]
    );
}

#[test]
fn should_report_a_vertical_merge_with_no_column_span() {
    let body = table(&[
        vec![cell(RESTART, &["Down"]), cell("", &["a"])],
        vec![cell(CONTINUE, &[""]), cell("", &["b"])],
    ]);
    let result = extract(&build_docx(&body, None), OutputFormat::Plain);

    assert_eq!(
        spans(grids(&result)[0]),
        vec![(0, 0, 2, 1, "Down"), (0, 1, 1, 1, "a"), (1, 1, 1, 1, "b")]
    );
}

#[test]
fn should_not_extend_a_vertical_merge_with_a_continuation_of_another_width() {
    let body = table(&[
        vec![cell(&format!("{TWO_COLUMNS}{RESTART}"), &["Wide"])],
        vec![cell(CONTINUE, &[""]), cell("", &["b"])],
    ]);
    let result = extract(&build_docx(&body, None), OutputFormat::Plain);

    assert_eq!(
        spans(grids(&result)[0]),
        vec![(0, 0, 1, 2, "Wide"), (1, 0, 1, 1, ""), (1, 1, 1, 1, "b")]
    );
}

#[test]
fn should_report_spans_of_a_header_table() {
    let body = r#"<w:p><w:r><w:t>Body</w:t></w:r></w:p><w:sectPr><w:headerReference xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" w:type="default" r:id="h1"/></w:sectPr>"#;
    let header = table(&[
        vec![cell(TWO_COLUMNS, &["Title"])],
        vec![cell("", &["Left"]), cell("", &["Right", "Side"])],
    ]);
    let result = extract(&build_docx(body, Some(&header)), OutputFormat::Html);

    assert_eq!(
        spans(grids(&result)[0]),
        vec![(0, 0, 1, 2, "Title"), (1, 0, 1, 1, "Left"), (1, 1, 1, 1, "Right\nSide"),]
    );
}

fn multi_paragraph_table() -> String {
    table(&[
        vec![cell("", &["Newspapers"]), cell("", &["Radio stations"])],
        vec![
            cell("", &["Daily One", "", "Morning Post", "Evening Star", ""]),
            cell("", &["Radio A"]),
        ],
    ])
}

#[test]
fn should_keep_a_line_break_between_the_paragraphs_of_a_cell() {
    let bytes = build_docx(&multi_paragraph_table(), None);
    let names = "Daily One\nMorning Post\nEvening Star";
    for (format, expected) in [
        (
            OutputFormat::Markdown,
            "| Daily One<br>Morning Post<br>Evening Star | Radio A |",
        ),
        (OutputFormat::Plain, "Daily One\nMorning Post\nEvening Star Radio A"),
        (OutputFormat::Html, "<td>Daily One<br>Morning Post<br>Evening Star</td>"),
    ] {
        let result = extract(&bytes, format.clone());

        assert_eq!(result.tables[0].cells[1][0], names, "{format:?}");
        assert_eq!(grids(&result)[0].cells[2].content, names, "{format:?}");
        assert!(result.content.contains(expected), "{format:?}: {}", result.content);
        let markdown = xberg::table_to_markdown(&result.tables[0]);
        assert!(
            markdown.contains("| Daily One<br>Morning Post<br>Evening Star |"),
            "{markdown}"
        );
    }
}

/// Djot has no line break inside a pipe-table cell, so the paragraphs of a cell are written
/// apart by a space rather than a literal `<br>`.
#[test]
fn should_write_a_cell_line_break_in_djot_as_a_space() {
    let result = extract(&build_docx(&multi_paragraph_table(), None), OutputFormat::Djot);

    assert!(
        result
            .content
            .contains("| Daily One Morning Post Evening Star | Radio A |"),
        "{}",
        result.content
    );
    assert!(!result.content.contains("<br>"), "{}", result.content);

    let power = r#"<w:tc><w:p><w:r><w:t>Count</w:t></w:r></w:p><w:p/><w:p><w:r><w:t>10</w:t></w:r><w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:t>6</w:t></w:r></w:p></w:tc>"#;
    let body = table(&[vec![cell("", &["Head"])], vec![power.to_string()]]);
    let result = extract(&build_docx(&body, None), OutputFormat::Djot);

    assert!(result.content.contains("| Count 10^6^ |"), "{}", result.content);
}

/// A cell with a script or an equation is rendered from its annotations, which must still point
/// at their text after the paragraphs before it.
#[test]
fn should_keep_a_script_in_place_after_a_cell_line_break() {
    let power = r#"<w:tc><w:p><w:r><w:t>Count</w:t></w:r></w:p><w:p/><w:p><w:r><w:t>10</w:t></w:r><w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:t>6</w:t></w:r></w:p></w:tc>"#;
    let body = table(&[vec![cell("", &["Head"])], vec![power.to_string()]]);
    let result = extract(&build_docx(&body, None), OutputFormat::Markdown);

    assert_eq!(result.tables[0].cells[1][0], "Count\n106");
    assert!(
        result.content.contains("| Count<br>10<sup>6</sup> |"),
        "{}",
        result.content
    );
}

#[test]
fn should_add_no_line_for_a_paragraph_of_formatted_whitespace() {
    let spaced = r#"<w:tc><w:p><w:r><w:t>One</w:t></w:r></w:p><w:p><w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">  </w:t></w:r></w:p><w:p><w:r><w:t>Two</w:t></w:r></w:p></w:tc>"#;
    let body = table(&[vec![cell("", &["Head"])], vec![spaced.to_string()]]);
    for format in [OutputFormat::Markdown, OutputFormat::Plain] {
        let result = extract(&build_docx(&body, None), format.clone());

        assert_eq!(result.tables[0].cells[1][0], "One\nTwo", "{format:?}");
    }
}

/// `<w:p/>` leaves the cell with no paragraph, as padding does, but the source merged it.
#[test]
fn should_keep_the_span_of_an_authored_empty_cell() {
    let empty = format!("<w:tc><w:tcPr>{TWO_COLUMNS}</w:tcPr><w:p/></w:tc>");
    let body = table(&[vec![cell("", &["a"]), cell("", &["b"])], vec![empty]]);
    let result = extract(&build_docx(&body, None), OutputFormat::Plain);

    assert_eq!(
        spans(grids(&result)[0]),
        vec![(0, 0, 1, 1, "a"), (0, 1, 1, 1, "b"), (1, 0, 1, 2, "")]
    );
}

#[test]
fn should_not_split_an_equation_at_a_newline_in_its_text() {
    let equation = r#"<w:tc><w:p><m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><m:t>a&#10;b</m:t></m:r></m:oMath></w:p></w:tc>"#;
    let body = table(&[vec![cell("", &["Head"])], vec![equation.to_string()]]);
    let result = extract(&build_docx(&body, None), OutputFormat::Markdown);

    assert_eq!(result.tables[0].cells[1][0], "$a b$");
    assert!(result.content.contains("| $a b$ |"), "{}", result.content);
}

#[test]
fn should_keep_the_spans_of_a_table_whose_rows_differ_in_width() {
    let body = table(&[vec![cell(TWO_COLUMNS, &["A"])], vec![cell("", &["B"])]]);
    let result = extract(&build_docx(&body, None), OutputFormat::Html);

    assert_eq!(result.tables[0].cells, vec![vec!["A", ""], vec!["B", ""]]);
    assert_eq!(spans(grids(&result)[0]), vec![(0, 0, 1, 2, "A"), (1, 0, 1, 1, "B")]);
    assert!(
        result.content.contains(r#"<td colspan="2">A</td>"#),
        "{}",
        result.content
    );
}

/// A `.docx` whose first-page and default headers are two parts with the same XML.
fn build_docx_with_identical_headers(header: &str) -> Vec<u8> {
    let content_types = r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
    let body = r#"<w:p><w:r><w:t>Body</w:t></w:r></w:p><w:sectPr><w:headerReference w:type="default" r:id="h1"/><w:headerReference w:type="first" r:id="h2"/><w:titlePg/></w:sectPr>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="h1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/><Relationship Id="h2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header2.xml"/></Relationships>"#;
    let mut buffer = Vec::new();
    let mut zip = ZipWriter::new(std::io::Cursor::new(&mut buffer));
    for (name, xml) in [
        ("[Content_Types].xml", content_types.to_string()),
        (
            "word/document.xml",
            format!(
                r#"<w:document {W} xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body>{body}</w:body></w:document>"#
            ),
        ),
        ("word/header1.xml", format!("<w:hdr {W}>{header}</w:hdr>")),
        ("word/header2.xml", format!("<w:hdr {W}>{header}</w:hdr>")),
        ("word/_rels/document.xml.rels", rels.to_string()),
    ] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    buffer
}

/// Two header parts with the same XML are written once, so they are charged once against
/// `max_table_cells`: two cells and one padded position here, three in all.
#[test]
fn should_charge_identical_header_copies_once() {
    let header = table(&[
        vec![cell(r#"<w:gridSpan w:val="2"/>"#, &["Wide"])],
        vec![cell("", &["Narrow"])],
    ]);
    let config = ExtractionConfig {
        use_cache: false,
        include_document_structure: true,
        security_limits: Some(xberg::extractors::security::SecurityLimits {
            max_table_cells: 5,
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = extract_bytes_document_blocking(&build_docx_with_identical_headers(&header), WORD_MIME_TYPE, &config)
        .expect("extraction must succeed");

    assert!(
        result.processing_warnings.is_empty(),
        "{:?}",
        result.processing_warnings
    );
    let tables = result
        .document
        .as_ref()
        .expect("document structure")
        .nodes
        .iter()
        .filter(|node| matches!(node.content, NodeContent::Table { .. }))
        .count();
    assert_eq!(tables, 1);
}
