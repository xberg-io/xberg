use super::*;

fn rect_clip(left: f32, top: f32, right: f32, bottom: f32) -> Mask {
    let mut mask = Mask::new(SIZE, SIZE).expect("mask");
    let path = tiny_skia::PathBuilder::from_rect(tiny_skia::Rect::from_ltrb(left, top, right, bottom).expect("rect"));
    mask.fill_path(
        &path,
        tiny_skia::FillRule::Winding,
        false,
        tiny_skia::Transform::identity(),
    );
    mask
}

fn form_box(left: f32, top: f32, right: f32, bottom: f32) -> Option<tiny_skia::Rect> {
    tiny_skia::Rect::from_ltrb(left, top, right, bottom)
}

#[test]
fn intersect_keeps_the_inner_edge_on_every_side() {
    let rect = |left, top, right, bottom| PixelRect {
        left,
        top,
        right,
        bottom,
    };
    let base = rect(10, 10, 30, 30);
    assert_eq!(
        base.intersect(rect(15, 0, 40, 40)),
        Some(rect(15, 10, 30, 30)),
        "left edge"
    );
    assert_eq!(
        base.intersect(rect(0, 12, 40, 40)),
        Some(rect(10, 12, 30, 30)),
        "top edge"
    );
    assert_eq!(
        base.intersect(rect(0, 0, 25, 40)),
        Some(rect(10, 10, 25, 30)),
        "right edge"
    );
    assert_eq!(
        base.intersect(rect(0, 0, 40, 22)),
        Some(rect(10, 10, 30, 22)),
        "bottom edge"
    );
    assert_eq!(
        base.intersect(rect(30, 10, 40, 30)),
        None,
        "rectangles that only touch share no pixel"
    );
    assert_eq!(
        base.intersect(rect(40, 40, 50, 50)),
        None,
        "disjoint rectangles share no pixel"
    );
}

#[test]
fn form_bounds_are_empty_when_the_box_misses_the_clip() {
    let pixmap = Pixmap::new(SIZE, SIZE).expect("pixmap");
    let clip = rect_clip(40.0, 40.0, 60.0, 60.0);
    let identity = tiny_skia::Transform::identity();
    assert_eq!(
        form_paint_bounds(&pixmap, form_box(5.0, 5.0, 15.0, 15.0), identity, Some(&clip)),
        None
    );
    let inside = form_paint_bounds(&pixmap, form_box(30.0, 30.0, 50.0, 50.0), identity, Some(&clip)).expect("overlap");
    assert_eq!((inside.left, inside.top), (40, 40), "the overlap starts at the clip");
}

#[test]
fn form_bounds_fall_back_to_the_clip_for_a_box_too_large_to_rasterise() {
    let pixmap = Pixmap::new(SIZE, SIZE).expect("pixmap");
    let clip = rect_clip(10.0, 12.0, 30.0, 34.0);
    let identity = tiny_skia::Transform::identity();
    let clipped = clip_paint_bounds(&pixmap, Some(&clip));
    assert!(clipped.is_some());
    let huge = form_box(-1.0e9, -1.0e9, 1.0e9, 1.0e9);
    assert_eq!(form_paint_bounds(&pixmap, huge, identity, Some(&clip)), clipped);
    assert_eq!(form_paint_bounds(&pixmap, huge, identity, None), PixelRect::of(&pixmap));
    let off_raster = form_box(1.0e9, 1.0e9, 2.0e9, 2.0e9);
    assert_eq!(
        form_paint_bounds(&pixmap, off_raster, identity, None),
        None,
        "a box too large to rasterise that misses the raster paints nothing"
    );
}

#[test]
fn soft_masked_pattern_text_in_every_render_mode_matches_the_whole_page_snapshot() {
    // Modes 3 and 7 never reach the pattern path; 0, 2, 4 and 6 do, and the stroke of 2 and 6
    // is not painted through the pattern.
    for mode in [0, 2, 3, 4, 6, 7] {
        for shown in text_placements() {
            let content = format!("/GS gs /Pattern cs /P scn 4 w {mode} Tr {shown}");
            let doc = paint_document(&content, SOFT_MASK_SM, "", false);
            let (narrowed, full) = render_paint_both(&doc);
            assert!(
                same_planes(&narrowed, &full),
                "pattern text Tr {mode} {shown}: rendered bytes differ"
            );
        }
    }
}

#[test]
fn soft_masked_pattern_text_snapshot_ignores_the_stroke_width() {
    let snapshot_bytes = |mode: u8| {
        let content = format!("/GS gs /Pattern cs /P scn 12 w {mode} Tr BT /F1 11 Tf 24 30 Td (Ag) Tj ET");
        let doc = paint_document(&content, SOFT_MASK_SM, "", false);
        render_paint_both(&doc).0.snapshot_bytes
    };
    let fill = snapshot_bytes(0);
    assert!(
        fill > 0 && fill < FULL_BYTES,
        "the fill takes a bounded snapshot, took {fill}"
    );
    assert_eq!(
        snapshot_bytes(2),
        fill,
        "the pattern paints through the fill coverage only"
    );
}

#[test]
fn soft_masked_stroked_text_with_a_high_miter_limit_matches_the_whole_page_snapshot() {
    for mode in [1, 2] {
        for shown in [
            "BT /F1 16 Tf 20 26 Td (VAN) Tj ET",
            "BT /F1 14 Tf 0.9 0.4 -0.5 0.9 24 12 Tm (VAN) Tj ET",
        ] {
            let content = format!("/GS gs 0 0.4 1 rg 1 0 0 RG 2 w 10 M 0 j {mode} Tr {shown}");
            let doc = paint_document(&content, SOFT_MASK_SM, "", false);
            let (narrowed, full) = render_paint_both(&doc);
            assert!(
                same_planes(&narrowed, &full),
                "miter-limited text {content}: rendered bytes differ"
            );
        }
    }
}

#[test]
fn a_form_without_a_soft_mask_takes_no_snapshot() {
    let doc = paint_document("q 1 0 0 1 11 13 cm /Fm Do Q", "", "", false);
    let ((narrowed, narrowed_bytes), (full, full_bytes)) = render_both(&doc);
    assert!(narrowed == full);
    assert_eq!(
        (narrowed_bytes, full_bytes),
        (0, 0),
        "an ordinary form without a soft mask snapshots nothing"
    );
}

/// A page whose ordinary form `/Fm` runs under an outer soft mask of value 0 and fills under an
/// inner soft mask of value 0, with `inner_transfer` as the inner mask's `/TR` entry.
fn nested_soft_mask_document(inner_transfer: &str) -> PdfDocument {
    let empty_mask_group = "<< /Type /XObject /Subtype /Form /BBox [0 0 64 64] \
                            /Group << /S /Transparency /CS /DeviceGray >> /Length 0 >>\nstream\n\nendstream";
    let transfer = "<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [1] /N -1 >>";
    document_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 64] /Contents 4 0 R /Resources << /ExtGState << \
         /Outer << /SMask << /Type /Mask /S /Luminosity /G 5 0 R /BC [0] >> >> >> /XObject << /Fm 6 0 R >> >> >>"
            .to_string(),
        stream("", "1 0 0 rg 0 0 64 64 re f /Outer gs /Fm Do"),
        empty_mask_group.to_string(),
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 20 16] /Resources << /ExtGState << /Inner << /SMask << \
                 /Type /Mask /S /Luminosity /G 5 0 R /BC [0] {inner_transfer} >> >> >> >>"
            ),
            "/Inner gs 0 0 1 rg 0 0 20 16 re f",
        ),
        transfer.to_string(),
    ])
}

/// An inner soft mask whose transfer function is NaN at 0 blanks every NaN pixel of the page, so
/// the outer restore has to reach the pixels outside the form too.
#[test]
fn an_inner_mask_with_a_non_finite_transfer_does_not_blank_the_page_outside_the_form() {
    let doc = nested_soft_mask_document("/TR 7 0 R");
    let ((narrowed, _), (full, _)) = render_both(&doc);
    assert!(
        narrowed == full,
        "the page outside the form must keep the pixels the whole-page restore keeps"
    );
}

#[test]
fn a_form_whose_soft_masks_have_no_transfer_function_keeps_a_narrow_snapshot() {
    let doc = nested_soft_mask_document("");
    let ((narrowed, narrowed_bytes), (full, full_bytes)) = render_both(&doc);
    assert!(narrowed == full);
    assert!(
        narrowed_bytes < full_bytes,
        "the form snapshot must stay narrow ({narrowed_bytes} of {full_bytes} bytes)"
    );
}

#[test]
fn soft_masked_hairline_text_far_from_the_origin_matches_the_whole_page_snapshot() {
    for mode in [1, 2] {
        let content = format!(
            "1 0 0 1 -16000000 0 cm /GS gs 0 0.4 1 rg 1 0 0 RG {mode} Tr 0 w BT /F1 24 Tf 16000010 20 Td (A) Tj ET"
        );
        let doc = paint_document(&content, SOFT_MASK_SM, "", false);
        let (narrowed, full) = render_paint_both(&doc);
        assert!(
            same_planes(&narrowed, &full),
            "hairline text Tr {mode} far from the origin: rendered bytes differ"
        );
        let blank = render_paint_both(&paint_document("/GS gs", SOFT_MASK_SM, "", false)).0;
        assert!(narrowed.rgba != blank.rgba, "Tr {mode}: the text paints something");
    }
}
