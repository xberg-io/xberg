use super::*;

/// The 2x2 RGB samples of image `/Im` and of the inline images, in ASCII hex.
const IMAGE_SAMPLES: &str = "FF0000 00FF00 0000FF 808080 >";

/// A form that is not a transparency group, with `entries`, painting past a 20 by 16 box.
fn ordinary_form(entries: &str) -> Vec<u8> {
    stream(
        &format!("/Type /XObject /Subtype /Form {entries}"),
        "0 0.4 1 rg -4 -4 18 14 re f 2 w 1 0 0 RG 6 6 m 40 30 l S",
    )
    .into_bytes()
}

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
    let icc = super::super::super::own_colour_mirror_tests::constant_cmyk_icc();
    let mut profile = format!("<< /N 4 /Length {} >>\nstream\n", icc.len()).into_bytes();
    profile.extend_from_slice(&icc);
    profile.extend_from_slice(b"\nendstream");
    let bodies: Vec<Vec<u8>> = vec![
        catalog.as_bytes().to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {SIZE} {SIZE}] /Contents 4 0 R \
             /Resources << /ExtGState << /GS << {ext_g_state} >> >> /ColorSpace << {color_spaces} >> \
             /XObject << /Im 8 0 R /St 9 0 R /Fm 12 0 R /Turned 13 0 R /Unboxed 14 0 R >> \
             /Shading << /Sh 10 0 R >> /Pattern << /P 11 0 R >> \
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
        ordinary_form("/BBox [0 0 20 16]"),
        ordinary_form("/BBox [0 0 20 16] /Matrix [0.8 0.6 -0.6 0.8 9 -3]"),
        ordinary_form("/BBox [0 0 0 0]"),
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

fn same_planes(narrowed: &PaintRender, full: &PaintRender) -> bool {
    narrowed.rgba == full.rgba && narrowed.cmyk == full.cmyk && narrowed.spots == full.spots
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
fn a_soft_masked_paint_keeps_only_its_rectangle_of_the_process_plane_for_a_write_to_it() {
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
    assert_eq!(process.byte_len(), 8 * 4 * 4);
}

/// Text shows placed upright, skewed, off the raster edge and as a kerned array.
fn text_placements() -> [&'static str; 4] {
    [
        "BT /F1 11 Tf 9.3 30.6 Td (Ag) Tj ET",
        "BT /F1 9 Tf 1 0.4 -0.5 1 30 20 Tm (Wj) Tj ET",
        "BT /F1 16 Tf 55 -3 Td (Qy) Tj ET",
        "BT /F1 10 Tf 12 44 Td [(f) -900 (T)] TJ ET",
    ]
}

#[test]
fn soft_masked_text_matches_the_whole_page_snapshot() {
    // Modes 1 and 2 stroke with a wide line, which reaches past the glyph outlines.
    for mode in [0, 1, 2] {
        for blend in ["Normal", "Multiply"] {
            for shown in text_placements() {
                let content = format!("/GS gs 0 0.4 1 rg 1 0 0 RG 5 w 1 M {mode} Tr {shown}");
                let doc = paint_document(&content, &format!("{SOFT_MASK_SM} /BM /{blend}"), "", false);
                assert_every_paint_snapshot_is_narrowed(&doc, &format!("soft-masked text {blend} {content}"));
            }
        }
    }
}

#[test]
fn soft_masked_pattern_text_matches_the_whole_page_snapshot() {
    for shown in text_placements() {
        let content = format!("/GS gs /Pattern cs /P scn {shown}");
        let doc = paint_document(&content, SOFT_MASK_SM, "", false);
        assert_every_paint_snapshot_is_narrowed(&doc, &format!("pattern text {shown}"));
    }
}

#[test]
fn one_sided_staged_text_matches_the_whole_page_snapshot() {
    // Fill-only and stroke-only text under overprint or compose-first is painted as one run.
    for (mode, colour) in [(0, "1 0 0 0 k"), (1, "0 0 1 0 K")] {
        for ext in [OVERPRINT, "/ca 0.5 /CA 0.5"] {
            for shown in text_placements() {
                let content = format!("0 1 0 0 k 10 10 20 20 re f /GS gs {colour} 1.5 w {mode} Tr {shown}");
                let doc = paint_document(&content, ext, "", true);
                let (narrowed, full) = render_paint_both(&doc);
                let (narrowed_bytes, full_bytes) = (narrowed.snapshot_bytes, full.snapshot_bytes);
                assert!(
                    same_planes(&narrowed, &full),
                    "Tr {mode} {ext} {shown}: rendered bytes differ"
                );
                // The fill before `gs` takes its own snapshot and the text at least two, so one
                // whole-page text snapshot would pass half of the control's total. ~keep
                assert!(
                    narrowed_bytes * 2 < full_bytes,
                    "Tr {mode} {ext} {shown}: {narrowed_bytes} of {full_bytes} bytes"
                );
            }
        }
    }
}

#[test]
fn soft_masked_ordinary_forms_match_the_whole_page_snapshot() {
    let cases = [
        "q 1 0 0 1 11 13 cm /Fm Do Q",
        "q 1.7 0.5 -0.4 1.2 20 9 cm /Fm Do Q",
        "q 1 0 0 1 54 -6 cm /Fm Do Q",
        "q 1 0 0 1 24 20 cm /Turned Do Q",
        "q 8 9 30 25 re W n /Fm Do Q",
        "q 8 9 30 25 re W n /Unboxed Do Q",
    ];
    for blend in ["Normal", "Multiply", "Hue"] {
        for case in cases {
            let content = format!("/GS gs {case}");
            let doc = paint_document(&content, &format!("{SOFT_MASK_SM} /BM /{blend}"), "", false);
            // The `Do` is the only snapshot of the page, which holds only the pixels around the box. ~keep
            let bytes = assert_narrowed_matches_full(&doc, &format!("soft-masked form {blend} {case}"));
            assert!((1..FULL_BYTES / 2).contains(&bytes), "{blend} {case}: {bytes} bytes");
        }
    }
}

#[test]
fn soft_masked_form_snapshot_stays_inside_the_clip() {
    let content = "/GS gs q 10 10 4 4 re W n 1 0 0 1 8 8 cm /Fm Do Q";
    let doc = paint_document(content, SOFT_MASK_SM, "", false);
    let bytes = assert_narrowed_matches_full(&doc, "clipped form");
    assert!(
        (1..=6 * 6 * 4).contains(&bytes),
        "the clip bounds the snapshot, not the box: {bytes} bytes"
    );
}

#[path = "form_snapshot_tests.rs"]
mod forms;

/// A page with a spot ink and process paint under a soft mask whose form 6 is missing.
#[test]
fn a_failed_soft_mask_restores_the_spot_and_process_planes() {
    let control = paint_document(
        "0.2 0.4 0.6 0.8 k 0 0 64 32 re f /Spot cs 0.4 scn 0 32 64 32 re f",
        OVERPRINT,
        SEPARATION,
        true,
    );
    let failed = paint_document(
        "0.2 0.4 0.6 0.8 k 0 0 64 32 re f /Spot cs 0.4 scn 0 32 64 32 re f \
         /GS gs /Spot cs 0.8 scn 0 32 64 32 re f \
         /GS gs q 64 0 0 64 0 0 cm /Im Do Q",
        "/SMask << /Type /Mask /S /Alpha /G 999 0 R >> /ca 0.7",
        SEPARATION,
        true,
    );
    let render = |doc: &PdfDocument| {
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        renderer.force_cmyk_sidecar = true;
        let image = renderer.render_page(doc, 0).expect("synthetic page renders");
        let sidecar = renderer.cmyk_sidecar.as_ref().expect("the sidecar is forced on");
        (image.data, sidecar.cmyk().to_vec(), sidecar.spot_state().to_vec())
    };
    let (rgba, cmyk, spots) = render(&control);
    assert!(cmyk.iter().any(|&byte| byte != 0), "the control paints a process plane");
    assert!(spots.iter().any(|&byte| byte != 0), "the control paints a spot plane");
    let (failed_rgba, failed_cmyk, failed_spots) = render(&failed);
    assert_eq!(failed_rgba, rgba, "a failed soft mask keeps the pixmap pre-paint");
    assert_eq!(failed_cmyk, cmyk, "a failed soft mask restores the process plane");
    assert_eq!(failed_spots, spots, "a failed soft mask restores the spot planes");
}

/// A page whose isolated soft-masked group paints process and spot colour over a painted page.
fn soft_masked_group_sidecar_document(mask: &str, with_group: bool) -> PdfDocument {
    let separation = "/Spot [/Separation /Spot /DeviceCMYK << /FunctionType 2 /Domain [0 1] \
                      /C0 [0 0 0 0] /C1 [0 1 1 0] /N 1 >>]";
    let page = if with_group {
        "0.2 0.4 0.6 0.8 k 0 0 64 64 re f /Spot cs 0.4 scn 0 0 64 64 re f /GS gs /Grp Do"
    } else {
        "0.2 0.4 0.6 0.8 k 0 0 64 64 re f /Spot cs 0.4 scn 0 0 64 64 re f"
    };
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 64] /Contents 4 0 R \
             /Resources << /XObject << /Grp 5 0 R >> \
             /ExtGState << /GS << /SMask << /Type /Mask /S /Luminosity /G 6 0 R >> >> >> \
             /ColorSpace << {separation} >> >> >>"
        ),
        stream("", page),
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 64 64] /Group << /S /Transparency /I true >> \
                 /Resources << /ColorSpace << {separation} >> >>"
            ),
            "0.9 0.1 0.2 0.3 k 20 20 6 12 re f /Spot cs 0.8 scn 26 20 6 12 re f",
        ),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 64 64] /Group << /S /Transparency /CS /DeviceGray >>",
            mask,
        ),
    ];
    document_from_objects(&objects)
}

#[test]
fn a_soft_masked_group_keeps_the_parent_planes_outside_its_paint() {
    let render = |doc: &PdfDocument| {
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        renderer.force_cmyk_sidecar = true;
        renderer.render_page(doc, 0).expect("synthetic page renders");
        let sidecar = renderer.cmyk_sidecar.as_ref().expect("the sidecar is forced on");
        (sidecar.cmyk().to_vec(), sidecar.spot_state().to_vec())
    };
    let control = render(&soft_masked_group_sidecar_document("0.5 g 0 0 64 64 re f", false));
    let identity = render(&soft_masked_group_sidecar_document("1 g 0 0 64 64 re f", true));
    let masked = render(&soft_masked_group_sidecar_document("0.5 g 0 0 64 64 re f", true));
    let pixels = 64 * 64;
    let changed: Vec<usize> = (0..pixels)
        .filter(|&pixel| {
            identity.0[pixel * 4..pixel * 4 + 4] != control.0[pixel * 4..pixel * 4 + 4]
                || identity.1[pixel] != control.1[pixel]
        })
        .collect();
    assert!(!changed.is_empty(), "the group paints process and spot colour");
    for pixel in 0..pixels {
        if !changed.contains(&pixel) {
            assert_eq!(
                masked.0[pixel * 4..pixel * 4 + 4],
                control.0[pixel * 4..pixel * 4 + 4],
                "pixel {pixel}: the process plane outside the group must equal its pre-group bytes"
            );
            assert_eq!(
                masked.1[pixel], control.1[pixel],
                "pixel {pixel}: the spot planes outside the group must equal their pre-group bytes"
            );
        }
    }
    assert!(
        changed
            .iter()
            .any(|&pixel| masked.0[pixel * 4..pixel * 4 + 4] != identity.0[pixel * 4..pixel * 4 + 4]),
        "the soft mask must attenuate the group's process paint"
    );
    assert!(
        changed.iter().any(|&pixel| masked.1[pixel] != identity.1[pixel]),
        "the soft mask must attenuate the group's spot paint"
    );
}

#[test]
fn a_region_snapshot_reserves_only_its_rectangle() {
    let source = vec![0u8; 64 * 64 * 4];
    let rect = PixelRect {
        left: 3,
        top: 5,
        right: 7,
        bottom: 9,
    };
    let snapshot = RgbaSnapshot::of(&source, (64, 64), Some(rect));
    assert_eq!(snapshot.byte_len(), 4 * 4 * 4);
    assert!(
        snapshot.capacity() <= snapshot.byte_len() * 4,
        "a {}-pixel snapshot reserved {} bytes for a {} byte rectangle",
        rect.area(),
        snapshot.capacity(),
        snapshot.byte_len()
    );
}

/// A page with a process and spot painted backdrop and form `/Grp` under `/GS`, whose
/// resources carry the spot ink `SEPARATION`.
fn sidecar_group_document(
    group: &str,
    ext_g_state: &str,
    bbox: &str,
    form_content: &str,
    page_content: &str,
) -> PdfDocument {
    let mask = format!(
        "0.8 g 0 0 {} {SIZE} re f 0.3 g {} 0 {} {SIZE} re f",
        SIZE / 2,
        SIZE / 2,
        SIZE / 2
    );
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {SIZE} {SIZE}] /Contents 4 0 R \
             /Resources << /XObject << /Grp 5 0 R >> /ExtGState << /GS << {ext_g_state} >> >> \
             /ColorSpace << {SEPARATION} >> >> >>"
        ),
        stream("", page_content),
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox {bbox} /Group << /S /Transparency {group} >> \
                 /Resources << /ExtGState << /GS << {ext_g_state} /Half << /ca 0.5 >> >> >> \
                 /ColorSpace << {SEPARATION} >> >>"
            ),
            form_content,
        ),
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 {SIZE} {SIZE}] \
                 /Group << /S /Transparency /CS /DeviceGray >>"
            ),
            &mask,
        ),
    ];
    document_from_objects(&objects)
}

struct GroupRender {
    pixels: Vec<u8>,
    process_plane: Vec<u8>,
    spot_plane: Vec<u8>,
    allocated_bytes: usize,
}

/// The rendered pixels and both sidecar planes, with the narrowed and whole-page group snapshots,
/// and the sidecar snapshot bytes each run allocated.
fn render_sidecar_both(doc: &PdfDocument) -> [GroupRender; 2] {
    let render = |full: bool| {
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        renderer.force_cmyk_sidecar = true;
        renderer.full_group_snapshots = full;
        let image = renderer.render_page(doc, 0).expect("synthetic page renders");
        let sidecar = renderer.cmyk_sidecar.as_ref().expect("the page declares a sidecar");
        GroupRender {
            pixels: image.data,
            process_plane: sidecar.cmyk().to_vec(),
            spot_plane: sidecar.spot_state().to_vec(),
            allocated_bytes: renderer.sidecar_snapshot_bytes.load(Ordering::Relaxed),
        }
    };
    [render(false), render(true)]
}

#[test]
fn a_sidecar_group_snapshot_copies_only_its_rectangle_of_each_plane() {
    let mut renderer = renderer_with_spot_sidecar();
    let rect = PixelRect {
        left: 3,
        top: 5,
        right: 11,
        bottom: 9,
    };
    let before_sidecar = renderer.sidecar_snapshot_bytes.load(Ordering::Relaxed);
    let snapshot = super::super::super::group_compositing::GroupSidecar::capture(&renderer, Some(rect))
        .expect("the renderer has a sidecar");
    assert_eq!(
        renderer.sidecar_snapshot_bytes.load(Ordering::Relaxed) - before_sidecar,
        8 * 4 * 4 + 8 * 4 * 2
    );
    let (spots, cmyk) = snapshot.into_snapshots();
    assert_eq!(cmyk.byte_len(), 8 * 4 * 4);
    assert_eq!(spots.byte_len(), 8 * 4 * 2);

    renderer.full_group_snapshots = true;
    let before_full = renderer.sidecar_snapshot_bytes.load(Ordering::Relaxed);
    let snapshot = super::super::super::group_compositing::GroupSidecar::capture(&renderer, Some(rect))
        .expect("the renderer has a sidecar");
    assert_eq!(
        renderer.sidecar_snapshot_bytes.load(Ordering::Relaxed) - before_full,
        SIZE as usize * SIZE as usize * 4 + SIZE as usize * SIZE as usize * 2
    );
    let (spots, cmyk) = snapshot.into_snapshots();
    assert_eq!(cmyk.byte_len(), SIZE as usize * SIZE as usize * 4);
    assert_eq!(spots.byte_len(), SIZE as usize * SIZE as usize * 2);
}

#[test]
fn sidecar_groups_render_the_same_planes_as_whole_page_snapshots() {
    let ext_g_states = [
        "",
        "/BM /Multiply",
        "/SMask << /Type /Mask /S /Luminosity /G 6 0 R >>",
        "/SMask << /Type /Mask /S /Luminosity /G 6 0 R >> /BM /Multiply",
    ];
    let clips = ["", "q 12 12 30 30 re W n ", "q 8 8 36 28 re W n "];
    let form_content = "0.9 0.1 0.2 0.3 k 20.3 18.6 12 10 re f \
                        /Spot cs 0.8 scn 26 20 6 12 re f \
                        3 w 0 0 1 0 K 16 15 m 40 39 l S";
    let page_prefix = "0.2 0.4 0.6 0.8 k 0 0 64 64 re f /Spot cs 0.4 scn 0 0 64 64 re f ";
    for group in ["/I true", "/I false", "/I true /K true", "/I false /K true"] {
        for ext in ext_g_states {
            for clip in clips {
                let page_content = format!(
                    "{page_prefix}{clip}/GS gs /Grp Do{}",
                    if clip.is_empty() { "" } else { " Q" }
                );
                let doc = sidecar_group_document(group, ext, "[8 8 36 28]", form_content, &page_content);
                let [narrowed, full] = render_sidecar_both(&doc);
                let case = format!("group {group} ext {ext} clip {clip}");
                assert_eq!(narrowed.pixels, full.pixels, "{case}: rendered pixels differ");
                assert_eq!(
                    narrowed.process_plane, full.process_plane,
                    "{case}: process planes differ"
                );
                assert_eq!(narrowed.spot_plane, full.spot_plane, "{case}: spot planes differ");
                assert!(
                    narrowed.allocated_bytes > 0 && narrowed.allocated_bytes < full.allocated_bytes,
                    "{case}: sidecar snapshots must stay bounded ({} of {} bytes)",
                    narrowed.allocated_bytes,
                    full.allocated_bytes
                );
            }
        }
    }
}

#[test]
fn a_soft_masked_inline_image_stencil_keeps_the_whole_process_plane() {
    let doc = paint_document_with_mask(
        "/GS gs 0 0 0 1 k q 64 0 0 64 0 0 cm \
         BI /IM true /W 8 /H 8 /BPC 1 /F /AHx ID 0000000000000000> EI Q",
        "/SMask << /Type /Mask /S /Luminosity /G 6 0 R >> /ca 0.7",
        "",
        false,
        "0 g 0 0 64 64 re f",
    );
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    renderer.force_cmyk_sidecar = true;
    renderer.render_page(&doc, 0).expect("synthetic page renders");
    let sidecar = renderer.cmyk_sidecar.as_ref().expect("the sidecar is forced on");
    assert!(
        sidecar.cmyk().iter().all(|&byte| byte == 0),
        "a zero-value soft mask must return the stencil's process write to its pre-paint plane"
    );
}

/// The rendered pixels, both sidecar planes and the group canvas bytes with narrowed and
/// whole-page group snapshots.
fn render_group_both(doc: &PdfDocument) -> [GroupRender; 2] {
    let render = |full: bool| {
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        renderer.force_cmyk_sidecar = true;
        renderer.full_group_snapshots = full;
        let image = renderer.render_page(doc, 0).expect("synthetic page renders");
        let sidecar = renderer.cmyk_sidecar.as_ref().expect("the page declares a sidecar");
        GroupRender {
            pixels: image.data,
            process_plane: sidecar.cmyk().to_vec(),
            spot_plane: sidecar.spot_state().to_vec(),
            allocated_bytes: renderer.group_canvas_bytes.load(Ordering::Relaxed),
        }
    };
    [render(false), render(true)]
}

#[test]
fn a_group_canvas_holds_only_the_pixels_its_bbox_and_clip_can_reach() {
    let content = "0 0.4 1 rg 20.3 20.7 12 10 re f /Half gs 1 0 0 rg 24.5 22.5 10 8 re f";
    for (group, ext, case) in [
        ("/I true", "/ca 1", "isolated"),
        ("/I false", "/ca 1", "nonisolated"),
        ("/I true /K true", "/ca 1", "knockout isolated"),
        ("/I false /K true", "/ca 1", "knockout nonisolated"),
        ("/I false", "/BM /Multiply", "blended recovery"),
        ("/I true", "/BM /Hue", "hued isolated"),
        ("/I false", "/BM /Hue", "hued blended recovery"),
        (
            "/I true",
            "/SMask << /Type /Mask /S /Luminosity /G 6 0 R >> /ca 0.7",
            "soft masked",
        ),
    ] {
        let doc = group_document(ext, group, "[18 18 34 34]", content);
        let [narrowed, full] = render_group_both(&doc);
        assert_eq!(narrowed.pixels, full.pixels, "{case}: rendered pixels differ");
        assert_eq!(
            narrowed.process_plane, full.process_plane,
            "{case}: process planes differ"
        );
        assert_eq!(narrowed.spot_plane, full.spot_plane, "{case}: spot planes differ");
        assert!(
            full.allocated_bytes >= FULL_BYTES,
            "{case}: control canvases cover at least the page"
        );
        assert!(
            narrowed.allocated_bytes > 0 && narrowed.allocated_bytes < full.allocated_bytes,
            "{case}: group canvases took {} of {} bytes",
            narrowed.allocated_bytes,
            full.allocated_bytes
        );
    }
}

#[test]
fn a_cropped_group_shape_merges_at_its_offset_in_a_knockout_page() {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {SIZE} {SIZE}] /Contents 4 0 R \
             /Group << /S /Transparency /K true >> /Resources << /XObject << /Grp 5 0 R >> >> >>"
        ),
        stream("", "0 0 1 rg 0 0 64 64 re f /Grp Do"),
        stream(
            "/Type /XObject /Subtype /Form /BBox [18 18 34 34] \
             /Group << /S /Transparency /I true >>",
            "1 0 0 rg 24 24 10 10 re f",
        ),
    ];
    let doc = document_from_objects(&objects);
    let [narrowed, full] = render_group_both(&doc);
    assert_eq!(
        narrowed.pixels, full.pixels,
        "the nested group's shape must merge at its offset"
    );
    assert_eq!(narrowed.process_plane, full.process_plane, "process planes differ");
    assert_eq!(narrowed.spot_plane, full.spot_plane, "spot planes differ");
    assert!(full.allocated_bytes >= FULL_BYTES);
    assert!(
        narrowed.allocated_bytes > 0 && narrowed.allocated_bytes < full.allocated_bytes,
        "group canvases took {} of {} bytes",
        narrowed.allocated_bytes,
        full.allocated_bytes
    );
}

#[test]
fn nested_cropped_groups_match_whole_page_canvases() {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {SIZE} {SIZE}] /Contents 4 0 R \
             /Resources << /XObject << /Outer 5 0 R >> /ColorSpace << {SEPARATION} >> >> >>"
        ),
        stream(
            "",
            "0.2 0.4 0.6 0.8 k 0 0 64 64 re f /Spot cs 0.4 scn 0 0 64 64 re f /Outer Do",
        ),
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [8 8 56 56] /Group << /S /Transparency /I true >> \
                 /Resources << /XObject << /Inner 6 0 R >> /ExtGState << /Half << /ca 0.5 >> /Mul << /BM /Multiply /ca 0.8 >> >> \
                 /ColorSpace << {SEPARATION} >> >>"
            ),
            "0.9 0.1 0.2 0.3 k 12 12 30 30 re f /Spot cs 0.8 scn 14 14 10 10 re f /Half gs /Mul gs /Inner Do",
        ),
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [20 20 40 40] /Group << /S /Transparency /I false /K true >> \
                 /Resources << /ColorSpace << {SEPARATION} >> >>"
            ),
            "1 0 0 0 k 24 24 12 12 re f /Spot cs 0.6 scn 26 26 6 6 re f",
        ),
    ];
    let doc = document_from_objects(&objects);
    let [narrowed, full] = render_group_both(&doc);
    assert_eq!(narrowed.pixels, full.pixels, "nested groups render the same pixels");
    assert_eq!(
        narrowed.process_plane, full.process_plane,
        "nested groups render the same process planes"
    );
    assert_eq!(
        narrowed.spot_plane, full.spot_plane,
        "nested groups render the same spot planes"
    );
    assert!(
        full.allocated_bytes >= 2 * FULL_BYTES,
        "both group canvases are controls"
    );
    assert!(
        narrowed.allocated_bytes > 0 && narrowed.allocated_bytes < full.allocated_bytes,
        "nested group canvases took {} of {} bytes",
        narrowed.allocated_bytes,
        full.allocated_bytes
    );
}
