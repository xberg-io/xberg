use super::*;
use crate::core::config::ContentFilterConfig;
use crate::pdf::hierarchy::SegmentData;
use crate::pdf::structure::types::{PdfLine, PdfParagraph};

fn paragraph(text: &str, (left, bottom, right, top): (f32, f32, f32, f32)) -> PdfParagraph {
    let segment = SegmentData {
        vertical_writing: false,
        text: text.to_string(),
        x: left,
        y: bottom,
        width: right - left,
        height: top - bottom,
        font_size: 12.0,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: bottom,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    };
    PdfParagraph {
        text: String::new(),
        lines: vec![PdfLine {
            native_scripts: Vec::new(),
            segments: vec![segment],
            baseline_y: Some(bottom),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        }],
        dominant_font_size: 12.0,
        heading_level: None,
        is_bold: false,
        is_list_item: false,
        is_code_block: false,
        is_formula: false,
        is_page_furniture: false,
        layout_class: None,
        layout_region_path: None,
        ocr_source_spans: Vec::new(),
        caption_for: None,
        block_bbox: Some((left, bottom, right, top)),
        word_count: text.split_whitespace().count(),
    }
}

fn body_text(index: usize) -> &'static str {
    match index {
        0 => "The harbour committee recorded exactly one hundred arrivals for the southern market this evening.",
        1 => "The orchard committee recorded exactly one hundred shipments for the northern market this morning.",
        _ => "The railway committee recorded exactly one hundred departures for the western market this afternoon.",
    }
}

fn text(paragraph: &PdfParagraph) -> String {
    paragraph
        .lines
        .iter()
        .flat_map(|line| &line.segments)
        .map(|segment| segment.text.as_str())
        .collect()
}

/// A page recognition read from a raster stores its paragraphs in raster pixels (here
/// 2x the 612x792pt page). The furniture pass must still see the header and the footer
/// in the band it knows: the header survives because it is included, the footer goes.
#[test]
fn raster_scaled_fallback_keeps_the_header_and_drops_the_footer() {
    let page_numbers = [1u32, 2, 3];
    let raster: ahash::AHashMap<u32, (u32, u32)> = page_numbers.iter().map(|&page| (page, (1224, 1584))).collect();
    let mut pages: Vec<Vec<PdfParagraph>> = page_numbers
        .iter()
        .map(|&page_number| {
            vec![
                paragraph("ACME ANNUAL REPORT 2026", (100.0, 1500.0, 800.0, 1520.0)),
                paragraph(body_text(page_number as usize - 1), (100.0, 700.0, 1100.0, 800.0)),
                paragraph(
                    &format!("CONFIDENTIAL - PAGE {page_number}"),
                    (100.0, 40.0, 500.0, 60.0),
                ),
            ]
        })
        .collect();
    let header_bbox = pages[0][0].block_bbox;

    strip_fallback_furniture_in_page_points(
        &mut pages,
        &page_numbers,
        &raster,
        |_| (612.0, 792.0),
        &[792.0; 3],
        &ContentFilterConfig {
            include_headers: true,
            include_footers: false,
            ..Default::default()
        },
    );

    for page in &pages {
        assert!(
            page.iter().any(|paragraph| text(paragraph).contains("ACME")),
            "include_headers keeps the running header: {:?}",
            page.iter().map(text).collect::<Vec<_>>()
        );
        assert!(
            !page.iter().any(|paragraph| text(paragraph).contains("CONFIDENTIAL")),
            "the excluded footer must be stripped: {:?}",
            page.iter().map(text).collect::<Vec<_>>()
        );
        assert!(
            page.iter().any(|paragraph| text(paragraph).contains("committee")),
            "body text must survive"
        );
    }
    assert_eq!(
        pages[0][0].block_bbox, header_bbox,
        "the surviving header geometry must be back in the raster frame"
    );
}

/// #3898: the mixed route hands the document-global heuristic raster-pixel paragraphs
/// (300 dpi, 2550x3300 for a 612x792pt page) with page heights in points. Read against
/// 792pt, a form line at pixel y 1600 sits in the top band, so repeating on every page
/// it was dropped as running furniture from all but the first.
#[test]
fn heuristic_furniture_pass_keeps_a_repeated_body_line_read_from_a_raster() {
    let page_numbers = [1u32, 2, 3, 4];
    let raster: ahash::AHashMap<u32, (u32, u32)> = page_numbers.iter().map(|&page| (page, (2550, 3300))).collect();
    let pages: Vec<Vec<PdfParagraph>> = page_numbers
        .iter()
        .map(|&page_number| {
            let mut heading = paragraph(
                &format!("Intake Section {page_number}"),
                (300.0, 2700.0, 1500.0, 2760.0),
            );
            heading.heading_level = Some(2);
            vec![
                heading,
                paragraph(body_text(page_number as usize - 1), (300.0, 2400.0, 2250.0, 2600.0)),
                paragraph("Field 4:", (300.0, 1600.0, 600.0, 1640.0)),
            ]
        })
        .collect();
    let config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Markdown,
        content_filter: Some(ContentFilterConfig::default()),
        ..ExtractionConfig::default()
    };

    let doc = heuristically_restructured_ocr_pages_with_furniture_strip(&pages, &[], &config, |pages, filter| {
        strip_fallback_furniture_in_page_points(pages, &page_numbers, &raster, |_| (612.0, 792.0), &[792.0; 4], filter);
    })
    .expect("pages that already carry headings are assembled once the furniture pass ran");

    let plain = crate::rendering::render_plain(&doc);
    assert_eq!(plain.matches("Field 4:").count(), 4, "{plain}");
    assert_eq!(plain.matches("Intake Section").count(), 4, "{plain}");
}

/// The structure pass keeps a repeated foot line of more than 80 letters and digits in the document, on the footer
/// layer that no page prints. An added page prints it.
#[test]
fn a_long_repeated_foot_line_prints_when_its_page_keeps_its_margins() {
    let line = "Minutes of the harbour board and its working groups for moorings, dredging, storage and ferry services";
    let pages: Vec<Vec<PdfParagraph>> = (0..3)
        .map(|index| {
            vec![
                paragraph(body_text(index), (72.0, 600.0, 540.0, 700.0)),
                paragraph(body_text(index), (72.0, 350.0, 540.0, 450.0)),
                paragraph(line, (72.0, 30.0, 540.0, 40.0)),
            ]
        })
        .collect();
    let config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Markdown,
        ..ExtractionConfig::default()
    };
    let doc = heuristically_restructured_ocr_pages_with_furniture_strip(&pages, &[], &config, |_, _| {})
        .expect("the pass keeps each letter of the pages");
    let mut split = split_document_global_ocr_structure_by_page(doc, &[1, 2, 3]);
    assert_eq!(split.len(), 3);
    for page in split.values_mut() {
        assert!(!crate::rendering::render_plain(page).contains(line));
        textless_pages::margins_to_body(page);
        assert_eq!(crate::rendering::render_plain(page).matches(line).count(), 1);
    }
}
