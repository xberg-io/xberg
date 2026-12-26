use super::*;
use crate::core::config::OutputFormat;
use crate::types::internal_builder::InternalDocumentBuilder;

fn sample() -> InternalDocument {
    let mut builder = InternalDocumentBuilder::new("docx");
    builder.push_heading(1, "Stock report", Some(1), None);
    builder.push_paragraph("The first paragraph.", vec![], Some(1), None);
    builder.push_footnote_ref("1", "note", Some(1));
    builder.push_list(false);
    builder.push_list_item("One list entry.", false, vec![], Some(1), None);
    builder.end_list();
    let cells = vec![vec!["Name".to_string()], vec!["Bolt".to_string()]];
    builder.push_table_from_cells_with_header(&cells, true, None, Some(2), None);
    builder.push_paragraph("The last paragraph.", vec![], Some(2), None);
    builder.push_footnote_definition("The note text.", "note", Some(2));
    builder.build()
}

#[test]
fn every_range_slices_to_the_rendered_text_of_its_element() {
    let mut resolved = sample();
    resolve_relationships(&mut resolved);
    let rendered = crate::rendering::render_plain(&resolved);
    let result = derive_extraction_result(sample(), true, OutputFormat::Plain);
    assert_eq!(result.content, rendered);

    let map = result.plain_source_map.as_ref().expect("a source map");
    assert!(map.matches(&result.content));
    let slices: Vec<(&str, Option<u32>, Option<u8>)> = map
        .spans
        .iter()
        .map(|span| (&result.content[span.start..span.end], span.page, span.heading_level))
        .collect();
    assert_eq!(
        slices,
        [
            ("Stock report", Some(1), Some(1)),
            ("The first paragraph.[^1]", Some(1), None),
            ("One list entry.", Some(1), None),
            (crate::rendering::render_plain(&table_only()).as_str(), Some(2), None),
            ("The last paragraph.", Some(2), None),
        ]
    );
    assert!(map.spans.iter().all(|span| span.node_index.is_some()));
}

fn table_only() -> InternalDocument {
    let mut builder = InternalDocumentBuilder::new("docx");
    let cells = vec![vec!["Name".to_string()], vec!["Bolt".to_string()]];
    builder.push_table_from_cells_with_header(&cells, true, None, None, None);
    builder.build()
}

#[test]
fn a_document_without_elements_has_no_map() {
    let mut document = InternalDocument::new("plugin");
    document.pre_rendered_content = Some("Text from a plugin.".to_string());

    let result = derive_extraction_result(document, false, OutputFormat::Plain);

    assert_eq!(result.content, "Text from a plugin.");
    assert!(result.plain_source_map.is_none());
}

#[test]
fn a_formatted_rendering_records_the_byte_range_of_each_page() {
    for (format, first, second) in [
        (OutputFormat::Markdown, "# One\n\nSame body.", "# Two\n\nSame body."),
        (OutputFormat::Djot, "# One\n\nSame body.", "# Two\n\nSame body."),
        (
            OutputFormat::Html,
            "<h1>One</h1>\n<p>Same body.</p>",
            "<h1>Two</h1>\n<p>Same body.</p>",
        ),
    ] {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_heading(1, "One", Some(1), None);
        builder.push_paragraph("Same body.", vec![], Some(1), None);
        builder.push_heading(1, "Two", Some(2), None);
        builder.push_paragraph("Same body.", vec![], Some(2), None);

        let result = derive_extraction_result(builder.build(), false, format);

        let formatted = result.formatted_content.as_deref().expect("a rendering");
        let map = result.plain_source_map.as_ref().expect("a source map");
        let boundaries = map.formatted_page_boundaries(formatted).expect("recorded pages");
        let pages: Vec<(u32, &str)> = boundaries
            .iter()
            .map(|b| (b.page_number, formatted[b.byte_start..b.byte_end].trim()))
            .collect();
        assert_eq!(pages, [(1, first), (2, second)]);
        assert_eq!(boundaries[0].byte_start, 0);
        assert_eq!(boundaries[1].byte_end, formatted.len());
    }
}

#[test]
fn a_rendering_with_an_element_of_no_page_records_no_pages() {
    let mut builder = InternalDocumentBuilder::new("pdf");
    builder.push_heading(1, "One", Some(1), None);
    builder.push_paragraph("Text of no page.", vec![], None, None);
    builder.push_heading(1, "Two", Some(2), None);

    let result = derive_extraction_result(builder.build(), false, OutputFormat::Markdown);

    let formatted = result.formatted_content.as_deref().expect("a rendering");
    let map = result.plain_source_map.as_ref().expect("a source map");
    assert!(map.formatted_page_boundaries(formatted).is_none());
}

#[test]
fn a_markdown_rendering_records_the_byte_range_of_each_element() {
    let mut builder = InternalDocumentBuilder::new("docx");
    builder.push_heading(1, "One", Some(1), None);
    builder.push_paragraph("Same body.", vec![], Some(1), None);
    builder.push_list(false);
    builder.push_list_item("One list entry.", false, vec![], Some(1), None);
    builder.end_list();
    let cells = vec![vec!["Name".to_string()], vec!["Bolt".to_string()]];
    builder.push_table_from_cells_with_header(&cells, true, None, Some(2), None);
    builder.push_paragraph("Same body.", vec![], Some(2), None);

    let result = derive_extraction_result(builder.build(), true, OutputFormat::Markdown);

    let formatted = result.formatted_content.as_deref().expect("a rendering");
    let map = result.plain_source_map.as_ref().expect("a source map");
    let spans = map.formatted_element_spans(formatted).expect("recorded elements");
    let slices: Vec<&str> = spans.iter().map(|span| &formatted[span.start..span.end]).collect();
    let table = crate::rendering::render_markdown(&table_only());
    assert_eq!(
        slices,
        [
            "# One",
            "Same body.",
            "- One list entry.",
            table.trim_end(),
            "Same body."
        ]
    );
    assert!(spans.iter().all(|span| span.node_index.is_some()));
    assert!(map.formatted_element_spans("Rewritten.").is_none());
}

#[test]
fn a_markdown_rendering_without_a_document_structure_records_no_elements() {
    let result = derive_extraction_result(sample(), false, OutputFormat::Markdown);

    let formatted = result.formatted_content.as_deref().expect("a rendering");
    let map = result.plain_source_map.as_ref().expect("a source map");
    assert!(map.formatted_element_spans(formatted).is_none());
}
