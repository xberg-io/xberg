//! `W` and `W*` intersect the active clipping region with the current path; `PathContent::bbox`
//! must reflect the visible (clipped) area, and `q`/`Q` must save and restore the clipping region.

mod common;
use common::build_minimal_pdf_raw;

use xberg_native_pdf::document::PdfDocument;
use xberg_native_pdf::elements::PathContent;

fn paths_of(content: &[u8]) -> Vec<PathContent> {
    let pdf = build_minimal_pdf_raw(content, b"/Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]");
    PdfDocument::from_bytes(pdf)
        .expect("parse fixture")
        .extract_paths(0)
        .expect("extract paths")
}

#[test]
fn css_border_clipped_fill_reports_clipped_height() {
    // Reproduces the WeasyPrint CSS border-bottom pattern from #4519:
    // a 2 pt clip strip (2.666667 * 0.75) followed by a 34.8 pt filled border box.
    let content = b"\
q
0.75 0 0 -0.75 0 841.889764 cm
691.212598 155.560455 m 102.488189 155.560455 l 102.488189 152.893788 l 691.212598 152.893788 l
W* n
0.121569 0.305882 0.47451 rg
102.488189 109.154856 588.724409 43.738932 re
102.488189 109.154856 588.724409 46.405599 re
f*
Q
";
    let paths = paths_of(content);
    assert_eq!(paths.len(), 1);
    let bbox = paths[0].bbox;
    assert!((bbox.x - 76.866).abs() < 0.05, "x={}", bbox.x);
    assert!((bbox.width - 441.543).abs() < 0.05, "width={}", bbox.width);
    assert!(
        (bbox.height - 2.0).abs() < 0.05,
        "expected clipped height ~2.0, got {}",
        bbox.height
    );
}

#[test]
fn non_zero_clip_intersects_filled_rect_bbox() {
    let content = b"10 20 80 10 re W n 0 0 200 100 re f\n";
    let paths = paths_of(content);
    assert_eq!(paths.len(), 1);
    let bbox = paths[0].bbox;
    assert_eq!((bbox.x, bbox.y, bbox.width, bbox.height), (10.0, 20.0, 80.0, 10.0));
}

#[test]
fn restore_state_restores_previous_clip() {
    let content = b"\
q
10 20 80 10 re W n
0 0 200 100 re f
Q
0 0 200 100 re f
";
    let paths = paths_of(content);
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[0].bbox.height, 10.0);
    assert_eq!(paths[1].bbox.height, 100.0);
}

#[test]
fn nested_clips_intersect_each_other() {
    let content = b"\
10 10 100 100 re W n
50 20 100 30 re W* n
0 0 300 300 re f
";
    let paths = paths_of(content);
    assert_eq!(paths.len(), 1);
    let bbox = paths[0].bbox;
    assert_eq!((bbox.x, bbox.y, bbox.width, bbox.height), (50.0, 20.0, 60.0, 30.0));
}

#[test]
fn path_outside_clip_is_dropped() {
    let content = b"0 0 50 50 re W n 100 100 50 50 re f\n";
    let paths = paths_of(content);
    assert!(paths.is_empty(), "path outside clip should not be emitted: {paths:?}");
}

#[test]
fn disjoint_nested_clips_drop_paths_until_restore() {
    let content = b"\
q
0 0 50 50 re W n
100 100 50 50 re W n
0 0 200 200 re f
Q
0 0 200 200 re f
";
    let paths = paths_of(content);
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0].bbox.width, 200.0);
}

#[test]
fn empty_clip_operator_is_ignored() {
    let content = b"W n 10 20 30 40 re f\n";
    let paths = paths_of(content);
    assert_eq!(paths.len(), 1);
    let bbox = paths[0].bbox;
    assert_eq!((bbox.x, bbox.y, bbox.width, bbox.height), (10.0, 20.0, 30.0, 40.0));
}

#[test]
fn horizontal_stroke_inside_clip_is_preserved_and_clipped() {
    let content = b"20 0 60 100 re W n 0 50 m 200 50 l S\n";
    let paths = paths_of(content);
    assert_eq!(paths.len(), 1);
    let bbox = paths[0].bbox;
    assert_eq!((bbox.x, bbox.y, bbox.width, bbox.height), (20.0, 50.0, 60.0, 0.0));
}
