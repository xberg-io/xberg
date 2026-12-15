use super::*;
use crate::document::PdfDocument;
use crate::rendering::RenderOptions;
use crate::rendering::page_renderer::PageRenderer;
use std::sync::atomic::Ordering;

const SIZE: u32 = 64;
const FULL_BYTES: usize = (SIZE * SIZE * 4) as usize;

fn document_from_objects(objects: &[String]) -> PdfDocument {
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for offset in &offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        )
        .as_bytes(),
    );
    PdfDocument::from_bytes(bytes).expect("synthetic PDF")
}

fn stream(dict: &str, content: &str) -> String {
    format!("<< {dict} /Length {} >>\nstream\n{content}\nendstream", content.len())
}

/// A page with a coloured backdrop that paints form `/Fm` under ExtGState `/GS`. The form is a
/// transparency group with `group` entries and `bbox`; `/GS` may name the soft-mask form 6.
fn group_document(ext_g_state: &str, group: &str, bbox: &str, form_content: &str) -> PdfDocument {
    let mask = format!(
        "0.8 g 0 0 {} {SIZE} re f 0.3 g {} 0 {} {SIZE} re f",
        SIZE / 2,
        SIZE / 2,
        SIZE / 2
    );
    group_document_with_mask(ext_g_state, group, bbox, form_content, &mask)
}

/// [`group_document`] with `mask` as the content of soft-mask form 6. The form's resources name
/// `/T3`, a Type 3 font whose glyph `a` paints a half-transparent 1.4-em square from -0.2 em.
fn group_document_with_mask(ext_g_state: &str, group: &str, bbox: &str, form_content: &str, mask: &str) -> PdfDocument {
    let page = format!("0.9 0.5 0.2 rg 0 0 {SIZE} {SIZE} re f /GS gs /Fm Do");
    let type3_body = "<< /Type /Font /Subtype /Type3 /FontBBox [-200 -200 1200 1200] \
                 /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 7 0 R >> \
                 /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] \
                 /Resources << /ExtGState << /Half << /ca 0.5 >> >> >> >>";
    let type3 = format!("/T3 {type3_body}");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {SIZE} {SIZE}] /Contents 4 0 R \
             /Resources << /XObject << /Fm 5 0 R >> /ExtGState << /GS << {ext_g_state} >> >> >> >>"
        ),
        stream("", &page),
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox {bbox} /Group << /S /Transparency {group} >> \
                 /Resources << /ExtGState << /Half << /ca 0.5 /CA 0.6 >> /T3Font << /Font [8 0 R 20] >> >> \
                 /Font << {type3} /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >>"
            ),
            form_content,
        ),
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 {SIZE} {SIZE}] \
                 /Group << /S /Transparency /CS /DeviceGray >>"
            ),
            mask,
        ),
        stream("", "1000 0 d0 /Half gs 0 0 1 rg -200 -200 1400 1400 re f"),
        type3_body.to_string(),
    ];
    document_from_objects(&objects)
}

/// Renders `doc` with the narrowed snapshots and with whole-page ones; returns both rasters and
/// the snapshot bytes each run took.
fn render_both(doc: &PdfDocument) -> ((Vec<u8>, usize), (Vec<u8>, usize)) {
    let render = |full: bool| {
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        renderer.full_group_snapshots = full;
        let image = renderer.render_page(doc, 0).expect("synthetic page renders");
        assert_eq!(image.data.len(), FULL_BYTES, "the page renders at one pixel per point");
        (image.data, renderer.rgba_snapshot_bytes.load(Ordering::Relaxed))
    };
    (render(false), render(true))
}

fn assert_narrowed_matches_full(doc: &PdfDocument, case: &str) -> usize {
    let ((narrowed, narrowed_bytes), (full, full_bytes)) = render_both(doc);
    assert!(
        narrowed == full,
        "{case}: the narrowed snapshot must render the same bytes as the whole-page one"
    );
    assert!(full_bytes > 0, "{case}: the control must take a snapshot");
    assert!(
        narrowed_bytes < full_bytes,
        "{case}: the snapshot must be narrowed ({narrowed_bytes} of {full_bytes} bytes)"
    );
    narrowed_bytes
}

const SOFT_MASK: &str = "/SMask << /Type /Mask /S /Luminosity /G 6 0 R /BC [0.5] >> /ca 0.7";
const BLEND_MODES: [&str; 8] = [
    "Normal",
    "Multiply",
    "Screen",
    "Difference",
    "ColorDodge",
    "SoftLight",
    "Hue",
    "Luminosity",
];

#[test]
fn soft_masked_group_at_the_page_edge_matches_the_whole_page_snapshot() {
    // The fill reaches the right and bottom raster edges and has anti-aliased left and top edges.
    let content = "0 0.4 1 rg 20.3 0 43.7 30.6 re f /Half gs 1 0 0 rg 30.5 10.5 40 10 re f";
    for mode in BLEND_MODES {
        for isolated in [true, false] {
            let doc = group_document(
                &format!("{SOFT_MASK} /BM /{mode}"),
                &format!("/I {isolated}"),
                &format!("[0 0 {SIZE} {SIZE}]"),
                content,
            );
            let bytes = assert_narrowed_matches_full(&doc, &format!("{mode} isolated={isolated}"));
            // Columns 20..64 by the 31 bottom rows the fill reaches.
            assert_eq!(bytes, 44 * 31 * 4, "{mode} isolated={isolated}: snapshot rect");
        }
    }
}

#[test]
fn soft_masked_group_with_a_stroke_near_its_bbox_matches_the_whole_page_snapshot() {
    // A wide mitred stroke reaches past the /BBox the group is clipped to.
    let content = "6 w 0 j 0 0.6 0 RG 12.5 12.5 27 27 re S";
    for isolated in [true, false] {
        let doc = group_document(
            &format!("{SOFT_MASK} /BM /Multiply"),
            &format!("/I {isolated}"),
            "[10 10 42 42]",
            content,
        );
        let bytes = assert_narrowed_matches_full(&doc, &format!("stroke isolated={isolated}"));
        // The /BBox, grown half a pixel and anti-aliased, spans rows and columns 9..55 at most.
        assert!(bytes <= 46 * 46 * 4, "stroke isolated={isolated}: {bytes} bytes");
    }
}

#[test]
fn soft_masked_group_without_a_usable_bbox_matches_the_whole_page_snapshot() {
    // A zero-extent /BBox is not honoured, so the stroke is bounded only by what it paints.
    let content = "5 w 2 j 1 0 1 RG 8.2 8.2 m 30.7 40.1 l 50 9 l S";
    let doc = group_document(&format!("{SOFT_MASK} /BM /Screen"), "/I false", "[0 0 0 0]", content);
    assert_narrowed_matches_full(&doc, "unbounded stroke");
}

#[test]
fn knockout_group_at_the_page_edge_matches_the_whole_page_snapshot() {
    // Overlapping translucent paints, one reaching the raster corner and one stroked past /BBox.
    let content = "/Half gs 0 0 1 rg 30.4 0 33.6 20.2 re f 1 0 0 rg 40 5 24 30 re f \
                   4 w 0 0.5 0 RG 33.5 3.5 20 20 re S";
    for (bbox, isolated) in [
        (format!("[30 0 {SIZE} 36]"), true),
        (format!("[30 0 {SIZE} 36]"), false),
        ("[32 2 56 26]".to_string(), false),
    ] {
        let doc = group_document("/ca 1", &format!("/I {isolated} /K true"), &bbox, content);
        assert_narrowed_matches_full(&doc, &format!("knockout {bbox} isolated={isolated}"));
    }
}

#[test]
fn soft_masked_knockout_group_matches_the_whole_page_snapshot() {
    let content = "/Half gs 0 0 1 rg 30.4 0 33.6 20.2 re f 1 0 0 rg 40 5 24 30 re f";
    let doc = group_document(
        &format!("{SOFT_MASK} /BM /Multiply"),
        "/I true /K true",
        &format!("[30 0 {SIZE} 36]"),
        content,
    );
    assert_narrowed_matches_full(&doc, "soft-masked knockout");
}

#[test]
fn bounds_hold_exactly_the_touched_pixels() {
    let touched = [(3, 1), (9, 1), (0, 4), (11, 5)];
    let rect = PixelRect::bounding(12, 6, |pixel| touched.contains(&(pixel % 12, pixel / 12)));
    assert_eq!(
        rect,
        Some(PixelRect {
            left: 0,
            top: 1,
            right: 12,
            bottom: 6
        })
    );
    assert_eq!(PixelRect::bounding(12, 6, |_| false), None);
}

#[test]
fn group_change_bounds_count_the_faintest_alpha_of_an_isolated_group() {
    let parent = Pixmap::new(8, 6).expect("parent");
    let mut group = Pixmap::new(8, 6).expect("group");
    for (x, y) in [(1, 1), (6, 4)] {
        group.data_mut()[(y * 8 + x) * 4 + 3] = 1;
    }
    let bounds = group_change_bounds(&parent, &group, true);
    assert_eq!(
        bounds,
        Some(PixelRect {
            left: 1,
            top: 1,
            right: 7,
            bottom: 5
        })
    );
}

#[test]
fn mask_coverage_bounds_count_the_faintest_coverage() {
    let mut mask = Mask::new(8, 6).expect("mask");
    for (x, y) in [(2, 0), (7, 5)] {
        mask.data_mut()[y * 8 + x] = 1;
    }
    assert_eq!(
        mask_coverage_bounds(&mask),
        Some(PixelRect {
            left: 2,
            top: 0,
            right: 8,
            bottom: 6
        })
    );
}

#[test]
fn snapshots_hold_and_yield_the_last_column_and_row_of_their_rectangle() {
    let pixmap = Pixmap::new(5, 4).expect("pixmap");
    let rect = PixelRect {
        left: 1,
        top: 1,
        right: 4,
        bottom: 3,
    };
    let expected = [6, 7, 8, 11, 12, 13];
    let paint = RgbaSnapshot::region(&pixmap, Some(rect));
    assert_eq!(paint.pixels().collect::<Vec<_>>(), expected);
    let group = RgbaSnapshot::region(&pixmap, Some(rect));
    assert_eq!(
        (0..5 * 4).filter(|&pixel| group.holds(pixel)).collect::<Vec<_>>(),
        expected
    );
}

#[test]
fn soft_mask_is_blended_against_the_page_before_the_group_composites() {
    // The mask is white on the left half and black on the right, so the right half of the
    // group's fill must leave the backdrop as it was before the group.
    let mask = format!(
        "1 g 0 0 {} {SIZE} re f 0 g {} 0 {} {SIZE} re f",
        SIZE / 2,
        SIZE / 2,
        SIZE / 2
    );
    let doc = group_document_with_mask(
        "/SMask << /Type /Mask /S /Luminosity /G 6 0 R >>",
        "/I true",
        &format!("[0 0 {SIZE} {SIZE}]"),
        &format!("0 0 1 rg 0 0 {SIZE} {SIZE} re f"),
        &mask,
    );
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    let image = renderer.render_page(&doc, 0).expect("synthetic page renders");
    let pixel = |x: usize| &image.data[(32 * SIZE as usize + x) * 4..][..4];
    assert_eq!(pixel(10), [0, 0, 255, 255], "the white half shows the fill");
    assert_eq!(pixel(50), [230, 128, 51, 255], "the black half shows the backdrop");
}

#[test]
fn region_snapshot_restores_only_its_rectangle() {
    let mut pixmap = Pixmap::new(5, 4).expect("pixmap");
    for (index, byte) in pixmap.data_mut().iter_mut().enumerate() {
        *byte = index as u8;
    }
    let original = pixmap.data().to_vec();
    let rect = PixelRect {
        left: 1,
        top: 1,
        right: 4,
        bottom: 3,
    };
    let snapshot = RgbaSnapshot::region(&pixmap, Some(rect));
    assert_eq!(snapshot.byte_len(), 3 * 2 * 4);
    assert_eq!(snapshot.rows().map(|(first, _)| first).collect::<Vec<_>>(), vec![6, 11]);
    pixmap.data_mut().fill(255);
    snapshot.restore(pixmap.data_mut());
    for (pixel, bytes) in pixmap.data().as_chunks::<4>().0.iter().enumerate() {
        let (x, y) = (pixel % 5, pixel / 5);
        let expected: &[u8] = if (1..4).contains(&x) && (1..3).contains(&y) {
            &original[pixel * 4..pixel * 4 + 4]
        } else {
            &[255; 4]
        };
        assert_eq!(bytes.as_slice(), expected, "pixel ({x}, {y})");
    }
    assert_eq!(RgbaSnapshot::region(&pixmap, None).rows().count(), 0);
}

/// The group clip of the Type 3 knockout cases: the 10-point square at (30, 30).
const TYPE3_GROUP_BBOX: &str = "[30 30 40 40]";

/// The page pixel at device (`x`, `y`).
fn pixel(data: &[u8], x: u32, y: u32) -> &[u8] {
    let start = ((y * SIZE + x) * 4) as usize;
    &data[start..start + 4]
}

/// Renders a knockout group showing Type 3 glyphs that reach past its `/BBox`: the snapshot is
/// narrowed to the clip, renders as the whole-page one does, and nothing is painted outside it.
fn assert_type3_knockout_is_confined(content: &str, case: &str) -> Vec<u8> {
    let doc = group_document("/ca 1", "/I false /K true", TYPE3_GROUP_BBOX, content);
    assert_narrowed_matches_full(&doc, case);
    let ((image, _), _) = render_both(&doc);
    let backdrop = pixel(&image, 0, 0);
    for y in 0..SIZE {
        for x in 0..SIZE {
            // The /BBox in device space, plus the pixel its anti-aliased edge may reach.
            if !((29..41).contains(&x) && (23..35).contains(&y)) {
                assert_eq!(pixel(&image, x, y), backdrop, "{case}: pixel ({x}, {y})");
            }
        }
    }
    image
}

#[test]
fn knockout_group_showing_type3_glyphs_past_its_clip_narrows_to_the_clip() {
    let content = "BT /T3 20 Tf 25 25 Td (a) Tj 6 6 Td (a) Tj ET";
    let image = assert_type3_knockout_is_confined(content, "Tf");
    assert_ne!(pixel(&image, 35, 29), pixel(&image, 0, 0), "the glyphs paint");
}

#[test]
fn knockout_group_showing_type3_glyphs_selected_by_ext_g_state_narrows_to_the_clip() {
    // `/F1` is not Type 3; the `gs` selects a Type 3 font by reference (#4223).
    let content = "BT /F1 20 Tf 25 25 Td /T3Font gs (a) Tj 6 6 Td (a) Tj ET";
    let image = assert_type3_knockout_is_confined(content, "gs font");
    assert_ne!(pixel(&image, 35, 29), pixel(&image, 0, 0), "the glyphs paint");
}

#[test]
fn knockout_group_showing_type3_glyphs_in_text_clip_modes_narrows_to_the_clip() {
    for mode in 4..=7 {
        // A paint after ET runs under whatever clip the text object left behind.
        let content = format!("BT {mode} Tr /T3 20 Tf 25 25 Td (a) Tj 6 6 Td (a) Tj ET 0 0.5 0 rg 34 24 20 20 re f");
        let image = assert_type3_knockout_is_confined(&content, &format!("Tr {mode}"));
        let backdrop = pixel(&image, 0, 0);
        assert_eq!(
            pixel(&image, 31, 32) != backdrop,
            mode != 7,
            "Tr {mode}: glyphs paint in modes 4 to 6 only"
        );
        assert_ne!(pixel(&image, 37, 29), backdrop, "Tr {mode}: the paint after ET lands");
    }
}

#[test]
fn soft_mask_transfer_yielding_nan_matches_the_whole_page_snapshot() {
    // `0.5 + x^-1 * 0` is NaN where the luminosity is 0: the right half of the mask.
    let transfer = "/TR << /FunctionType 2 /Domain [0 1] /C0 [0.5] /C1 [0.5] /N -1 >>";
    let doc = group_document_with_mask(
        &format!("/SMask << /Type /Mask /S /Luminosity /G 6 0 R {transfer} >>"),
        "/I true",
        &format!("[0 0 {SIZE} {SIZE}]"),
        "0 0 1 rg 4 4 20 20 re f",
        &format!("0.8 g 0 0 {} {SIZE} re f", SIZE / 2),
    );
    assert_narrowed_matches_full(&doc, "NaN transfer");
}

/// The 2x2 RGB samples of image `/Im` and of the inline images, in ASCII hex.
const IMAGE_SAMPLES: &str = "FF0000 00FF00 0000FF 808080 >";

/// A one-page document painting `content` under ExtGState `/GS` (entries `ext_g_state`) with the
/// colour spaces `color_spaces`; `/SM` is the luminosity form of [`SOFT_MASK`] and `intent` adds a
/// CMYK OutputIntent so the compose-first and overprint corrections run through an ICC profile.
fn paint_document(content: &str, ext_g_state: &str, color_spaces: &str, intent: bool) -> PdfDocument {
    let mask = format!(
        "0.8 g 0 0 {} {SIZE} re f 0.3 g {} 0 {} {SIZE} re f",
        SIZE / 2,
        SIZE / 2,
        SIZE / 2
    );
    paint_document_with_mask(content, ext_g_state, color_spaces, intent, &mask)
}

/// [`paint_document`] with `mask` as the content of soft-mask form 6.
fn paint_document_with_mask(
    content: &str,
    ext_g_state: &str,
    color_spaces: &str,
    intent: bool,
    mask: &str,
) -> PdfDocument {
    let catalog = if intent {
        "<< /Type /Catalog /Pages 2 0 R /OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX \
         /OutputCondition (Constant) /DestOutputProfile 7 0 R >>] >>"
    } else {
        "<< /Type /Catalog /Pages 2 0 R >>"
    };
    let icc = super::super::own_colour_mirror_tests::constant_cmyk_icc();
    let mut profile = format!("<< /N 4 /Length {} >>\nstream\n", icc.len()).into_bytes();
    profile.extend_from_slice(&icc);
    profile.extend_from_slice(b"\nendstream");
    let bodies: Vec<Vec<u8>> = vec![
        catalog.as_bytes().to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {SIZE} {SIZE}] /Contents 4 0 R \
             /Resources << /ExtGState << /GS << {ext_g_state} >> >> /ColorSpace << {color_spaces} >> \
             /XObject << /Im 8 0 R /St 9 0 R >> /Shading << /Sh 10 0 R >> /Pattern << /P 11 0 R >> \
             /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>"
        )
        .into_bytes(),
        stream("", content).into_bytes(),
        b"<< >>".to_vec(),
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 {SIZE} {SIZE}] \
                 /Group << /S /Transparency /CS /DeviceGray >>"
            ),
            mask,
        )
        .into_bytes(),
        profile,
        stream(
            "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 \
             /Filter /ASCIIHexDecode",
            IMAGE_SAMPLES,
        )
        .into_bytes(),
        stream(
            "/Type /XObject /Subtype /Image /Width 8 /Height 4 /ImageMask true /Filter /ASCIIHexDecode",
            "0F 55 AA F0 >",
        )
        .into_bytes(),
        b"<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 64 64] /Extend [true true] \
          /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >>"
            .to_vec(),
        b"<< /PatternType 2 /Shading 10 0 R >>".to_vec(),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        bytes.extend_from_slice(body);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes());
    for offset in &offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            bodies.len() + 1
        )
        .as_bytes(),
    );
    PdfDocument::from_bytes(bytes).expect("synthetic PDF")
}

/// The raster, sidecar planes and snapshot bytes of one render.
struct PaintRender {
    rgba: Vec<u8>,
    cmyk: Vec<u8>,
    spots: Vec<u8>,
    snapshot_bytes: usize,
}

/// [`render_both`] with the CMYK sidecar plane forced on, so the sidecar mirrors take snapshots.
fn render_paint_both(doc: &PdfDocument) -> (PaintRender, PaintRender) {
    let render = |full: bool| {
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        renderer.full_group_snapshots = full;
        renderer.force_cmyk_sidecar = true;
        let image = renderer.render_page(doc, 0).expect("synthetic page renders");
        assert_eq!(image.data.len(), FULL_BYTES, "the page renders at one pixel per point");
        let sidecar = renderer.cmyk_sidecar.as_ref().expect("the sidecar is forced on");
        PaintRender {
            rgba: image.data,
            cmyk: sidecar.cmyk().to_vec(),
            spots: sidecar.spot_state().to_vec(),
            snapshot_bytes: renderer.rgba_snapshot_bytes.load(Ordering::Relaxed),
        }
    };
    (render(false), render(true))
}

fn assert_paint_matches_full(doc: &PdfDocument, case: &str) {
    let (narrowed, full) = render_paint_both(doc);
    assert!(
        narrowed.rgba == full.rgba,
        "{case}: a paint snapshot of the paint's bounds must render the same bytes as a whole-page one"
    );
    assert!(
        narrowed.cmyk == full.cmyk,
        "{case}: the CMYK sidecar plane must match the whole-page one"
    );
    assert!(
        narrowed.spots == full.spots,
        "{case}: the spot planes must match the whole-page ones"
    );
    let (narrowed_bytes, full_bytes) = (narrowed.snapshot_bytes, full.snapshot_bytes);
    assert!(full_bytes > 0, "{case}: the control must take a paint snapshot");
    assert!(
        narrowed_bytes < full_bytes,
        "{case}: the snapshots must be narrowed ({narrowed_bytes} of {full_bytes} bytes)"
    );
}

const OVERPRINT: &str = "/OP true /op true /OPM 1";
const SEPARATION: &str = "/Spot [/Separation /Spot /DeviceCMYK << /FunctionType 2 /Domain [0 1] \
                          /C0 [0 0 0 0] /C1 [0 1 1 0] /N 1 >>]";

#[test]
fn overprinted_fills_match_the_whole_page_snapshot() {
    let content = "/GS gs 1 0 0 0 k 10.3 10.3 20 20 re f 0 1 0 0 k 18.6 18.2 20 20 re f \
                   0 0 1 0 k 50 50 20 20 re f";
    for intent in [false, true] {
        let doc = paint_document(content, OVERPRINT, "", intent);
        assert_paint_matches_full(&doc, &format!("overprint fill intent={intent}"));
    }
}

#[test]
fn overprinted_strokes_reach_their_joins_and_caps() {
    // A sharp mitred join reaches many half-widths past the vertex; square caps reach past the ends.
    let content = "/GS gs 0 0 1 0 K 8 w 0 j 10 M 12 12 m 50 20 l 12 25 l S \
                   2 J 6 w 0 1 0 0 K 55 55 m 60 60 l S 1 j 1 J 10 w 20 45 m 21 45 l S";
    for intent in [false, true] {
        let doc = paint_document(content, OVERPRINT, "", intent);
        assert_paint_matches_full(&doc, &format!("overprint stroke intent={intent}"));
    }
}

#[test]
fn hairline_and_transformed_strokes_match_the_whole_page_snapshot() {
    let content = "/GS gs 0 0 0 1 K 0 w 5 5 m 58 40 l S q 0.6 0.4 -0.3 0.8 20 4 cm 3 w 0 j 4 4 m 30 4 l 4 30 l S Q";
    let doc = paint_document(content, OVERPRINT, "", true);
    assert_paint_matches_full(&doc, "hairline and skewed stroke");
}

#[test]
fn wide_strokes_under_a_rotated_or_sheared_ctm_match_the_whole_page_snapshot() {
    for matrix in ["0 1 -1 0 64 0", "0 -1 -1 0 64 64", "1 0.8 0.8 1 0 0"] {
        let content = format!(
            "0.3 0.6 0.9 rg 0 0 {SIZE} {SIZE} re f /GS gs q {matrix} cm 1 M 14 w 0 0 1 0 K 12 20 m 24 20 l S Q"
        );
        let doc = paint_document(&content, OVERPRINT, "", true);
        assert_paint_matches_full(&doc, &format!("wide stroke under {matrix}"));
    }
}

#[test]
fn fill_and_stroke_combinations_match_the_whole_page_snapshot() {
    let content = "/GS gs 0.2 0.7 0 0.1 k 0 0 1 0 K 5 w 15.5 15.5 30 30 re B 1 0 0 0 k 40 40 30 30 re b";
    for ext in [OVERPRINT, "/ca 0.5 /CA 0.5", "/ca 0.5 /OP true /op true"] {
        let doc = paint_document(content, ext, "", true);
        assert_paint_matches_full(&doc, &format!("B and b under {ext}"));
    }
}

#[test]
fn transparent_cmyk_paints_match_the_whole_page_snapshot() {
    let content = "/GS gs 0.2 0.7 0 0.1 k 12 12 30 30 re f 0.9 0 0.4 0 K 3 w 20 20 40 40 re S";
    for ext in ["/ca 0.5 /CA 0.5", "/BM /Multiply /ca 0.8 /CA 0.8"] {
        let doc = paint_document(content, ext, "", true);
        assert_paint_matches_full(&doc, &format!("transparent cmyk {ext}"));
    }
}

#[test]
fn opaque_sidecar_paints_match_the_whole_page_snapshot() {
    let content = "0.2 0.7 0 0.1 k 12.4 12.4 30 30 re f 0 0.5 0.5 0 K 4 w 8 8 m 50 30 l S \
                   0.3 0.6 0.9 rg 30 30 25 25 re f 0.1 0.2 0.3 RG 3 w 40 5 20 20 re S";
    // `/GS` declares overprint so the page gets a sidecar, but the content never selects it.
    let doc = paint_document(content, OVERPRINT, "", false);
    assert_paint_matches_full(&doc, "opaque cmyk and rgb under a sidecar");
}

#[test]
fn spot_ink_paints_match_the_whole_page_snapshot() {
    let content = "/GS gs /Spot cs 0.8 scn 12.3 12.3 30 30 re f /Spot CS 0.6 SCN 5 w 30 30 m 60 60 l S";
    for ext in ["/ca 0.5", OVERPRINT] {
        let doc = paint_document(content, ext, SEPARATION, true);
        assert_paint_matches_full(&doc, &format!("spot ink under {ext}"));
    }
}

#[test]
fn sidecar_and_spot_snapshots_hold_the_whole_paint_rectangle() {
    let pixmap = Pixmap::new(5, 4).expect("pixmap");
    let bounds = Some(PixelRect {
        left: 1,
        top: 1,
        right: 4,
        bottom: 3,
    });
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    renderer.cmyk_sidecar = Some(crate::rendering::sidecar::CmykSidecar::new(
        5,
        4,
        vec!["Ink".to_string()],
    ));
    let cmyk = crate::content::graphics_state::GraphicsState {
        fill_color_cmyk: Some((0.0, 0.0, 1.0, 0.0)),
        fill_spot_inks: vec![("Ink".to_string(), 1.0)],
        ..Default::default()
    };
    let rgb = crate::content::graphics_state::GraphicsState::default();
    for (name, snapshot) in [
        (
            "CMYK sidecar",
            renderer.cmyk_sidecar_snapshot(&pixmap, &cmyk, true, bounds),
        ),
        (
            "RGB sidecar",
            renderer.cmyk_sidecar_snapshot_for_rgb_paint(&pixmap, &rgb, true, bounds),
        ),
        (
            "spot",
            renderer
                .spot_paint_snapshot(&pixmap, &cmyk, true, bounds)
                .map(|mirror| match mirror {
                    SpotMirror::Diff(snapshot) => snapshot,
                    SpotMirror::Coverage => panic!("a paint without coverage mirrors by difference"),
                }),
        ),
    ] {
        let held = snapshot.map(|snapshot| snapshot.pixels().collect::<Vec<_>>());
        assert_eq!(held, Some(vec![6, 7, 8, 11, 12, 13]), "{name}");
    }
}

#[test]
fn soft_masked_path_paints_match_the_whole_page_snapshot() {
    let content = "/GS gs 0 0.4 1 rg 20.3 10 30.5 25 re f 1 j 1 J 6 w 1 0 0 RG 10 40 m 55 50 l S \
                   0.2 0.8 0.1 rg 0 0 0 RG 2 w 30 30 20.5 20.5 re B";
    for blend in ["Normal", "Multiply", "Hue"] {
        let doc = paint_document(content, &format!("{SOFT_MASK_SM} /BM /{blend}"), "", false);
        assert_paint_matches_full(&doc, &format!("soft-masked path paints {blend}"));
    }
}

const SOFT_MASK_SM: &str = "/SMask << /Type /Mask /S /Luminosity /G 6 0 R /BC [0.5] >> /ca 0.7";

#[test]
fn paint_bounds_cover_the_stroke_and_stay_on_the_raster() {
    let pixmap = Pixmap::new(64, 64).expect("pixmap");
    let mut builder = tiny_skia::PathBuilder::new();
    builder.move_to(10.0, 10.0);
    builder.line_to(20.0, 10.0);
    let path = builder.finish().expect("path");
    let identity = tiny_skia::Transform::identity();
    let fill = path_paint_bounds(&pixmap, &path, identity, None).expect("fill bounds");
    assert_eq!(
        (fill.left, fill.top, fill.right, fill.bottom),
        (8, 8, 22, 12),
        "the fill bounds grow by the anti-aliasing margin"
    );
    let gs = crate::content::graphics_state::GraphicsState {
        line_width: 4.0,
        ..Default::default()
    };
    let stroke = path_paint_bounds(&pixmap, &path, identity, Some(&gs)).expect("stroke bounds");
    assert!(stroke.left <= 8 - 2 && stroke.top <= 10 - 2 - 2 && stroke.bottom >= 10 + 2 + 2);
    let beyond = tiny_skia::Transform::from_translate(100.0, 0.0);
    assert_eq!(
        path_paint_bounds(&pixmap, &path, beyond, None),
        None,
        "a paint past the raster holds nothing"
    );
}

#[test]
fn paint_bounds_reach_a_wide_stroke_under_a_quarter_turn() {
    let pixmap = Pixmap::new(64, 64).expect("pixmap");
    let mut builder = tiny_skia::PathBuilder::new();
    builder.move_to(20.0, 20.0);
    builder.line_to(30.0, 20.0);
    let path = builder.finish().expect("path");
    // `sx` and `sy` are zero, so the whole stroke reach comes from `kx` and `ky`.
    let quarter_turn = tiny_skia::Transform::from_row(0.0, 1.0, -1.0, 0.0, 64.0, 0.0);
    let gs = crate::content::graphics_state::GraphicsState {
        line_width: 14.0,
        miter_limit: 1.0,
        ..Default::default()
    };
    let stroke = path_paint_bounds(&pixmap, &path, quarter_turn, Some(&gs)).expect("stroke bounds");
    // The device path runs down column 44 from row 20 to row 30.
    assert!(
        stroke.left <= 44 - 7 && stroke.right >= 44 + 7 && stroke.top <= 20 - 7 && stroke.bottom >= 30 + 7,
        "a stroke reaching 7 device pixels is covered, got {stroke:?}"
    );
}

#[test]
fn paint_bounds_reach_a_wide_stroke_under_a_tiny_transform() {
    let pixmap = Pixmap::new(64, 64).expect("pixmap");
    let mut builder = tiny_skia::PathBuilder::new();
    builder.move_to(0.0, 0.0);
    builder.line_to(1.0, 0.0);
    let path = builder.finish().expect("path");
    let tiny = tiny_skia::Transform::from_row(1e-25, 0.0, 0.0, 1e-25, 32.0, 32.0);
    let gs = crate::content::graphics_state::GraphicsState {
        line_width: 1e26,
        ..Default::default()
    };
    let stroke = path_paint_bounds(&pixmap, &path, tiny, Some(&gs)).expect("stroke bounds");
    assert!(
        stroke.left <= 32 - 5 && stroke.right >= 32 + 5 && stroke.top <= 32 - 5 && stroke.bottom >= 32 + 5,
        "a stroke reaching 5 device pixels is covered, got {stroke:?}"
    );
}

#[test]
fn a_paint_snapshot_allocates_only_its_rectangle() {
    let pixmap = Pixmap::new(64, 64).expect("pixmap");
    let renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    let rect = PixelRect {
        left: 3,
        top: 5,
        right: 11,
        bottom: 9,
    };
    let snapshot = renderer.rgba_snapshot(&pixmap, Some(rect));
    assert_eq!(snapshot.byte_len(), 8 * 4 * 4);
}

#[test]
fn a_path_paint_takes_no_spot_snapshot() {
    // `B` under a spot ink, with neither overprint nor transparency: only the spot mirror runs.
    let content = "/Spot cs 0.8 scn /Spot CS 0.6 SCN 5 w 12 12 30 30 re B";
    // `/GS` declares overprint so the page gets a sidecar, but the content never selects it.
    let doc = paint_document(content, OVERPRINT, SEPARATION, false);
    let (narrowed, _) = render_paint_both(&doc);
    assert_eq!(narrowed.snapshot_bytes, 0);
}

#[test]
fn soft_masked_spot_paints_keep_the_planes_of_a_whole_page_snapshot() {
    let content = "0.2 0.4 0 0 k 0 0 64 8 re f /Spot cs 0.4 scn 0 50 64 8 re f \
                   /GS gs 0.8 scn 12.3 12.3 30 30 re f /Spot CS 0.6 SCN 5 w 30 30 m 60 60 l S";
    let doc = paint_document(content, SOFT_MASK_SM, SEPARATION, false);
    assert_paint_matches_full(&doc, "soft-masked spot paints");
}

/// A luminosity soft mask whose transfer `0.5 + x^-1 * 0` is NaN where the luminosity is 0.
const NAN_SOFT_MASK: &str = "/SMask << /Type /Mask /S /Luminosity /G 6 0 R \
                             /TR << /FunctionType 2 /Domain [0 1] /C0 [0.5] /C1 [0.5] /N -1 >> >>";

#[test]
fn a_nan_soft_mask_zeroes_the_planes_beyond_the_paint_as_a_whole_page_snapshot_does() {
    // The right half of the mask is unpainted, so its blend stores 0 there. The spot band lies far
    // above the only masked paint, outside its snapshot.
    let content = "/Spot cs 0.4 scn 0 48 64 8 re f /GS gs 0.8 scn 4 4 8 8 re f";
    let left_half = format!("0.8 g 0 0 {} {SIZE} re f", SIZE / 2);
    let doc = paint_document_with_mask(content, NAN_SOFT_MASK, SEPARATION, false, &left_half);
    assert_paint_matches_full(&doc, "NaN soft mask over a spot plane");
}

#[test]
fn a_nan_mask_value_zeroes_every_plane_outside_the_snapshot_as_a_whole_page_snapshot_does() {
    // A rendered group drops these pixels of its process plane at composite, so blend directly.
    let size = SIZE as usize;
    let outside = 40 * size + 40;
    let mut mask_alpha = vec![1.0; size * size];
    mask_alpha[outside] = f32::NAN;
    let blend = |bounds: PixelRect| {
        let mut pixmap = Pixmap::new(SIZE, SIZE).expect("pixmap");
        let mut renderer = renderer_with_spot_sidecar();
        pixmap.data_mut().fill(200);
        let sidecar = renderer.cmyk_sidecar.as_mut().expect("sidecar");
        sidecar.cmyk_mut().fill(200);
        sidecar.spot_state_mut().fill(200);
        let rgba = renderer.rgba_snapshot(&pixmap, Some(bounds));
        let sidecar = renderer.cmyk_sidecar.as_ref().expect("sidecar");
        let cmyk = RgbaSnapshot::of(sidecar.cmyk(), sidecar.dims(), Some(bounds));
        let spots = RegionSnapshot::of(sidecar.spot_state(), sidecar.dims(), Some(bounds));
        renderer.blend_mask_alpha(&mut pixmap, &rgba, Some(&spots), Some(&cmyk), &mask_alpha);
        let sidecar = renderer.cmyk_sidecar.as_ref().expect("sidecar");
        [
            pixmap.data().to_vec(),
            sidecar.cmyk().to_vec(),
            sidecar.spot_state().to_vec(),
        ]
    };
    let whole = PixelRect {
        left: 0,
        top: 0,
        right: size,
        bottom: size,
    };
    let [rgba, cmyk, spots] = blend(PAINT_RECT);
    assert_eq!(cmyk[outside * 4..outside * 4 + 4], [0; 4], "process plane");
    assert_eq!(spots[outside], 0, "spot plane");
    assert!([rgba, cmyk, spots] == blend(whole), "every plane matches");
}

#[test]
fn knockout_group_path_paints_keep_the_planes_of_a_whole_page_snapshot() {
    // Without an OutputIntent a translucent CMYK paint in a group composes over its backdrop alpha.
    let content = "/Half gs 0.2 0.7 0 0.1 k 0 0 1 0 K 4 w 10.3 10.3 30 30 re B 1 0 0 0 k 25 25 30 30 re B";
    let doc = group_document("/ca 1", "/I true /K true", "[0 0 60 60]", content);
    assert_paint_matches_full(&doc, "knockout group path paints");
}

/// A renderer with a 64 by 64 sidecar holding one spot ink.
fn renderer_with_spot_sidecar() -> PageRenderer {
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    renderer.cmyk_sidecar = Some(crate::rendering::sidecar::CmykSidecar::new(
        SIZE,
        SIZE,
        vec!["Spot".into()],
    ));
    renderer
}

const PAINT_RECT: PixelRect = PixelRect {
    left: 3,
    top: 5,
    right: 11,
    bottom: 9,
};

#[test]
fn a_soft_masked_paint_copies_only_its_rectangle_of_each_plane() {
    let pixmap = Pixmap::new(SIZE, SIZE).expect("pixmap");
    let mut renderer = renderer_with_spot_sidecar();
    let _group = {
        renderer.knockout_resources.reset(Some(1 << 20));
        renderer.knockout_resources.reserve(Some(0)).expect("group scope")
    };
    let gs = crate::content::graphics_state::GraphicsState {
        smask: Some(crate::content::graphics_state::SoftMaskForm {
            form_ref: crate::object::ObjectRef::new(1, 0),
            subtype: crate::content::graphics_state::SoftMaskSubtype::Alpha,
            backdrop: None,
            transfer: None,
        }),
        ..Default::default()
    };
    let mask = renderer
        .paint_mask_snapshots(&pixmap, &gs, Some(PAINT_RECT))
        .expect("reservation")
        .expect("a soft-masked paint takes snapshots");
    let process = mask.process.expect("a group keeps the process plane");
    assert_eq!(process.byte_len(), 8 * 4 * 4);
    // One spot ink has a tint plane and a backdrop-alpha plane.
    assert_eq!(mask.spots.expect("the page has a sidecar").byte_len(), 8 * 4 * 2);
}

#[test]
fn a_group_path_paint_copies_only_the_backdrop_alpha_of_its_rectangle() {
    let pixmap = Pixmap::new(SIZE, SIZE).expect("pixmap");
    let doc = paint_document("", OVERPRINT, "", false);
    let mut renderer = renderer_with_spot_sidecar();
    renderer.knockout_resources.reset(Some(1 << 20));
    let _group = renderer.knockout_resources.reserve(Some(0)).expect("group scope");
    let gs = crate::content::graphics_state::GraphicsState::default();
    let snapshot = renderer
        .group_path_snapshot(&pixmap, &gs, &doc, true, Some(PAINT_RECT))
        .expect("reservation")
        .expect("a paint in a group takes its backdrop alpha");
    assert_eq!(snapshot.alpha.byte_len(), 8 * 4);
}

#[test]
fn stacked_planes_restore_and_index_their_rectangle() {
    let source: Vec<u8> = (0..40).collect();
    let rect = PixelRect {
        left: 1,
        top: 1,
        right: 3,
        bottom: 3,
    };
    let snapshot = RegionSnapshot::<1>::of(&source, (5, 4), Some(rect));
    assert_eq!(
        snapshot.rows().map(|(first, _)| first).collect::<Vec<_>>(),
        vec![6, 11, 26, 31]
    );
    let mut dest = vec![255u8; 40];
    snapshot.restore(&mut dest);
    for (index, byte) in dest.iter().enumerate() {
        let held = [6, 7, 11, 12, 26, 27, 31, 32].contains(&index);
        assert_eq!(*byte, if held { source[index] } else { 255 }, "byte {index}");
        assert_eq!(snapshot.holds(index), held, "pixel {index}");
    }
}

#[test]
fn a_fill_and_stroke_under_a_spot_ink_writes_the_spot_plane_without_a_snapshot() {
    let content = "/Spot cs 0.8 scn /Spot CS 0.6 SCN 8 w 16 16 32 32 re B";
    let doc = paint_document(content, OVERPRINT, SEPARATION, false);
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    renderer.force_cmyk_sidecar = true;
    renderer.render_page(&doc, 0).expect("synthetic page renders");
    let sidecar = renderer.cmyk_sidecar.as_ref().expect("the page declares a sidecar");
    let plane = sidecar.spot_plane(0).expect("the page has one spot ink");
    let size = SIZE as usize;
    assert_eq!(plane[32 * size + 32], 204, "the fill lays tint 0.8 inside the square");
    assert_eq!(plane[32 * size + 16], 153, "the stroke lays tint 0.6 on its edge");
    assert_eq!(plane[2 * size + 2], 0, "nothing paints the corner");
    assert_eq!(renderer.rgba_snapshot_bytes.load(Ordering::Relaxed), 0);
}

/// Prints the median render time and the snapshot bytes of
/// `test_documents/pdf/nougat_041.pdf` (one page) over seven runs of each mode: snapshots narrowed
/// to each paint, and the same build forced to whole-page ones. Every run parses the document anew
/// and the modes alternate, so neither one inherits the other's content cache.
///
/// `cargo test --release -p xberg-native-pdf --lib snapshot_figures -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, not a check"]
#[expect(clippy::print_stdout, reason = "the measurement is read from the test output")]
fn snapshot_figures() {
    const RUNS: usize = 7;
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../test_documents/pdf/nougat_041.pdf");
    let bytes = std::fs::read(path).expect("the test_documents corpus holds nougat_041.pdf");
    let render = |full: bool| {
        let doc = PdfDocument::from_bytes(bytes.clone()).expect("nougat_041.pdf parses");
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(150).as_raw());
        renderer.full_group_snapshots = full;
        let started = std::time::Instant::now();
        let raster = renderer.render_page(&doc, 0).expect("page renders").data;
        let elapsed = started.elapsed();
        (elapsed, renderer.rgba_snapshot_bytes.load(Ordering::Relaxed), raster)
    };
    // One discarded run pays the process-wide setup.
    let expected = render(false).2;
    let mut samples = [Vec::new(), Vec::new()];
    for _ in 0..RUNS {
        for full in [false, true] {
            let (elapsed, snapshot_bytes, raster) = render(full);
            assert!(raster == expected, "every run must render the same pixels");
            samples[usize::from(full)].push((elapsed, snapshot_bytes));
        }
    }
    for (full, mut runs) in [false, true].into_iter().zip(samples) {
        runs.sort_unstable();
        let (median, snapshot_bytes) = runs[RUNS / 2];
        println!("page 1 at 150 DPI, whole-page snapshots {full}: median {median:?}, {snapshot_bytes} snapshot bytes");
    }
}

/// `op` placed upright, skewed, off the raster edge, and shrunk far enough to be pre-resized.
fn placements(op: &str) -> [String; 4] {
    [
        "30.3 0 0 20.7 10.4 12.2",
        "20 12 -9 18 40 30",
        "30 0 0 30 50.5 -9.5",
        "1.6 0 0 1.4 3.3 55.1",
    ]
    .map(|matrix| format!("q {matrix} cm {op} Q"))
}

/// [`assert_paint_matches_full`] for a page of small paints, none of which may take a snapshot of
/// the whole page: all their snapshots together stay below one.
fn assert_every_paint_snapshot_is_narrowed(doc: &PdfDocument, case: &str) {
    let (narrowed, full) = render_paint_both(doc);
    assert!(
        narrowed.rgba == full.rgba && narrowed.cmyk == full.cmyk && narrowed.spots == full.spots,
        "{case}: a paint snapshot of the paint's bounds must render the same bytes as a whole-page one"
    );
    let narrowed_bytes = narrowed.snapshot_bytes;
    assert!(
        narrowed_bytes > 0 && narrowed_bytes < FULL_BYTES,
        "{case}: the paint must take only bounded snapshots, took {narrowed_bytes} bytes"
    );
}

#[test]
fn soft_masked_images_match_the_whole_page_snapshot() {
    let inline = format!("BI /W 2 /H 2 /CS /RGB /BPC 8 /F /AHx ID {IMAGE_SAMPLES} EI");
    for (name, op) in [("XObject", "/Im Do"), ("inline", inline.as_str())] {
        for blend in ["Normal", "Multiply", "Hue"] {
            for placed in placements(op) {
                let content = format!("/GS gs {placed}");
                let doc = paint_document(&content, &format!("{SOFT_MASK_SM} /BM /{blend}"), "", false);
                assert_every_paint_snapshot_is_narrowed(&doc, &format!("soft-masked {name} {blend} {placed}"));
            }
        }
    }
}

#[test]
fn overprinted_and_spot_stencils_match_the_whole_page_snapshot() {
    let inline = "BI /W 8 /H 4 /IM true /F /AHx ID 0F55AAF0 > EI";
    for (name, op) in [("XObject", "/St Do"), ("inline", inline)] {
        for (colour, spaces) in [("1 0 0 0 k", ""), ("/Spot cs 0.8 scn", SEPARATION)] {
            for ext in [OVERPRINT, "/ca 0.5"] {
                for placed in placements(op) {
                    let content = format!("0 1 0 0 k 10 10 20 20 re f /GS gs {colour} {placed}");
                    let doc = paint_document(&content, ext, spaces, true);
                    assert_every_paint_snapshot_is_narrowed(&doc, &format!("{name} {colour} {ext} {placed}"));
                }
            }
        }
    }
}

#[test]
fn soft_masked_shadings_under_a_clip_match_the_whole_page_snapshot() {
    for blend in ["Normal", "Difference"] {
        for clip in ["10.3 10.6 30 25 re W n", "45 5 m 63 30 l 35 45 l h W n"] {
            let content = format!("/GS gs q {clip} /Sh sh Q");
            let doc = paint_document(&content, &format!("{SOFT_MASK_SM} /BM /{blend}"), "", false);
            assert_every_paint_snapshot_is_narrowed(&doc, &format!("shading {blend} clip {clip}"));
        }
    }
}

/// Snapshot bytes of one render of `doc` with the sidecar forced on: RGBA and group backdrop alpha.
fn snapshot_bytes_of(doc: &PdfDocument) -> (usize, usize) {
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    renderer.force_cmyk_sidecar = true;
    renderer.render_page(doc, 0).expect("synthetic page renders");
    (
        renderer.rgba_snapshot_bytes.load(Ordering::Relaxed),
        renderer.group_alpha_snapshot_bytes.load(Ordering::Relaxed),
    )
}

#[test]
fn a_small_fill_under_overprint_snapshots_far_less_than_the_page() {
    let doc = paint_document("/GS gs 0 0 0 1 k 20 20 8 8 re f", OVERPRINT, "", true);
    let (bytes, _) = snapshot_bytes_of(&doc);
    assert!(bytes > 0, "the fill must take a snapshot");
    assert!(
        bytes < FULL_BYTES / 2,
        "a fill of 8 by 8 points took {bytes} snapshot bytes"
    );
}

#[test]
fn a_small_fill_and_stroke_under_overprint_snapshot_far_less_than_the_page() {
    let doc = paint_document("/GS gs 0 0 0 1 k 0 0 0 1 K 1 M 2 w 20 20 8 8 re B", OVERPRINT, "", true);
    let (bytes, _) = snapshot_bytes_of(&doc);
    assert!(bytes > 0, "the paint must take snapshots");
    assert!(
        bytes < FULL_BYTES / 2,
        "a fill and stroke of 8 by 8 points took {bytes} snapshot bytes"
    );
}

#[test]
fn a_small_stroke_under_overprint_snapshots_far_less_than_the_page() {
    let doc = paint_document("/GS gs 0 0 0 1 K 1 M 2 w 20 20 8 8 re S", OVERPRINT, "", true);
    let (bytes, _) = snapshot_bytes_of(&doc);
    assert!(bytes > 0, "the stroke must take a snapshot");
    assert!(
        bytes < FULL_BYTES / 2,
        "a stroke of 8 by 8 points took {bytes} snapshot bytes"
    );
}

#[test]
fn a_group_fill_and_stroke_take_the_backdrop_alpha_of_their_bounds_only() {
    let content = "0.2 0.7 0 0.1 k 0 0 1 0 K 1 M 2 w 20 20 8 8 re B";
    let doc = group_document("/ca 1", "/I true /K true", "[0 0 64 64]", content);
    let (_, alpha) = snapshot_bytes_of(&doc);
    assert!(alpha > 0, "the group paint must take a backdrop alpha");
    // One whole-page alpha plane is 64 * 64 bytes; both sides together reach about 12 by 12 pixels.
    assert!(
        alpha < (SIZE * SIZE) as usize / 2,
        "the fill and the stroke took {alpha} alpha bytes"
    );
}

/// The farthest `stroke_path` colours from `path`'s own device bounds, by rasterising it.
fn stroke_extent_is_covered(path: &tiny_skia::Path, gs: &crate::content::graphics_state::GraphicsState) {
    let mut pixmap = Pixmap::new(256, 256).expect("pixmap");
    let transform = tiny_skia::Transform::from_translate(100.0, 100.0);
    let stroke = tiny_skia::Stroke {
        width: gs.line_width,
        line_cap: tiny_skia::LineCap::Square,
        miter_limit: gs.miter_limit,
        ..Default::default()
    };
    let paint = tiny_skia::Paint::default();
    pixmap.stroke_path(path, &paint, &stroke, transform, None);
    let bounds = path_paint_bounds(&pixmap, path, transform, Some(gs)).expect("stroke bounds");
    for (index, pixel) in pixmap.pixels().iter().enumerate() {
        if pixel.alpha() != 0 {
            let (x, y) = (index % 256, index / 256);
            assert!(
                (bounds.left..bounds.right).contains(&x) && (bounds.top..bounds.bottom).contains(&y),
                "pixel ({x}, {y}) is stroked outside {bounds:?}"
            );
        }
    }
}

#[test]
fn paint_bounds_hold_the_corner_of_a_square_cap_on_a_diagonal_stroke() {
    let mut builder = tiny_skia::PathBuilder::new();
    builder.move_to(0.0, 0.0);
    builder.line_to(30.0, 30.0);
    let path = builder.finish().expect("path");
    let gs = crate::content::graphics_state::GraphicsState {
        line_width: 40.0,
        miter_limit: 1.0,
        ..Default::default()
    };
    stroke_extent_is_covered(&path, &gs);
}

#[test]
fn an_alpha_snapshot_holds_the_alpha_byte_of_each_pixel() {
    let mut pixmap = Pixmap::new(3, 2).expect("pixmap");
    for (index, pixel) in pixmap.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let n = index as u8;
        *pixel = [10 + n, 20 + n, 30 + n, 40 + n];
    }
    let rect = PixelRect {
        left: 1,
        top: 0,
        right: 3,
        bottom: 2,
    };
    let snapshot = RegionSnapshot::alpha(&pixmap, Some(rect));
    let held: Vec<u8> = snapshot.pixels().map(|pixel| snapshot.pixel(pixel)[0]).collect();
    assert_eq!(held, vec![41, 42, 44, 45]);
}

#[test]
fn text_under_a_fill_pattern_is_attenuated_by_its_soft_mask() {
    let content = "/Pattern cs /P scn BT /F1 40 Tf 2 12 Td (HHH) Tj ET";
    let render = |ext: &str| {
        let doc = paint_document(&format!("/GS gs {content}"), ext, "", false);
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        renderer.render_page(&doc, 0).expect("synthetic page renders").data
    };
    let plain = render("/ca 1");
    let masked = render("/SMask << /Type /Mask /S /Luminosity /G 6 0 R /BC [0.5] >>");
    assert!(plain != vec![0; FULL_BYTES], "the pattern text paints something");
    assert!(plain != masked, "the soft mask must change the pattern text");
}

#[test]
fn a_soft_masked_paint_keeps_the_whole_process_plane_for_a_write_to_it() {
    let pixmap = Pixmap::new(SIZE, SIZE).expect("pixmap");
    let mut renderer = renderer_with_spot_sidecar();
    let gs = crate::content::graphics_state::GraphicsState {
        smask: Some(crate::content::graphics_state::SoftMaskForm {
            form_ref: crate::object::ObjectRef::new(1, 0),
            subtype: crate::content::graphics_state::SoftMaskSubtype::Alpha,
            backdrop: None,
            transfer: None,
        }),
        ..Default::default()
    };
    let mut mask = renderer
        .paint_mask_snapshots(&pixmap, &gs, Some(PAINT_RECT))
        .expect("reservation");
    assert!(
        mask.as_ref().is_some_and(|mask| mask.process.is_none()),
        "outside a group the mask keeps no process plane of its own"
    );
    renderer.keep_process_for_mask(&mut mask, false);
    assert!(
        mask.as_ref().is_some_and(|mask| mask.process.is_none()),
        "no write, no plane"
    );
    renderer.keep_process_for_mask(&mut mask, true);
    let process = mask
        .and_then(|mask| mask.process)
        .expect("a process write keeps the plane");
    assert_eq!(process.byte_len(), FULL_BYTES);
}
