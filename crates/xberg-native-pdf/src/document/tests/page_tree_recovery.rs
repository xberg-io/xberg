//! A damaged page tree read by every caller of one extraction: each distinct recovery warning is
//! logged once per document (#3947), and a page recovered by scanning resolves for rendering when
//! `/Kids` names a missing object or loops (#3948).

use super::super::*;
use std::collections::{BTreeMap, HashMap};

const WORDS: [&str; 3] = [
    "alpha bravo charlie delta",
    "echo foxtrot golf hotel",
    "india juliet kilo lima",
];
const PAGE_OBJECTS: [(u32, u32); 3] = [(3, 4), (5, 7), (6, 8)];

/// Pages node 2 under catalog 1, pages 3 5 6 with contents 4 7 8, font 9; `pages` replaces node 2.
fn page_tree_pdf(page_count: usize, pages: &str, raw_pages_node: bool) -> Vec<u8> {
    let mut objects: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    for (index, (page, contents)) in PAGE_OBJECTS.iter().take(page_count).enumerate() {
        let stream = format!("BT /F1 18 Tf 72 700 Td ({}) Tj ET", WORDS[index]);
        objects.insert(
            *page,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {contents} 0 R \
                 /Resources << /Font << /F1 9 0 R >> >> >>"
            )
            .into_bytes(),
        );
        objects.insert(
            *contents,
            format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()).into_bytes(),
        );
    }
    objects.insert(9, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    objects.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    objects.insert(2, pages.as_bytes().to_vec());

    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = HashMap::new();
    for (number, body) in &objects {
        offsets.insert(*number, out.len());
        out.extend_from_slice(format!("{number} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        let cut = raw_pages_node && *number == 2;
        out.extend_from_slice(if cut { b"\n" } else { b"\nendobj\n" });
    }
    let xref_at = out.len();
    let size = objects.keys().max().unwrap() + 1;
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for number in 1..size {
        match offsets.get(&number) {
            Some(offset) => out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes()),
            None => out.extend_from_slice(b"0000000000 65535 f \n"),
        }
    }
    out.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n").as_bytes());
    out
}

/// The generator's damaged cases: name, page count, and the PDF.
fn damaged_cases() -> Vec<(&'static str, usize, Vec<u8>)> {
    vec![
        (
            "cut1_unclosed",
            1,
            page_tree_pdf(1, "<< /Type /Pages /Kids [3 0 R] /Count 1", true),
        ),
        (
            "cut3_unclosed",
            3,
            page_tree_pdf(3, "<< /Type /Pages /Kids [6 0 R 5 0 R 3 0 R] /Count 3", true),
        ),
        (
            "kids_missing",
            1,
            page_tree_pdf(1, "<< /Type /Pages /Kids [77 0 R] /Count 1 >>", false),
        ),
        (
            "kids_loop",
            1,
            page_tree_pdf(1, "<< /Type /Pages /Kids [2 0 R] /Count 1 >>", false),
        ),
    ]
}

/// Every page lookup one extraction makes: the count, each page and its reference, the
/// annotations the renderer reads, and a probe past the last page; each repeated.
fn read_like_an_extraction(doc: &PdfDocument) -> usize {
    let count = doc.page_count().unwrap();
    for _ in 0..3 {
        for index in 0..count {
            doc.get_page(index).unwrap();
            doc.get_page_ref(index).unwrap();
            doc.get_annotations(index).unwrap();
            doc.get_page_media_box(index).unwrap();
        }
        assert!(doc.get_page(count).is_err());
        assert!(doc.get_page_ref(count).is_err());
        assert_eq!(doc.page_count().unwrap(), count);
    }
    count
}

#[test]
fn damaged_page_tree_logs_each_distinct_warning_once_per_document() {
    for (name, pages, pdf) in damaged_cases() {
        let doc = PdfDocument::from_bytes(pdf).unwrap();
        let (count, events) = super::common::capture_events(|| read_like_an_extraction(&doc));
        assert_eq!(count, pages, "{name}: page count");

        let mut warnings: BTreeMap<String, usize> = BTreeMap::new();
        for event in events.iter().filter(|event| event.level <= tracing::Level::WARN) {
            *warnings
                .entry(format!("{} {:?}", event.target, event.fields))
                .or_default() += 1;
        }
        assert!(!warnings.is_empty(), "{name}: the damaged tree must be reported");
        let repeated: Vec<_> = warnings.iter().filter(|(_, times)| **times > 1).collect();
        assert!(
            repeated.is_empty(),
            "{name}: warnings logged more than once: {repeated:#?}"
        );
    }
}

#[test]
fn page_recovered_from_missing_or_looping_kids_resolves_for_rendering() {
    for (name, pdf) in [
        (
            "kids_missing",
            page_tree_pdf(1, "<< /Type /Pages /Kids [77 0 R] /Count 1 >>", false),
        ),
        (
            "kids_loop",
            page_tree_pdf(1, "<< /Type /Pages /Kids [2 0 R] /Count 1 >>", false),
        ),
    ] {
        let doc = PdfDocument::from_bytes(pdf).unwrap();
        assert_eq!(doc.page_count().unwrap(), 1, "{name}");
        assert_eq!(doc.get_page_ref(0).unwrap(), ObjectRef::new(3, 0), "{name}");
        assert!(doc.get_page_ref(1).is_err(), "{name}: no second page");

        let options = crate::rendering::RenderOptions {
            dpi: 36,
            ..Default::default()
        };
        let image = crate::rendering::render_page(&doc, 0, &options)
            .unwrap_or_else(|error| panic!("{name}: the recovered page must render: {error}"));
        assert_eq!((image.width, image.height), (306, 396), "{name}");
    }
}

#[test]
fn intact_page_tree_still_resolves_pages_in_tree_order() {
    let pdf = page_tree_pdf(3, "<< /Type /Pages /Kids [6 0 R 5 0 R 3 0 R] /Count 3 >>", false);
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    let (refs, events) = super::common::capture_events(|| {
        (0..doc.page_count().unwrap())
            .map(|index| doc.get_page_ref(index).unwrap().id)
            .collect::<Vec<_>>()
    });
    assert_eq!(refs, [6, 5, 3]);
    assert!(
        !events.iter().any(|event| event.level <= tracing::Level::WARN),
        "an intact tree logs no warning: {events:#?}"
    );
}
