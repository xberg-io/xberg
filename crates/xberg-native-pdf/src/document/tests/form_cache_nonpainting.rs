//! A Form's nonpainting text does not establish a kerned visible number.

use super::super::PdfDocument;
use super::pdf_fixtures::build_catalog_test_pdf;

fn form_pdf(form_text: &str, page_streams: [&str; 2]) -> Vec<u8> {
    let stream = |content: &str| format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
    let form = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 600 800] \
         /Resources << /Font << /F1 8 0 R >> >> /Length {} >>\nstream\n{form_text}\nendstream",
        form_text.len()
    );
    let page = |contents| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents {contents} 0 R \
             /Resources << /XObject << /Fm 6 0 R >> >> >>"
        )
    };
    let first = page(5);
    let second = page(7);
    let first_stream = stream(page_streams[0]);
    let second_stream = stream(page_streams[1]);
    build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        &[
            (3, first.as_bytes()),
            (4, second.as_bytes()),
            (5, first_stream.as_bytes()),
            (6, form.as_bytes()),
            (7, second_stream.as_bytes()),
            (
                8,
                b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
            ),
        ],
    )
}

fn texts(doc: &PdfDocument, page: usize) -> Vec<String> {
    doc.extract_spans(page)
        .expect("extract form spans")
        .into_iter()
        .map(|s| s.text)
        .collect()
}

#[test]
fn kerned_ones_in_a_nonpainting_form_stay_separate_on_a_cache_hit() {
    // Helvetica's two digits advance 10.008 pt at this size. Td flushes the first span before
    // starting the second 0.666 pt before that advance. A same-line Tm can coalesce the two shows
    // in the operator buffer instead, bypassing the span kerning rule under test.
    for (mode, left, expected) in [
        (0, "21", vec!["2112"]),
        (0, "20", vec!["20", "12"]),
        (3, "21", vec!["21", "12"]),
        (7, "21", vec!["21", "12"]),
    ] {
        let form = format!("BT /F1 9 Tf {mode} Tr 1 0 0 1 100 700 Tm ({left}) Tj 9.342 0 Td (12) Tj ET");
        // The extra BT changes the replay's sequence offset without changing its cache key.
        let doc = PdfDocument::from_bytes(form_pdf(&form, ["/Fm Do", "BT ET /Fm Do"])).expect("open form");
        for page in [0, 1, 0, 1] {
            doc.clear_completed_span_caches();
            assert_eq!(
                texts(&doc, page),
                expected,
                "render mode {mode}, first run {left}, page {page}"
            );
            assert_eq!(doc.xobject_spans_cache.lock().unwrap().len(), 1);
        }
    }
}

#[test]
fn inherited_render_mode_does_not_reuse_the_wrong_form_marks() {
    let form = "BT /F1 9 Tf 1 0 0 1 100 700 Tm (21) Tj 9.342 0 Td (12) Tj ET";
    let doc = PdfDocument::from_bytes(form_pdf(form, ["BT 3 Tr ET /Fm Do", "BT 0 Tr ET /Fm Do"]))
        .expect("open inherited-mode form");
    for page in [0, 1, 0, 1] {
        doc.clear_completed_span_caches();
        let expected = if page == 0 { vec!["21", "12"] } else { vec!["2112"] };
        assert_eq!(texts(&doc, page), expected, "page {page}");
    }
}

#[test]
fn kerned_ones_across_paint_modes_stay_separate() {
    for (first_mode, second_mode) in [(0, 3), (3, 0)] {
        let form = format!(
            "BT /F1 9 Tf {first_mode} Tr 1 0 0 1 100 700 Tm (21) Tj \\
             9.342 0 Td {second_mode} Tr (12) Tj ET"
        );
        let doc = PdfDocument::from_bytes(form_pdf(&form, ["/Fm Do", "/Fm Do"])).expect("open mixed form");
        for page in [0, 1, 0] {
            doc.clear_completed_span_caches();
            assert_eq!(
                texts(&doc, page),
                ["21", "12"],
                "modes {first_mode}/{second_mode}, page {page}"
            );
            assert_eq!(doc.xobject_spans_cache.lock().unwrap().len(), 1);
        }
    }
}
