#![cfg(feature = "pdf")]

//! GH#4674: a long running header or footer is retained by `retain_page_furniture_safely`
//! instead of being deleted, but must stay on its header/footer layer so it neither
//! becomes body text nor repeats in Markdown. Short running lines stay deleted.

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::types::document_structure::{ContentLayer, DocumentStructure};
use xberg::{ContentFilterConfig, ExtractedDocument, ExtractionConfig, OutputFormat};

const LONG_HEADER: &str = "Annual Maintenance Handbook Revision Seven Volume Two Hydraulic Systems and Pumps Chapter Nine Appendix of the Plant Operations Manual";
const LONG_FOOTER: &str = "Internal circulation only see the cover sheet for terms";
const SHORT_HEADER: &str = "Annual Maintenance Handbook Revision Seven";
const SHORT_FOOTER: &str = "Internal circulation only";
const BUDGET_FOOTER: &str = "Confidential draft for internal review only distribution is restricted to the engineering team and authorized reviewers";

const PAGES: usize = 10;

fn body_lines(page: usize, dense: bool) -> Vec<String> {
    let mut lines = vec![
        format!("Page {page}. The pump housing is bolted to the frame with four bolts of grade {page}."),
        format!("Tighten each bolt to {page}0 newton metres and check the gasket for cracks."),
    ];
    if dense {
        for row in 1..=4 {
            lines.push(format!(
                "Inspection row {row} on page {page} records the valve clearance and the bearing temperature."
            ));
        }
    }
    lines
}

fn furniture_pdf(header: &str, footer: &str, dense: bool) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut kids = Vec::new();
    for n in 1..=PAGES {
        let body = body_lines(n, dense);
        let mut lines = vec![(8, 56, 770, header.to_owned()), (10, 56, 40, footer.to_owned())];
        for (index, line) in body.iter().enumerate() {
            lines.push((10, 56, 600 - 20 * index as i32, line.clone()));
        }
        let stream: String = lines
            .iter()
            .map(|(size, x, y, text)| format!("BT /F1 {size} Tf {x} {y} Td ({text}) Tj ET\n"))
            .collect();
        objects.push(format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()));
        let content_number = objects.len();
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content_number} 0 R \
             /Resources << /Font << /F1 3 0 R >> >> >>"
        ));
        kids.push(format!("{} 0 R", objects.len()));
    }
    objects[1] = format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), kids.len());
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    out.into_bytes()
}

fn extract(pdf: &[u8], include_headers: bool, include_footers: bool) -> ExtractedDocument {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        include_document_structure: true,
        content_filter: Some(ContentFilterConfig {
            include_headers,
            include_footers,
            ..Default::default()
        }),
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config).expect("synthetic PDF extraction")
}

fn structure(document: &ExtractedDocument) -> &DocumentStructure {
    document.document.as_ref().expect("requested document structure")
}

fn nodes_containing<'a>(structure: &'a DocumentStructure, needle: &str) -> Vec<&'a xberg::types::DocumentNode> {
    structure
        .nodes
        .iter()
        .filter(|node| node.content.text().is_some_and(|text| text.contains(needle)))
        .collect()
}

fn assert_body_lines(document: &ExtractedDocument, structure: &DocumentStructure, dense: bool) {
    for n in 1..=PAGES {
        for line in body_lines(n, dense) {
            let nodes = nodes_containing(structure, &line);
            assert!(
                nodes.iter().any(|node| node.content_layer == ContentLayer::Body),
                "page {n} body line remains a body node: {nodes:?}"
            );
            assert_eq!(
                document.content.matches(&line).count(),
                1,
                "page {n} body line in Markdown"
            );
        }
    }
}

#[test]
fn long_running_header_and_footer_stay_on_furniture_layers_and_out_of_default_markdown() {
    let pdf = furniture_pdf(LONG_HEADER, LONG_FOOTER, false);
    for (include_headers, include_footers) in [(false, false), (true, false), (false, true), (true, true)] {
        let document = extract(&pdf, include_headers, include_footers);
        let structure = structure(&document);
        let headers = nodes_containing(structure, LONG_HEADER);
        let footers = nodes_containing(structure, LONG_FOOTER);
        let label = format!("include_headers={include_headers} include_footers={include_footers}");

        assert_eq!(headers.len(), PAGES, "{label}: one header node per page: {headers:?}");
        assert!(
            headers.iter().all(|node| node.content_layer == ContentLayer::Header),
            "{label}: long header stays on the header layer: {:?}",
            headers.iter().map(|node| node.content_layer).collect::<Vec<_>>()
        );
        let footer_behavior = if include_footers || !include_headers {
            "furniture"
        } else {
            "excluded"
        };
        if footer_behavior == "furniture" {
            assert_eq!(footers.len(), PAGES, "{label}: one footer node per page: {footers:?}");
            assert!(
                footers.iter().all(|node| node.content_layer == ContentLayer::Footer),
                "{label}: long footer stays on the footer layer: {:?}",
                footers.iter().map(|node| node.content_layer).collect::<Vec<_>>()
            );
        } else {
            assert!(
                footers.iter().all(|node| node.content_layer == ContentLayer::Footer),
                "{label}: excluded short footer is never body text: {:?}",
                footers.iter().map(|node| node.content_layer).collect::<Vec<_>>()
            );
        }
        assert_eq!(
            document.content.matches(LONG_HEADER).count(),
            if include_headers { PAGES } else { 0 },
            "{label}: Markdown header copies"
        );
        assert_eq!(
            document.content.matches(LONG_FOOTER).count(),
            if include_footers { PAGES } else { 0 },
            "{label}: Markdown footer copies"
        );
        assert_body_lines(&document, structure, false);
    }
}

#[test]
fn short_running_header_and_footer_remain_deleted_by_default() {
    let pdf = furniture_pdf(SHORT_HEADER, SHORT_FOOTER, true);
    for (include_headers, include_footers) in [(false, false), (true, true)] {
        let document = extract(&pdf, include_headers, include_footers);
        let structure = structure(&document);
        let headers = nodes_containing(structure, SHORT_HEADER);
        let footers = nodes_containing(structure, SHORT_FOOTER);
        let label = format!("include_headers={include_headers} include_footers={include_footers}");
        if include_headers {
            assert_eq!(headers.len(), PAGES, "{label}: short header retained when included");
            assert!(
                headers.iter().all(|node| node.content_layer == ContentLayer::Header),
                "{label}"
            );
        } else {
            assert!(
                headers.is_empty(),
                "{label}: short header deleted by default: {headers:?}"
            );
        }
        if include_footers {
            assert_eq!(footers.len(), PAGES, "{label}: short footer retained when included");
            assert!(
                footers.iter().all(|node| node.content_layer == ContentLayer::Footer),
                "{label}"
            );
        } else {
            assert!(
                footers.is_empty(),
                "{label}: short footer deleted by default: {footers:?}"
            );
        }
        assert_eq!(
            document.content.matches(SHORT_HEADER).count(),
            if include_headers { PAGES } else { 0 },
            "{label}: Markdown header copies"
        );
        assert_eq!(
            document.content.matches(SHORT_FOOTER).count(),
            if include_footers { PAGES } else { 0 },
            "{label}: Markdown footer copies"
        );
        assert_body_lines(&document, structure, true);
    }
}

/// A long repeated footer on only 6 of 10 pages is marked by the cross-page pass, not the
/// every-page margin classifier, and the page furniture budget would otherwise clear its
/// mark and turn the kept lines into body text.
#[test]
fn long_repeated_budget_furniture_keeps_its_furniture_layer() {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut kids = Vec::new();
    for n in 1..=PAGES {
        let mut stream = format!(
            "BT /F1 10 Tf 56 600 Td (Page {n}. The pump housing is bolted to the frame with four bolts of grade {n}.) Tj ET\n"
        );
        if n <= 6 {
            stream.push_str(&format!("BT /F1 10 Tf 56 40 Td ({BUDGET_FOOTER}) Tj ET\n"));
        }
        objects.push(format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()));
        let content_number = objects.len();
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content_number} 0 R \
             /Resources << /Font << /F1 3 0 R >> >> >>"
        ));
        kids.push(format!("{} 0 R", objects.len()));
    }
    objects[1] = format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), kids.len());
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    let document = extract(out.into_bytes().as_slice(), false, false);
    let structure = structure(&document);
    let footers = nodes_containing(structure, BUDGET_FOOTER);
    assert_eq!(footers.len(), 6, "one footer per page that carries it: {footers:?}");
    assert!(
        footers
            .iter()
            .filter(|node| node.page.is_some_and(|page| page >= 2))
            .all(|node| node.content_layer == ContentLayer::Footer),
        "the repeated footer stays on the footer layer: {:?}",
        footers
            .iter()
            .map(|node| (node.page, node.content_layer))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        document.content.matches(BUDGET_FOOTER).count(),
        1,
        "only the first kept copy is body"
    );
}
