use super::super::PdfDocument;
use super::common::build_page_and_form_pdf;

const AFTER: &str = "BT /F1 10 Tf 72 600 Td (after) Tj ET";
const INSIDE: &str = "BT /F1 10 Tf 72 700 Td (inside) Tj ET";

/// Each span's text and left edge, top of the page first.
fn spans(page: &str, form: &str) -> Vec<(String, i32)> {
    let document = PdfDocument::from_bytes(build_page_and_form_pdf(page, form)).expect("open the form page");
    let mut spans = document.extract_spans(0).expect("extract the form page");
    spans.sort_by(|a, b| b.bbox.y.total_cmp(&a.bbox.y));
    spans
        .iter()
        .map(|span| (span.text.clone(), span.bbox.x.round() as i32))
        .collect()
}

fn expected(spans: &[(&str, i32)]) -> Vec<(String, i32)> {
    spans.iter().map(|(text, x)| (text.to_string(), *x)).collect()
}

#[test]
fn marked_content_a_form_leaves_open_ends_with_the_form() {
    let form = format!("/Span <</ActualText (replaced)>> BDC {INSIDE}");
    assert_eq!(
        spans(&format!("/Fm0 Do {AFTER}"), &form),
        expected(&[("replaced", 72), ("after", 72)])
    );
}

#[test]
fn an_emc_in_a_form_does_not_end_the_marked_content_of_its_caller() {
    let page = format!("/Span <</ActualText (replaced)>> BDC /Fm0 Do {AFTER} EMC");
    assert_eq!(spans(&page, &format!("EMC {INSIDE}")), expected(&[("replaced", 72)]));
}

#[test]
fn a_q_a_form_leaves_open_does_not_keep_the_form_transform() {
    let form = format!("1 0 0 1 100 0 cm q {INSIDE}");
    assert_eq!(
        spans(&format!("/Fm0 Do {AFTER}"), &form),
        expected(&[("inside", 172), ("after", 72)])
    );
}

#[test]
fn a_stray_q_restore_in_a_form_does_not_restore_the_caller_state() {
    let page = format!("q 1 0 0 1 100 0 cm /Fm0 Do {AFTER} Q");
    assert_eq!(
        spans(&page, &format!("Q {INSIDE}")),
        expected(&[("inside", 172), ("after", 172)])
    );
}

/// The left edge of each path, lowest first.
fn path_edges(page: &str, form: &str) -> Vec<i32> {
    let document = PdfDocument::from_bytes(build_page_and_form_pdf(page, form)).expect("open the form page");
    let mut paths = document.extract_paths(0).expect("extract the form paths");
    paths.sort_by(|a, b| a.bbox.y.total_cmp(&b.bbox.y));
    paths.iter().map(|path| path.bbox.x.round() as i32).collect()
}

#[test]
fn unbalanced_q_in_a_form_does_not_move_later_paths() {
    let after = "10 10 20 5 re f";
    let inside = "0 100 5 5 re f";
    assert_eq!(
        path_edges(&format!("/Fm0 Do {after}"), &format!("1 0 0 1 100 0 cm q {inside}")),
        [10, 100]
    );
    assert_eq!(
        path_edges(&format!("q 1 0 0 1 100 0 cm /Fm0 Do {after} Q"), &format!("Q {inside}")),
        [110, 100]
    );
}
