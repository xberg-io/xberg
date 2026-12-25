//! Regressions #4927 and #4928: pages with sideways stamps or labels, and a sideways line in
//! the gutter between two columns.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::{extract_bytes_document_blocking, get_test_file_path, skip_if_missing};
use xberg::core::config::{ExtractionConfig, OutputFormat, PageConfig};

fn markdown_page(relative: &str, page: u32) -> Option<String> {
    if skip_if_missing(relative) {
        return None;
    }
    let bytes = std::fs::read(get_test_file_path(relative)).expect("read public fixture");
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr_mode: xberg::OcrMode::Disabled,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..ExtractionConfig::default()
    };
    let document = extract_bytes_document_blocking(&bytes, "application/pdf", &config).expect("pdf extraction");
    Some(
        document
            .pages
            .expect("page extraction requested")
            .into_iter()
            .find(|entry| entry.page_number == page)
            .unwrap_or_else(|| panic!("missing page {page} of {relative}"))
            .content,
    )
}

fn position(text: &str, needle: &str) -> usize {
    text.find(needle)
        .unwrap_or_else(|| panic!("missing {needle:?} in extracted page:\n{text}"))
}

#[test]
fn issue_982_sideways_stamp_keeps_the_front_matter_together() {
    let Some(content) = markdown_page("vendored/pdfplumber/pdf/issue-982-example.pdf", 1) else {
        return;
    };
    let anchors = [
        "Creativity in Machine Learning",
        "Martin Thoma",
        "E-Mail: info@martin-thoma.de",
        "Abstract—Recent machine learning techniques can be modified",
        "This paper gives a high level overview",
        "I. INTRODUCTION",
        "w<sub>0</sub>",
    ];
    let positions: Vec<usize> = anchors.iter().map(|anchor| position(&content, anchor)).collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "front matter must precede the figure labels: {positions:?}\n{content}"
    );
}

#[test]
fn pdfa_042_page_11_form_lines_keep_source_order() {
    let Some(content) = markdown_page("pdf/pdfa_042.pdf", 11) else {
        return;
    };
    let anchors = ["Job Number:", "Account:", "Project:", "Received:"];
    let positions: Vec<usize> = anchors.iter().map(|anchor| position(&content, anchor)).collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "form lines must keep source order: {positions:?}\n{content}"
    );
    let label_32 = position(&content, "3.2");
    assert!(
        positions[1] < label_32 && label_32 < positions[2],
        "the sideways margin label 3.2 belongs beside Account, between Account and Project: {positions:?} at {label_32}\n{content}"
    );
}

#[test]
fn nist_sp811_page_38_subscripts_stay_with_their_symbols() {
    let Some(content) = markdown_page("pdf/regression_pages/nist-sp811-2008-p38.pdf", 1) else {
        return;
    };
    for expected in [
        "*r*<sub>C</sub> = *x*<sub>C</sub>/(1 − *x*<sub>C</sub>)",
        "*n*<sub>C</sub> / *n*",
    ] {
        assert!(
            content.contains(expected),
            "subscript C must stay inline in {expected:?}:\n{content}"
        );
    }
    assert!(
        !content.contains("\nC C\n"),
        "subscripts printed on their own line:\n{content}"
    );
}

#[test]
fn sideways_gutter_line_4928_prints_outside_both_columns() {
    let document = |sideways: &str, title_footer: bool| -> Vec<u8> {
        let left = [
            "The committee met in the north hall",
            "and heard the report of the year.",
            "Spending on the library rose again",
            "while the pool stayed closed for",
            "repairs to the roof and the pumps.",
            "Members asked for a new schedule",
            "before the end of the autumn term.",
            "The chair will bring a draft back",
            "at the next meeting in November.",
            "No other business was raised.",
        ];
        let right = [
            "Visitors may park behind the hall",
            "on weekdays after half past five.",
            "The side door is locked at night.",
            "Please sign the book at the desk",
            "and take a badge from the tray.",
            "Return the badge when you leave.",
            "Coffee is served in the lobby.",
            "Minutes are posted each Friday.",
            "Copies cost ten cents a page.",
            "The office is closed on Sunday.",
        ];
        let line = |x: i32, y: i32, text: &str| format!("BT /F1 9 Tf {x} {y} Td ({text}) Tj ET");
        let mut body: Vec<String> = Vec::new();
        if title_footer {
            body.push("BT /F1 14 Tf 60 760 Td (FULL WIDTH TITLE SPANNING BOTH COLUMNS OF THE PAGE) Tj ET".into());
        }
        for (x, column) in [(72, left), (290, right)] {
            for (index, text) in column.iter().enumerate() {
                body.push(line(x, 700 - 12 * index as i32, text));
            }
        }
        if title_footer {
            body.push("BT /F1 8 Tf 60 540 Td (FULL WIDTH FOOTER SPANNING BOTH COLUMNS OF THE PAGE) Tj ET".into());
        }
        body.push(sideways.to_string());
        let stream = body.join("\n").into_bytes();
        let objects: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
               /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_vec(),
            [
                format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes(),
                stream,
                b"\nendstream".to_vec(),
            ]
            .concat(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        ];
        let mut pdf = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (number, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n", number + 1).as_bytes());
            pdf.extend_from_slice(object);
            pdf.extend_from_slice(b"\nendobj\n");
        }
        let start = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for offset in offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        pdf
    };
    let extract = |pdf: Vec<u8>, format: OutputFormat| -> String {
        let config = ExtractionConfig {
            use_cache: false,
            output_format: format,
            ocr_mode: xberg::OcrMode::Disabled,
            ..ExtractionConfig::default()
        };
        let content = extract_bytes_document_blocking(&pdf, "application/pdf", &config)
            .expect("synthetic PDF extracts")
            .content;
        content.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let right_paragraph = "Visitors may park behind the hall on weekdays after half past five. The side door is locked at night. Please sign the book at the desk and take a badge from the tray. Return the badge when you leave. Coffee is served in the lobby. Minutes are posted each Friday. Copies cost ten cents a page. The office is closed on Sunday.";
    let left_paragraph = "The committee met in the north hall and heard the report of the year. Spending on the library rose again while the pool stayed closed for repairs to the roof and the pumps. Members asked for a new schedule before the end of the autumn term. The chair will bring a draft back at the next meeting in November. No other business was raised.";
    for title_footer in [false, true] {
        for sideways in [
            "BT /F1 8 Tf 0 -1 1 0 270 732 Tm (ARCHIVE COPY 0007) Tj ET",
            "BT /F1 8 Tf 0 1 -1 0 270 630 Tm (ARCHIVE COPY 0007) Tj ET",
        ] {
            for format in [OutputFormat::Markdown, OutputFormat::Plain] {
                let control = extract(document("", title_footer), format.clone());
                let with = extract(document(sideways, title_footer), format.clone());
                assert!(control.contains(left_paragraph), "{format:?}: control left:\n{control}");
                assert!(
                    control.contains(right_paragraph),
                    "{format:?}: control right:\n{control}"
                );
                if title_footer {
                    assert!(
                        control.contains("FULL WIDTH TITLE SPANNING BOTH COLUMNS OF THE PAGE"),
                        "{format:?}: control title:\n{control}"
                    );
                    assert!(
                        control.contains("FULL WIDTH FOOTER SPANNING BOTH COLUMNS OF THE PAGE"),
                        "{format:?}: control footer:\n{control}"
                    );
                }
                assert!(
                    with.contains(left_paragraph),
                    "{format:?}: {sideways} split left column:\n{with}"
                );
                assert!(
                    with.contains(right_paragraph),
                    "{format:?}: {sideways} split right column:\n{with}"
                );
                let line = "ARCHIVE COPY 0007";
                assert!(with.contains(line), "{format:?}: turned line missing:\n{with}");
                let without_line = with
                    .replacen(&format!("{line} "), "", 1)
                    .replacen(&format!(" {line}"), "", 1);
                assert_eq!(
                    without_line, control,
                    "{format:?}: page order changed apart from line:\n{with}"
                );
                assert!(
                    with.starts_with(&format!("{line} ")) || with.ends_with(&format!(" {line}")),
                    "{format:?}: {sideways} with title/footer={title_footer} must print before or after both columns:\n{with}"
                );
            }
        }
    }
}
