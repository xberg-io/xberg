//! `W` and `W*` intersect the active clipping region with the current path; `PathContent::bbox`
//! must reflect the visible (clipped) area, and `q`/`Q` must save and restore the clipping region.

mod common;
use common::{build_minimal_pdf_raw, build_pdf_from_objects};

use xberg_native_pdf::document::PdfDocument;
use xberg_native_pdf::elements::PathContent;

fn paths_of(content: &[u8]) -> Vec<PathContent> {
    let pdf = build_minimal_pdf_raw(content, b"/Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]");
    PdfDocument::from_bytes(pdf)
        .expect("parse fixture")
        .extract_paths(0)
        .expect("extract paths")
}

/// Extract the paths of a page whose resources hold one Form XObject, `/Fm`.
fn paths_with_form(page: &str, form: &str) -> Vec<PathContent> {
    let stream = |dict: &str, data: &str| format!("<< {dict} /Length {} >>\nstream\n{data}\nendstream", data.len());
    let pdf = build_pdf_from_objects(&[
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /XObject << /Fm 5 0 R >> >> >>"
                .to_string(),
        ),
        (4, stream("", page)),
        (5, stream("/Type /XObject /Subtype /Form /BBox [0 0 612 792]", form)),
    ]);
    PdfDocument::from_bytes(pdf)
        .expect("parse fixture")
        .extract_paths(0)
        .expect("extract paths")
}

fn heights(paths: &[PathContent]) -> Vec<f32> {
    paths.iter().map(|path| path.bbox.height).collect()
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
    assert!((bbox.y - 725.219).abs() < 0.05, "y={}", bbox.y);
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

#[test]
fn positive_area_rect_touching_the_clip_edge_is_dropped() {
    // One rect shares only the right edge of the clip, the other only its top edge.
    let content = b"0 0 50 50 re W n 50 10 20 20 re f 10 50 20 20 re f\n";
    let paths = paths_of(content);
    assert!(paths.is_empty(), "edge-touching rects have no visible area: {paths:?}");
}

#[test]
fn zero_width_stroke_on_the_clip_edge_is_preserved() {
    let content = b"0 0 50 50 re W n 50 10 m 50 90 l S\n";
    let paths = paths_of(content);
    assert_eq!(paths.len(), 1);
    let bbox = paths[0].bbox;
    assert_eq!((bbox.x, bbox.y, bbox.width, bbox.height), (50.0, 10.0, 0.0, 40.0));
}

#[test]
fn zero_area_clip_hides_everything_after_it() {
    for content in [
        &b"0 0 m 100 0 l W n 0 0 200 100 re f 10 0 m 90 0 l S\n"[..],
        &b"50 50 m W* n 0 50 m 200 50 l S\n"[..],
    ] {
        let paths = paths_of(content);
        assert!(paths.is_empty(), "nothing is visible through an empty clip: {paths:?}");
    }
}

#[test]
fn clip_inside_form_xobject_applies_until_the_form_ends() {
    for operator in ["W", "W*"] {
        let form = format!("0 0 200 10 re {operator} n 0 0 200 100 re f");
        let paths = paths_with_form("/Fm Do 0 0 200 100 re f", &form);
        assert_eq!(heights(&paths), [10.0, 100.0], "{operator}");
    }
}

#[test]
fn same_form_under_two_clips_is_extracted_under_each() {
    let paths = paths_with_form(
        "q 0 0 200 10 re W n /Fm Do Q q 0 0 200 20 re W n /Fm Do Q",
        "0 0 200 100 re f",
    );
    assert_eq!(heights(&paths), [10.0, 20.0]);
}

#[test]
fn q_save_and_restore_inside_form_xobject_preserves_outer_clip() {
    let paths = paths_with_form(
        "q 0 0 50 50 re W n /Fm Do Q",
        "q 0 0 10 10 re W n Q q Q 0 0 100 100 re f",
    );
    assert_eq!(paths.len(), 1);
    let bbox = paths[0].bbox;
    assert_eq!((bbox.x, bbox.y, bbox.width, bbox.height), (0.0, 0.0, 50.0, 50.0));
}

#[test]
fn stroke_painted_by_the_clip_operator_is_preserved() {
    // ISO 32000 §8.5.4: W/W* takes effect after the painting operator, so S paints
    // the line under the prior clip before the zero-area clip takes effect.
    let paths = paths_of(b"10 50 m 90 50 l W S 0 0 200 100 re f\n");
    assert_eq!(paths.len(), 1);
    let bbox = paths[0].bbox;
    assert_eq!((bbox.x, bbox.y, bbox.width, bbox.height), (10.0, 50.0, 80.0, 0.0));
}

#[test]
fn stroke_whose_width_reaches_into_the_clip_is_kept() {
    // A 4 pt horizontal stroke at y=51 spans y=49..53, reaching into y=0..50.
    let paths = paths_of(b"0 0 50 50 re W n 4 w 10 51 m 40 51 l S\n");
    assert_eq!(paths.len(), 1);
    let bbox = paths[0].bbox;
    assert_eq!((bbox.x, bbox.y, bbox.width, bbox.height), (10.0, 49.0, 30.0, 1.0));
}

#[test]
fn stroke_whose_width_misses_the_clip_is_dropped() {
    // A 1 pt horizontal stroke at y=51 spans y=50.5..51.5, completely outside y=0..50.
    let paths = paths_of(b"0 0 50 50 re W n 1 w 10 51 m 40 51 l S\n");
    assert!(
        paths.is_empty(),
        "expected stroke outside clip to be dropped, got {paths:?}"
    );
}

#[test]
fn page_clip_survives_an_inner_q_pair() {
    for operator in ["W", "W*"] {
        let content = format!("10 10 100 100 re {operator} n q Q 0 0 300 300 re f\n");
        let paths = paths_of(content.as_bytes());
        assert_eq!(paths.len(), 1, "{operator}");
        let bbox = paths[0].bbox;
        assert_eq!(
            (bbox.x, bbox.y, bbox.width, bbox.height),
            (10.0, 10.0, 100.0, 100.0),
            "{operator}"
        );
    }
}

#[test]
fn an_empty_clip_stays_empty_after_a_later_clip() {
    let paths = paths_of(b"0 0 50 50 re W n 100 100 50 50 re W n 0 0 300 300 re W n 0 0 300 300 re f\n");
    assert!(paths.is_empty(), "expected empty clip to remain empty, got {paths:?}");
}

#[test]
fn malformed_re_with_missing_operands_is_no_clip() {
    // `content/parser.rs` defaults missing `re` operands to 0.0, yielding a 0x0 rectangle. A lone
    // rectangle with no width or no height is no clip, so the fill that follows stays visible.
    let paths = paths_of(b"10 re W n 0 0 100 100 re f\n");
    assert_eq!(paths.len(), 1, "{paths:?}");
    let bbox = paths[0].bbox;
    assert_eq!((bbox.x, bbox.y, bbox.width, bbox.height), (0.0, 0.0, 100.0, 100.0));
}

#[test]
fn form_with_unbalanced_q_does_not_leak_clip() {
    let paths = paths_with_form("/Fm Do 0 0 100 100 re f", "0 0 10 10 re W n q");
    assert_eq!(heights(&paths), [100.0]);
}

#[test]
fn form_with_extra_q_does_not_pop_caller_clip() {
    let paths = paths_with_form("q 0 0 50 50 re W n /Fm Do 0 0 100 100 re f Q", "Q Q 0 0 100 100 re f");
    assert_eq!(heights(&paths), [50.0, 50.0]);
}

#[test]
fn miter_join_stroke_reaching_into_the_clip_is_kept() {
    // Centerline y=55..56 with a 2 pt width ends 1 pt short of the clip, but a miter spike at the
    // 50,56 corner can reach it, so the default miter join keeps the path and a round join does not.
    let miter = paths_of(b"0 0 50 50 re W n 2 w 10 55 m 30 55 l 50 56 l S\n");
    assert_eq!(miter.len(), 1, "{miter:?}");
    let round = paths_of(b"0 0 50 50 re W n 2 w 1 j 10 55 m 30 55 l 50 56 l S\n");
    assert!(round.is_empty(), "{round:?}");
}

#[test]
fn clip_pending_discarded_by_restore() {
    let paths = paths_of(b"0 0 10 10 re W q Q n 0 0 100 100 re f\n");
    assert_eq!(heights(&paths), [100.0]);
}

#[test]
fn a_lone_rectangle_with_no_width_or_height_is_no_clip() {
    // The content parser reads a `re` with missing operands as a rectangle of zero size. Such a clip must
    // not hide the paths that follow, as the clip of an empty path does not.
    for content in [
        &b"0 0 100 0 re W n 0 0 200 100 re f\n"[..],
        &b"0 0 0 100 re W* n 0 0 200 100 re f\n"[..],
        &b"10 re W n 0 0 200 100 re f\n"[..],
        &b"0 0 50 re W* n 0 0 200 100 re f\n"[..],
    ] {
        let paths = paths_of(content);
        let name = String::from_utf8_lossy(content);
        assert_eq!(paths.len(), 1, "`{name}`: {paths:?}");
        let bbox = paths[0].bbox;
        assert_eq!(
            (bbox.x, bbox.y, bbox.width, bbox.height),
            (0.0, 0.0, 200.0, 100.0),
            "`{name}`"
        );
    }
}

#[test]
fn a_flat_rectangle_clip_leaves_the_clips_in_force_before_it() {
    let paths = paths_of(b"10 20 80 10 re W n 0 0 100 0 re W n 0 0 200 100 re f\n");
    assert_eq!(paths.len(), 1, "{paths:?}");
    let bbox = paths[0].bbox;
    assert_eq!((bbox.x, bbox.y, bbox.width, bbox.height), (10.0, 20.0, 80.0, 10.0));
}

#[test]
fn a_flat_rectangle_under_a_rotating_matrix_is_no_clip() {
    // A rotation turns the rectangle into a polygon of four points, two by two the same.
    for content in [
        &b"0 1 -1 0 0 0 cm 0 0 100 0 re W n 0 0 200 100 re f\n"[..],
        &b"0 1 -1 0 0 0 cm 0 0 0 100 re W* n 0 0 200 100 re f\n"[..],
        &b"0.6 0.8 -0.8 0.6 0 0 cm 0 0 100 0 re W n 0 0 200 100 re f\n"[..],
        &b"0.6 0.8 -0.8 0.6 0 0 cm 10 re W n 0 0 200 100 re f\n"[..],
    ] {
        let paths = paths_of(content);
        assert_eq!(paths.len(), 1, "`{}`: {paths:?}", String::from_utf8_lossy(content));
    }
}

#[test]
fn a_rotated_rectangle_with_an_area_still_clips() {
    let paths = paths_of(b"0 1 -1 0 0 0 cm 0 0 100 50 re W n 0 0 300 300 re f 0 -500 10 10 re f\n");
    assert_eq!(paths.len(), 1, "{paths:?}");
    let bbox = paths[0].bbox;
    assert_eq!((bbox.x, bbox.y, bbox.width, bbox.height), (-50.0, 0.0, 50.0, 100.0));
}

#[test]
fn flat_rectangle_clips_in_every_position_hide_no_path() {
    // Painted before the flat rectangle, repeated, and followed by a path that a real clip cuts.
    for (content, expected) in [
        (
            &b"0 0 200 100 re f 0 0 100 0 re W n 0 0 200 40 re f\n"[..],
            vec![100.0, 40.0],
        ),
        (
            &b"0 0 100 0 re W n 0 0 0 100 re W* n 0 0 200 100 re f\n"[..],
            vec![100.0],
        ),
        (&b"0 0 100 0 re W n 0 0 50 50 re W n 0 0 200 100 re f\n"[..], vec![50.0]),
    ] {
        let paths = paths_of(content);
        assert_eq!(heights(&paths), expected, "`{}`", String::from_utf8_lossy(content));
    }
}

#[test]
fn a_flat_rectangle_clip_inside_a_form_hides_no_path() {
    let paths = paths_with_form("/Fm Do 0 0 200 50 re f", "0 0 100 0 re W n 0 0 200 100 re f");
    assert_eq!(heights(&paths), [100.0, 50.0]);
}
