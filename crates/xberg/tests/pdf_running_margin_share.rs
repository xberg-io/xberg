//! A running margin line on a packet of dense and short pages (#3688).
//!
//! A packet page is dense (about 38 lines of body text under the margin line) or short (four
//! form lines). The line is removed from the dense pages when it sits on every dense page and on
//! at least half of the pages that hold text. A short page can join the line to its form lines
//! in one paragraph: that page counts toward the share and keeps its words.
#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_uri_document_blocking;
use xberg::core::config::{ExtractionConfig, OutputFormat, PageConfig};

const LINE: &str = "Attachment B";
const WORDS: [&str; 12] = [
    "soil", "moisture", "sensor", "field", "yield", "water", "plant", "weather", "harvest", "seed", "nitrogen", "rain",
];

fn text_at(y: f32, text: &str) -> Vec<u8> {
    format!("BT /F1 11 Tf 71 {y} Td ({text}) Tj ET\n").into_bytes()
}

/// One page: the margin line when `with_line`, then body text when `dense`, else four form lines.
fn page(number: usize, with_line: bool, dense: bool, footer: bool) -> Vec<u8> {
    let mut content = Vec::new();
    if with_line {
        content.extend(text_at(if footer { 40.0 } else { 752.0 }, LINE));
    }
    if dense {
        for line in 0..38 {
            let words: Vec<&str> = (0..12)
                .map(|k| WORDS[(number * 7 + line * 3 + k * 5) % WORDS.len()])
                .collect();
            content.extend(text_at(712.0 - 14.0 * line as f32, &format!("{}.", words.join(" "))));
        }
    } else {
        for row in 0..4 {
            content.extend(text_at(672.0 - 30.0 * row as f32, &format!("Field {}: ____", row + 1)));
        }
    }
    content
}

/// A US Letter PDF with one content stream for each page.
fn build_pdf(pages: &[Vec<u8>]) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        Vec::new(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    let mut kids = Vec::new();
    for content in pages {
        let page_id = objects.len() + 1;
        kids.push(format!("{page_id} 0 R"));
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
                 /Resources << /Font << /F1 3 0 R >> >> >>",
                page_id + 1
            )
            .into_bytes(),
        );
        objects.push(
            [
                format!("<< /Length {} >>\nstream\n", content.len()).into_bytes(),
                content.clone(),
                b"endstream".to_vec(),
            ]
            .concat(),
        );
    }
    objects[1] = format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()).into_bytes();

    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        pdf.extend_from_slice(object);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in &offsets {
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

/// The pages (counted from 1) that still hold the margin line after extraction. A 12-page packet
/// has dense pages 2, 5 and 9; `carriers` are the pages that hold the line.
fn pages_keeping_the_line(label: &str, carriers: &[usize], footer: bool) -> Vec<usize> {
    let dense = [2, 5, 9];
    let pages: Vec<Vec<u8>> = (1..=12)
        .map(|number| page(number, carriers.contains(&number), dense.contains(&number), footer))
        .collect();
    // Per-call directory: the tests run in parallel and a shared path lets one overwrite the
    // fixture of another. The directory goes when `dir` drops, also when an assertion fails. ~keep
    let dir = tempfile::Builder::new()
        .prefix(&format!("running-margin-{label}-"))
        .tempdir()
        .expect("scratch dir");
    let path = dir.path().join("fixture.pdf");
    std::fs::write(&path, build_pdf(&pages)).expect("write fixture");
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        pages: Some(PageConfig {
            extract_pages: true,
            insert_page_markers: false,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };
    let result = extract_uri_document_blocking(&path, None, &config).expect("fixture must extract");
    let pages = result.pages.as_deref().expect("page text was requested");
    assert_eq!(pages.len(), 12, "every page is extracted");
    for number in [2, 5, 9] {
        assert!(
            pages[number - 1].content.contains("soil") || pages[number - 1].content.contains("water"),
            "dense page {number} keeps its body text: {}",
            pages[number - 1].content
        );
    }
    pages
        .iter()
        .enumerate()
        .filter(|(_, page)| page.content.contains(LINE))
        .map(|(index, _)| index + 1)
        .collect()
}

const DENSE: [usize; 3] = [2, 5, 9];

fn with_dense(extra: &[usize]) -> Vec<usize> {
    let mut carriers = DENSE.to_vec();
    carriers.extend_from_slice(extra);
    carriers.sort_unstable();
    carriers
}

/// The line on all 12 pages leaves the three dense pages. The nine short pages join it to their
/// form lines, count toward the share and keep their words.
#[test]
fn a_line_on_every_page_leaves_the_dense_pages_and_stays_on_the_short_pages() {
    let every: Vec<usize> = (1..=12).collect();
    assert_eq!(
        pages_keeping_the_line("every", &every, false),
        vec![1, 3, 4, 6, 7, 8, 10, 11, 12]
    );
}

/// Six of 12 pages is half of the pages that hold text, so the line leaves the dense pages.
#[test]
fn a_line_on_half_of_the_pages_leaves_the_dense_pages_when_short_pages_carry_it() {
    assert_eq!(
        pages_keeping_the_line("half", &with_dense(&[1, 3, 4]), false),
        vec![1, 3, 4]
    );
}

#[test]
fn a_line_on_seven_of_twelve_pages_leaves_the_dense_pages() {
    assert_eq!(
        pages_keeping_the_line("seven", &with_dense(&[1, 3, 4, 6]), false),
        vec![1, 3, 4, 6]
    );
}

/// Guard: the line on the three dense pages only is a section label and stays everywhere.
#[test]
fn a_line_on_the_dense_pages_only_stays() {
    assert_eq!(pages_keeping_the_line("issue", &DENSE, false), DENSE.to_vec());
}

/// Guard: 5 of 12 pages is under half, so the line stays on all five.
#[test]
fn a_line_on_five_of_twelve_pages_stays() {
    assert_eq!(
        pages_keeping_the_line("five", &with_dense(&[1, 3]), false),
        vec![1, 2, 3, 5, 9]
    );
}

/// Guard: a line on the short pages and on no dense page is not a running line.
#[test]
fn a_line_on_the_short_pages_only_stays() {
    let short = [1, 3, 4, 6, 7, 8, 10, 11, 12];
    assert_eq!(pages_keeping_the_line("short", &short, false), short.to_vec());
}

/// Guard: a footer copy is a paragraph of its own on every page, so it leaves all six pages.
#[test]
fn a_footer_on_half_of_the_pages_leaves_every_page() {
    assert_eq!(
        pages_keeping_the_line("footer-half", &with_dense(&[1, 3, 4]), true),
        Vec::<usize>::new()
    );
}
