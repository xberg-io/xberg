use super::*;
use crate::object::Object;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tracing::Level;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt as _;

#[derive(Clone, Debug)]
struct CapturedEvent {
    level: Level,
    target: String,
    fields: BTreeMap<String, String>,
}

#[derive(Clone, Default)]
struct EventCapture(Arc<Mutex<Vec<CapturedEvent>>>);

impl<S: tracing::Subscriber> Layer<S> for EventCapture {
    fn on_event(&self, event: &tracing::Event<'_>, _context: tracing_subscriber::layer::Context<'_, S>) {
        let mut fields = FieldCapture::default();
        event.record(&mut fields);
        self.0.lock().unwrap().push(CapturedEvent {
            level: *event.metadata().level(),
            target: event.metadata().target().to_string(),
            fields: fields.0,
        });
    }
}

#[derive(Default)]
struct FieldCapture(BTreeMap<String, String>);

impl tracing::field::Visit for FieldCapture {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_string(), format!("{value:?}"));
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.0.insert(field.name().to_string(), value.to_string());
    }

    fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
        self.0.insert(field.name().to_string(), value.to_string());
    }
}

fn capture_events(operation: impl FnOnce()) -> Vec<CapturedEvent> {
    let capture = EventCapture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());
    tracing::subscriber::with_default(subscriber, operation);
    capture.0.lock().unwrap().clone()
}

fn pdf_doc_with_extra_object(extra: Option<&[u8]>) -> PdfDocument {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let mut append = |number: usize, body: &[u8]| {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{number} 0 obj\n").as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    };
    append(1, b"<< /Type /Catalog /Pages 2 0 R >>");
    append(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    append(3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>");
    if let Some(body) = extra {
        append(4, body);
    }
    let xref = pdf.len();
    let object_count = offsets.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {object_count}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size {object_count} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    PdfDocument::from_bytes(pdf).expect("open minimal PDF")
}

pub(super) fn minimal_pdf_doc() -> PdfDocument {
    pdf_doc_with_extra_object(None)
}

#[test]
fn renderer_recovery_warnings_exclude_untrusted_names_and_errors() {
    const SECRET_NAME: &str = "CONFIDENTIAL_SHADING_d1a2";
    const SECRET_ERROR: &str = "CONFIDENTIAL_CCITT_8b4f";
    let doc = minimal_pdf_doc();
    let renderer = PageRenderer::new(RenderOptions::default());
    let mut pixmap = Pixmap::new(1, 1).unwrap();
    let graphics_state = GraphicsState::new();
    let missing_resources = Object::Dictionary(HashMap::new());
    let unsupported_resources = Object::Dictionary(HashMap::from([(
        "Shading".to_string(),
        Object::Dictionary(HashMap::from([(
            SECRET_NAME.to_string(),
            Object::Dictionary(HashMap::from([("ShadingType".to_string(), Object::Integer(99))])),
        )])),
    )]));

    let events = capture_events(|| {
        renderer
            .render_shading(
                &mut pixmap,
                SECRET_NAME,
                &missing_resources,
                ShadingPaint {
                    transform: Transform::identity(),
                    gs: &graphics_state,
                    doc: &doc,
                    clip: None,
                },
            )
            .unwrap();
        renderer
            .render_shading(
                &mut pixmap,
                SECRET_NAME,
                &unsupported_resources,
                ShadingPaint {
                    transform: Transform::identity(),
                    gs: &graphics_state,
                    doc: &doc,
                    clip: None,
                },
            )
            .unwrap();
        trace_ccitt_mask_decode_failure(&Error::Decode(SECRET_ERROR.to_string()));
    });

    let warnings: Vec<_> = events
        .iter()
        .filter(|event| event.level == Level::WARN && event.target == crate::LOG_TARGET_ROOT)
        .collect();
    assert_eq!(
        warnings.len(),
        3,
        "expected exact renderer recovery events: {events:#?}"
    );
    assert_eq!(
        warnings[0].fields.get("operation").map(String::as_str),
        Some("render_shading")
    );
    assert_eq!(
        warnings[0].fields.get("error_code").map(String::as_str),
        Some("missing_resource")
    );
    assert_eq!(
        warnings[1].fields.get("operation").map(String::as_str),
        Some("render_shading")
    );
    assert_eq!(
        warnings[1].fields.get("error_code").map(String::as_str),
        Some("unsupported_shading_type")
    );
    assert_eq!(warnings[1].fields.get("shading_type").map(String::as_str), Some("99"));
    assert_eq!(
        warnings[2].fields.get("operation").map(String::as_str),
        Some("decode_ccitt_image_mask")
    );
    assert_eq!(
        warnings[2].fields.get("error_code").map(String::as_str),
        Some("decode_error")
    );
    let rendered = format!("{events:?}");
    assert!(!rendered.contains(SECRET_NAME));
    assert!(!rendered.contains(SECRET_ERROR));
}

fn image_mask_dict(width: i64, height: i64) -> HashMap<String, Object> {
    HashMap::from([
        ("Width".to_string(), Object::Integer(width)),
        ("Height".to_string(), Object::Integer(height)),
    ])
}

fn ccitt_mask_dict(width: i64, height: i64, columns: i64, rows: i64) -> HashMap<String, Object> {
    let mut dict = image_mask_dict(width, height);
    dict.insert("Filter".to_string(), Object::Name("CCITTFaxDecode".to_string()));
    dict.insert(
        "DecodeParms".to_string(),
        Object::Dictionary(HashMap::from([
            ("K".to_string(), Object::Integer(-1)),
            ("Columns".to_string(), Object::Integer(columns)),
            ("Rows".to_string(), Object::Integer(rows)),
        ])),
    );
    dict
}

/// A JBIG2 `/ImageMask` must be routed to the JBIG2 decoder rather than treated as
/// packed 1-bit rows. Scanners emitting Mixed Raster Content put ALL page text in
/// these masks, and the compressed bitstream is an order of magnitude smaller than
/// the bitmap it expands to -- so the un-decoded path always failed the stencil
/// length check with "ImageMask stream too short", the error was swallowed as a
/// warning, and the page rendered as its blank background. A 16-page scanned
/// ordinance produced 123 such warnings and OCR'd to 174 characters instead of
/// ~12,000.
#[test]
fn image_mask_is_jbig2_detects_the_codec_as_a_bare_name_and_as_the_final_array_filter() {
    let bare = HashMap::from([("Filter".to_string(), Object::Name("JBIG2Decode".to_string()))]);
    assert!(PageRenderer::image_mask_is_jbig2(&bare));

    let array = HashMap::from([(
        "Filter".to_string(),
        Object::Array(vec![
            Object::Name("FlateDecode".to_string()),
            Object::Name("JBIG2Decode".to_string()),
        ]),
    )]);
    assert!(PageRenderer::image_mask_is_jbig2(&array));
}

/// The codec must be LAST: a filter applied after it would operate on decoded pixels,
/// not the bitstream, so decoding here would be wrong. Mirrors the CCITT rule.
#[test]
fn image_mask_is_jbig2_rejects_non_final_and_unrelated_filters() {
    let not_final = HashMap::from([(
        "Filter".to_string(),
        Object::Array(vec![
            Object::Name("JBIG2Decode".to_string()),
            Object::Name("FlateDecode".to_string()),
        ]),
    )]);
    assert!(!PageRenderer::image_mask_is_jbig2(&not_final));

    let ccitt = HashMap::from([("Filter".to_string(), Object::Name("CCITTFaxDecode".to_string()))]);
    assert!(!PageRenderer::image_mask_is_jbig2(&ccitt));

    assert!(!PageRenderer::image_mask_is_jbig2(&HashMap::new()));
}

#[test]
fn image_mask_layout_rejects_non_positive_dimensions_before_allocation() {
    let doc = minimal_pdf_doc();
    let negative = PageRenderer::image_mask_layout(&image_mask_dict(-1, 1), &doc);
    assert!(matches!(negative, Err(Error::Image(message)) if message.contains("positive")));

    let zero = PageRenderer::image_mask_layout(&image_mask_dict(1, 0), &doc);
    assert!(matches!(zero, Err(Error::Image(message)) if message.contains("positive")));
}

#[test]
fn image_mask_layout_accepts_large_valid_dimensions_without_allocating() {
    let doc = minimal_pdf_doc();
    let layout = PageRenderer::image_mask_layout(&image_mask_dict(5_000, 4_000), &doc).expect("valid layout");
    assert_eq!(layout, (5_000, 4_000, 625, 2_500_000, 80_000_000));
}

/// GH#1444 residual: `/Height` (or `/Width`) written as an indirect reference
/// (ISO 32000-1 §7.3.10 permits this for any dict entry) must resolve the same
/// way the non-mask image path resolves it, instead of reading as "missing".
#[test]
fn image_mask_layout_resolves_an_indirect_height() {
    let doc = pdf_doc_with_extra_object(Some(b"600"));
    let mut dict = image_mask_dict(400, 1);
    dict.insert("Height".to_string(), Object::Reference(ObjectRef::new(4, 0)));

    let layout = PageRenderer::image_mask_layout(&dict, &doc).expect("indirect /Height resolves");
    assert_eq!(layout, (400, 600, 50, 30_000, 960_000));
}

#[test]
fn ccitt_image_mask_rejects_width_beyond_decoder_limit() {
    let dict = ccitt_mask_dict(65_536, 1, 65_536, 1);
    let doc = minimal_pdf_doc();
    let result = PageRenderer::image_mask_ccitt_params(&dict, 65_536, 1, &doc);
    assert!(matches!(result, Err(Error::Image(message)) if message.contains("decoder limit")));
}

#[test]
fn ccitt_image_mask_uses_image_height_for_zero_rows() {
    let dict = ccitt_mask_dict(8, 3, 8, 0);
    let params = PageRenderer::image_mask_ccitt_params(&dict, 8, 3, &minimal_pdf_doc())
        .unwrap()
        .unwrap();
    assert_eq!(params.rows, Some(3));
}

#[test]
fn ccitt_image_mask_rejects_dimension_mismatches() {
    let columns = ccitt_mask_dict(8, 1, 7, 1);
    let doc = minimal_pdf_doc();
    let result = PageRenderer::image_mask_ccitt_params(&columns, 8, 1, &doc);
    assert!(matches!(result, Err(Error::Image(message)) if message.contains("/Columns 7")));

    let rows = ccitt_mask_dict(8, 1, 8, 2);
    let result = PageRenderer::image_mask_ccitt_params(&rows, 8, 1, &doc);
    assert!(matches!(result, Err(Error::Image(message)) if message.contains("/Rows 2")));
}

#[test]
fn ccitt_image_mask_rejects_invalid_k_and_accepts_all_negative_k_values() {
    let doc = minimal_pdf_doc();
    let mut invalid = ccitt_mask_dict(8, 1, 8, 1);
    let Some(Object::Dictionary(invalid_params)) = invalid.get_mut("DecodeParms") else {
        panic!("decode parameters must be a dictionary");
    };
    invalid_params.insert("K".to_string(), Object::Name("invalid".to_string()));
    let result = PageRenderer::image_mask_ccitt_params(&invalid, 8, 1, &doc);
    assert!(matches!(result, Err(Error::Image(message)) if message.contains("/K must be an integer")));

    let mut negative = ccitt_mask_dict(8, 1, 8, 1);
    let Some(Object::Dictionary(negative_params)) = negative.get_mut("DecodeParms") else {
        panic!("decode parameters must be a dictionary");
    };
    negative_params.insert("K".to_string(), Object::Integer(-2));
    let params = PageRenderer::image_mask_ccitt_params(&negative, 8, 1, &doc)
        .expect("valid parameters")
        .expect("CCITT parameters");
    assert!(params.is_group_4());
    assert_eq!(params.k, -2);
}

#[test]
fn ccitt_image_mask_rejects_dangling_and_wrong_type_decode_params_references() {
    let mut dangling = ccitt_mask_dict(8, 1, 8, 1);
    dangling.insert("DecodeParms".to_string(), Object::Reference(ObjectRef::new(99, 0)));
    let error = PageRenderer::image_mask_ccitt_params(&dangling, 8, 1, &minimal_pdf_doc())
        .expect_err("dangling reference must fail");
    assert!(
        matches!(&error, Error::Image(message) if message.contains("Unable to resolve")),
        "unexpected dangling-reference error: {error:?}"
    );

    let mut dangling_array = ccitt_mask_dict(8, 1, 8, 1);
    dangling_array.insert(
        "Filter".to_string(),
        Object::Array(vec![
            Object::Name("ASCIIHexDecode".to_string()),
            Object::Name("CCITTFaxDecode".to_string()),
        ]),
    );
    dangling_array.insert(
        "DecodeParms".to_string(),
        Object::Array(vec![Object::Null, Object::Reference(ObjectRef::new(99, 0))]),
    );
    let error = PageRenderer::image_mask_ccitt_params(&dangling_array, 8, 1, &minimal_pdf_doc())
        .expect_err("dangling array entry must fail");
    assert!(
        matches!(&error, Error::Image(message) if message.contains("array entry")),
        "unexpected dangling array-entry error: {error:?}"
    );

    let mut wrong_type = ccitt_mask_dict(8, 1, 8, 1);
    wrong_type.insert("DecodeParms".to_string(), Object::Reference(ObjectRef::new(4, 0)));
    let doc = pdf_doc_with_extra_object(Some(b"42"));
    let result = PageRenderer::image_mask_ccitt_params(&wrong_type, 8, 1, &doc);
    assert!(matches!(result, Err(Error::Image(message)) if message.contains("must be a dictionary")));
}

#[test]
fn ccitt_image_mask_rejects_non_final_filter() {
    let mut dict = ccitt_mask_dict(8, 1, 8, 1);
    dict.insert(
        "Filter".to_string(),
        Object::Array(vec![
            Object::Name("CCITTFaxDecode".to_string()),
            Object::Name("ASCIIHexDecode".to_string()),
        ]),
    );
    let result = PageRenderer::image_mask_ccitt_params(&dict, 8, 1, &minimal_pdf_doc());
    assert!(matches!(result, Err(Error::Image(message)) if message.contains("final")));
}

#[test]
fn test_color_key_mask_range_logic() {
    let ranges = [(10u32, 20u32), (100u32, 150u32)];

    assert!(color_key_pixel_masked(&[15, 120], &ranges));
    // Boundaries are inclusive. ~keep
    assert!(color_key_pixel_masked(&[10, 100], &ranges));
    assert!(color_key_pixel_masked(&[20, 150], &ranges));
    assert!(!color_key_pixel_masked(&[9, 120], &ranges));
    assert!(!color_key_pixel_masked(&[15, 151], &ranges));
    // Length mismatch never masks. ~keep
    assert!(!color_key_pixel_masked(&[15], &ranges));
    assert!(!color_key_pixel_masked(&[], &ranges));

    // RGB color-key: only pixels equal to the exact keyed colour drop out. ~keep
    let rgb = [(255u32, 255u32), (0, 0), (0, 0)]; // pure red is transparent ~keep
    assert!(color_key_pixel_masked(&[255, 0, 0], &rgb));
    assert!(!color_key_pixel_masked(&[254, 0, 0], &rgb));
    assert!(!color_key_pixel_masked(&[255, 1, 0], &rgb));
}

#[test]
fn test_parse_color_key_mask() {
    let arr = vec![
        Object::Integer(0),
        Object::Integer(10),
        Object::Integer(20),
        Object::Integer(30),
        Object::Integer(40),
        Object::Integer(50),
    ];
    assert_eq!(parse_color_key_mask(&arr, 3), Some(vec![(0, 10), (20, 30), (40, 50)]));

    assert_eq!(parse_color_key_mask(&arr, 2), None);
    assert_eq!(parse_color_key_mask(&arr, 0), None);
    let bad = vec![Object::Integer(30), Object::Integer(10)];
    assert_eq!(parse_color_key_mask(&bad, 1), None);
    let neg = vec![Object::Integer(-1), Object::Integer(10)];
    assert_eq!(parse_color_key_mask(&neg, 1), None);
    let non_int = vec![Object::Real(1.5), Object::Integer(10)];
    assert_eq!(parse_color_key_mask(&non_int, 1), None);
}

#[test]
fn tiling_pattern_axis_tile_range_covers_region() {
    // A 10-px cell anchored at device x=0, stepping every 10 px, must
    // cover the region [5, 45] with tiles i = 0..=4. ~keep
    let (lo, hi) = axis_tile_range(5.0, 45.0, 0.0, 10.0, 10.0);
    assert!(lo <= 0, "lo {lo} should include tile 0");
    assert!(hi >= 4, "hi {hi} should include tile 4");
    for i in 0..=4 {
        assert!(lo <= i && i <= hi, "tile {i} must be in [{lo},{hi}]");
    }
    assert!(hi < 100 && lo > -100);
}

#[test]
fn tiling_pattern_axis_tile_range_negative_step() {
    // A flipped pattern axis (negative device step) must still yield a
    // valid, region-covering range. ~keep
    let (lo, hi) = axis_tile_range(0.0, 30.0, 0.0, 10.0, -10.0);
    assert!(lo <= hi);
    assert!(lo <= -3 && hi >= 0, "range [{lo},{hi}] must cover i in [-3,0]");
}

#[test]
fn tiling_pattern_axis_tile_range_offset_anchor() {
    // Non-zero cell anchor: cell width 20, anchored at x=100, step 20,
    // region [130, 175] → tiles i=1,2,3 all included. ~keep
    let (lo, hi) = axis_tile_range(130.0, 175.0, 100.0, 20.0, 20.0);
    for i in 1..=3 {
        assert!(lo <= i && i <= hi, "tile {i} must be in [{lo},{hi}]");
    }
}

#[test]
fn test_cmyk_to_rgb_white() {
    let (r, g, b) = cmyk_to_rgb(0.0, 0.0, 0.0, 0.0);
    assert!((r - 1.0).abs() < 0.001);
    assert!((g - 1.0).abs() < 0.001);
    assert!((b - 1.0).abs() < 0.001);
}

#[test]
fn test_cmyk_to_rgb_black() {
    // Process inks (not additive): 100% K is the K ink #231F20, NOT #000000. ~keep
    let (r, g, b) = cmyk_to_rgb(0.0, 0.0, 0.0, 1.0);
    let q = |v: f32| (v * 255.0).round() as u8;
    assert_eq!([q(r), q(g), q(b)], [0x23, 0x1F, 0x20]);
}

#[test]
fn test_cmyk_to_rgb_pure_cyan() {
    // Process inks (not additive): 100% cyan is #00ADEF, NOT #00FFFF. ~keep
    let (r, g, b) = cmyk_to_rgb(1.0, 0.0, 0.0, 0.0);
    let q = |v: f32| (v * 255.0).round() as u8;
    assert_eq!([q(r), q(g), q(b)], [0x00, 0xAD, 0xEF]);
}

/// The crux of the ET application: the accumulated glyph silhouette is
/// converted to an alpha `Mask` and AND-ed into the current clip, so
/// subsequent content survives only where it falls inside BOTH the text
/// shape and the pre-existing clip. This exercises the exact
/// `Mask::from_pixmap(Alpha)` + `intersect_with_inherited` path the `ET`
/// arm runs, minus glyph shaping (which the coverage rasteriser handles).
#[test]
fn text_clip_intersects_glyph_silhouette_within_existing_clip() {
    use tiny_skia::{Color, FillRule, Mask, MaskType, Paint, PathBuilder, Pixmap, Rect, Transform};

    let w = 20u32;
    let h = 20u32;

    // Simulated accumulated text-clip silhouette: an opaque-black square
    // covering the page's centre (x,y in 5..15). This is what
    // `accumulate_text_clip_*` leaves in the scratch pixmap after a
    // mode-≥4 show. ~keep
    let mut scratch = Pixmap::new(w, h).unwrap();
    let mut paint = Paint::default();
    paint.set_color(Color::BLACK);
    paint.anti_alias = false;
    let sil = Rect::from_xywh(5.0, 5.0, 10.0, 10.0).unwrap();
    scratch.fill_rect(sil, &paint, Transform::identity(), None);

    let has_coverage = scratch.data().as_chunks::<4>().0.iter().any(|px| px[3] != 0);
    assert!(has_coverage, "painted silhouette must report coverage");

    let mut existing = Mask::new(w, h).unwrap();
    let mut pb = PathBuilder::new();
    pb.push_rect(Rect::from_xywh(0.0, 0.0, 20.0, 10.0).unwrap());
    existing.fill_path(&pb.finish().unwrap(), FillRule::Winding, false, Transform::identity());

    let text_mask = Mask::from_pixmap(scratch.as_ref(), MaskType::Alpha);
    let result = super::intersect_with_inherited(text_mask, Some(&existing));

    let at = |x: u32, y: u32| result.data()[(y * w + x) as usize];
    assert_eq!(at(7, 7), 255, "kept where text ∩ clip");
    assert_eq!(at(7, 12), 0, "clip must not be widened past its bound");
    assert_eq!(at(2, 2), 0, "content outside the glyph shape is clipped away");
    assert_eq!(at(18, 18), 0, "corner outside the glyph stays background");
}

/// An accumulator that saw only whitespace / outline-less glyphs is fully
/// transparent; the `ET` arm must treat that as degenerate and leave the
/// clip untouched rather than collapsing it to an empty region.
#[test]
fn text_clip_empty_accumulator_is_degenerate() {
    use tiny_skia::Pixmap;
    let scratch = Pixmap::new(16, 16).unwrap(); // fresh -> fully transparent ~keep
    let has_coverage = scratch.data().as_chunks::<4>().0.iter().any(|px| px[3] != 0);
    assert!(!has_coverage, "empty accumulator must be treated as no clip change");
}

/// The coverage graphics state used to rasterise the clip silhouette must
/// force fill mode 0 (so clip-only mode-7 / invisible mode-3 glyphs still
/// rasterise their outline — the text rasteriser paints those modes with
/// transparent paint, which would otherwise yield an empty silhouette and
/// silently drop the clip) while forcing opaque paint (so alpha == coverage).
#[test]
fn coverage_gs_forces_fill_mode_for_clip_silhouette() {
    use crate::content::graphics_state::GraphicsState;
    for visible_mode in [3u8, 4, 5, 6, 7] {
        let mut gs = GraphicsState::default();
        gs.render_mode = visible_mode;
        gs.fill_alpha = 0.3;
        let cov = super::PageRenderer::coverage_only_gs(&gs);
        assert_eq!(
            cov.render_mode, 0,
            "coverage must fill regardless of visible mode {visible_mode}"
        );
        assert_eq!(cov.fill_alpha, 1.0, "coverage must be opaque");
        assert!(cov.smask.is_none(), "coverage must strip SMask");
    }
}

// ---------------------------------------------------------------------
// Helper-level pins for the text-resolution splice.
//
// The text-side integration tests in
// `tests/test_render_resolution_pipeline_qa_wave*.rs` exercise the
// full renderer end-to-end, but two properties are not directly
// observable from there today:
//
//   * Stroke-side resolution. The text rasteriser does not currently
//     paint stroked glyphs, so the spliced stroke colour never reaches
//     the pixmap. We probe it here by inspecting the
//     `GraphicsState` the helper returns.
//
//   * Helper-returns-`None` on the no-op-splice path. The
//     integration test asserts the rendered output is unchanged when
//     the resolved RGBA equals the GS field already set, which holds
//     whether the helper returns `None` or `Some(clone)`. We probe
//     the return value directly here.
//
// Both probes call `pipeline_resolve_text_colors` directly. The
// wider integration coverage stays untouched.
// --------------------------------------------------------------------- ~keep

use crate::content::graphics_state::GraphicsState;
use crate::rendering::resolution::test_support::fixture_doc;
use std::collections::HashMap;

fn type4_magenta_separation_space() -> Object {
    // `{ 0.0 exch 0.0 0.0 }` — at full tint this yields CMYK(0,1,0,0),
    // which the colour resolver converts to RGB ≈ (1, 0, 1) (magenta).
    // Same shape as the colour-stage and pipeline regression tests. ~keep
    let program = b"{ 0.0 exch 0.0 0.0 }";
    let mut func_dict: HashMap<String, Object> = HashMap::new();
    func_dict.insert("FunctionType".into(), Object::Integer(4));
    func_dict.insert(
        "Domain".into(),
        Object::Array(vec![Object::Integer(0), Object::Integer(1)]),
    );
    func_dict.insert(
        "Range".into(),
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(1),
            Object::Integer(0),
            Object::Integer(1),
            Object::Integer(0),
            Object::Integer(1),
            Object::Integer(0),
            Object::Integer(1),
        ]),
    );
    let func_obj = Object::Stream {
        dict: func_dict,
        data: program.to_vec().into(),
    };
    Object::Array(vec![
        Object::Name("Separation".into()),
        Object::Name("MagentaSpot".into()),
        Object::Name("DeviceCMYK".into()),
        func_obj,
    ])
}

#[test]
fn pipeline_resolve_text_colors_strokes_magenta_under_tr1() {
    // T-1 stroke-side resolution probe.
    //
    // Construct a `PageRenderer` with a Separation/DeviceCMYK/Type-4
    // colour space attached to the stroke side. Under Tr=1 the
    // helper must resolve the stroke side through the pipeline and
    // yield the Type-4-evaluated RGB on the `stroke` channel of the
    // returned `ResolvedColors`. The legacy `1.0 - tint = 0`
    // fallback would put black on the stroke channel; the pipeline
    // must produce magenta (R high, G low, B high). ~keep
    let mut renderer = PageRenderer::new(RenderOptions::default());
    renderer
        .color_spaces
        .insert("SpotMagenta".to_string(), type4_magenta_separation_space());

    let mut gs = GraphicsState::new();
    gs.render_mode = 1; // Stroke-only text. ~keep
    gs.stroke_color_space = "SpotMagenta".to_string();
    gs.stroke_color_components = smallvec::SmallVec::from([1.0]); // full tint ~keep
    // Leave fill side at the GraphicsState default (DeviceGray, no
    // components) so a stray fill-side resolve attempt would fail
    // out — keeping the assertion focused on the stroke channel. ~keep

    let doc = fixture_doc();
    let colors = renderer
        .pipeline_resolve_text_colors(&doc, &gs)
        .expect("Tr=1 stroke side must produce ResolvedColors");

    let (r, g, b, _a) = colors.stroke.expect("Tr=1 must populate the stroke side");
    // Process-ink magenta corner #EC008C = (0.9255, 0, 0.5490); the
    // legacy 1-tint=0 fallback would put black on the stroke channel. ~keep
    assert!(
        (r - 0.9255).abs() < 0.02 && g < 0.02 && (b - 0.5490).abs() < 0.02,
        "stroke side must be process-ink magenta (Type-4 evaluated), \
             not the legacy 1-tint=0 black; got ({r}, {g}, {b})"
    );
    // The fill channel must not have been resolved — the helper
    // selects only the side(s) the Tr mode names. ~keep
    assert!(colors.fill.is_none(), "Tr=1 must not touch the fill side");
}

#[test]
fn pipeline_resolve_paint_gs_short_circuits_when_resolved_matches_gs() {
    // D-3 short-circuit. With a DeviceRGB fill already set on `gs`,
    // the pipeline resolves to the same (r, g, b, alpha) as
    // `gs.fill_color_rgb` / `gs.fill_alpha`. The helper must skip
    // the GraphicsState clone in that case and return `None` — the
    // caller borrows `gs` directly. This keeps the Device-family
    // path (the common case) allocation-free. ~keep
    let renderer = PageRenderer::new(RenderOptions::default());

    let mut gs = GraphicsState::new();
    gs.fill_color_space = "DeviceRGB".to_string();
    gs.fill_color_components = smallvec::SmallVec::from([0.25, 0.5, 0.75]);
    // The dispatcher's inline path keeps `gs.fill_color_rgb` in
    // sync with the components; mirror that here so the
    // short-circuit comparison sees a true no-op. ~keep
    gs.fill_color_rgb = (0.25, 0.5, 0.75);
    gs.fill_alpha = 1.0;

    let doc = fixture_doc();
    assert!(
        renderer
            .pipeline_resolve_paint_gs(&doc, &gs, PipelinePaintKind::PathFill)
            .is_none(),
        "Device-family fill that resolves to the same RGBA as gs must short-circuit"
    );
}

#[test]
fn pipeline_resolve_paint_gs_image_mask_short_circuits_same_as_path_fill() {
    // Wave 3 pin. `PipelinePaintKind::ImageMask` must follow the
    // same fill-only resolve-and-short-circuit rules as
    // `PipelinePaintKind::PathFill`: a Device-family fill whose
    // resolved RGBA already matches `gs.fill_color_rgb` returns
    // `None` (no clone), and the stroke side is never touched. ~keep
    let renderer = PageRenderer::new(RenderOptions::default());

    let mut gs = GraphicsState::new();
    gs.fill_color_space = "DeviceRGB".to_string();
    gs.fill_color_components = smallvec::SmallVec::from([0.25, 0.5, 0.75]);
    gs.fill_color_rgb = (0.25, 0.5, 0.75);
    gs.fill_alpha = 1.0;

    let doc = fixture_doc();
    assert!(
        renderer
            .pipeline_resolve_paint_gs(&doc, &gs, PipelinePaintKind::ImageMask)
            .is_none(),
        "ImageMask Device-family fill matching gs must short-circuit"
    );
}

#[test]
fn pipeline_resolve_paint_gs_image_mask_resolves_type4_separation_fill() {
    // ImageMask capability pin. With a Separation/DeviceCMYK Type 4
    // colour space on the fill side, the `ImageMask` variant must
    // produce a spliced `GraphicsState` whose `fill_color_rgb` is
    // the Type 4 program output (magenta), NOT the legacy
    // `1 - tint = 0` black. Same helper, same colour-stage path,
    // just driven by the ImageMask variant. ~keep
    let mut renderer = PageRenderer::new(RenderOptions::default());
    renderer
        .color_spaces
        .insert("SpotMagenta".to_string(), type4_magenta_separation_space());

    let mut gs = GraphicsState::new();
    gs.fill_color_space = "SpotMagenta".to_string();
    gs.fill_color_components = smallvec::SmallVec::from([1.0]); // full tint ~keep
    gs.fill_color_rgb = (0.0, 0.0, 0.0); // legacy 1-tint=0 black ~keep
    gs.fill_alpha = 1.0;

    let doc = fixture_doc();
    let spliced = renderer
        .pipeline_resolve_paint_gs(&doc, &gs, PipelinePaintKind::ImageMask)
        .expect("Type 4 Separation fill must splice through ImageMask variant");

    let (r, g, b) = spliced.fill_color_rgb;
    // Process-ink magenta corner #EC008C = (0.9255, 0, 0.5490). ~keep
    assert!(
        (r - 0.9255).abs() < 0.02 && g < 0.02 && (b - 0.5490).abs() < 0.02,
        "ImageMask fill must be process-ink magenta (Type 4 evaluated), not legacy black; got ({r}, {g}, {b})"
    );
    // Stroke side must remain untouched — the variant is fill-only. ~keep
    assert_eq!(
        spliced.stroke_color_rgb, gs.stroke_color_rgb,
        "ImageMask variant must not touch the stroke channel"
    );
}

#[test]
fn pipeline_resolve_text_colors_short_circuits_when_resolved_matches_gs() {
    // Same short-circuit on the text-side helper, Tr=0 fill-only:
    // a DeviceRGB whose resolved value equals the current gs fields
    // must produce no override (no per-element paint.set_color in
    // the rasteriser). ~keep
    let renderer = PageRenderer::new(RenderOptions::default());

    let mut gs = GraphicsState::new();
    gs.render_mode = 0;
    gs.fill_color_space = "DeviceRGB".to_string();
    gs.fill_color_components = smallvec::SmallVec::from([0.1, 0.2, 0.3]);
    gs.fill_color_rgb = (0.1, 0.2, 0.3);
    gs.fill_alpha = 1.0;

    let doc = fixture_doc();
    assert!(
        renderer.pipeline_resolve_text_colors(&doc, &gs).is_none(),
        "Device-family text fill that resolves to the same RGBA as gs must short-circuit"
    );
}

#[test]
fn rgba_matches_within_epsilon() {
    // The tolerance must absorb single-ulp drift from intermediate
    // computations but reject any real colour change. ~keep
    assert!(rgba_matches((0.25, 0.5, 0.75, 1.0), (0.25, 0.5, 0.75), 1.0));
    let drift = RGBA_MATCH_EPSILON * 0.5;
    assert!(rgba_matches(
        (0.25 + drift, 0.5 + drift, 0.75 + drift, 1.0 + drift),
        (0.25, 0.5, 0.75),
        1.0
    ));
    // Anything beyond the epsilon is a real change and must not
    // short-circuit — single-channel mismatch is enough. ~keep
    assert!(!rgba_matches((0.26, 0.5, 0.75, 1.0), (0.25, 0.5, 0.75), 1.0));
    assert!(!rgba_matches((0.25, 0.5, 0.75, 0.5), (0.25, 0.5, 0.75), 1.0));
}

// ---------------------------------------------------------------------
// `pipeline_resolve_components` helper unit pins.
//
// The shading integration tests in
// `tests/test_render_resolution_pipeline_qa_wave*.rs` probe the
// helper through the renderer. These unit pins probe the helper's
// own contract directly, so a regression in routing (e.g.
// Device-family short-circuit vs Spaced dispatch) shows up at the
// helper level before any pixel-comparison machinery is involved.
// --------------------------------------------------------------------- ~keep

#[test]
fn pipeline_resolve_components_resolves_type4_separation_to_correct_rgba() {
    // Capability pin. The Separation/DeviceCMYK/Type-4 space at
    // full tint must come out as magenta after the pipeline runs
    // the PostScript program — the same regression case the
    // colour-stage and full-pipeline unit tests pin at lower
    // levels, here verified via the wave-4 shading-endpoint
    // overload. ~keep
    let renderer = PageRenderer::new(RenderOptions::default());

    let space = type4_magenta_separation_space();
    let doc = fixture_doc();
    let color_spaces: HashMap<String, Object> = HashMap::new();

    let rgba = renderer
        .pipeline_resolve_components(&doc, &color_spaces, &space, &[1.0], 1.0)
        .expect("Type 4 Separation full-tint must resolve to Some(rgba)");
    let (r, g, b, a) = rgba;
    assert!(
        (r - 0.9255).abs() < 1.0e-3 && g.abs() < 1.0e-3 && (b - 0.5490).abs() < 1.0e-3 && (a - 1.0).abs() < 1.0e-3,
        "Type 4 Separation at tint=1 must produce process-ink magenta RGBA \
             (#EC008C ≈ 0.9255, 0, 0.5490, 1); got ({r}, {g}, {b}, {a})"
    );
}

#[test]
fn pipeline_resolve_components_short_circuits_for_device_families() {
    // Parity pin. For DeviceRGB / DeviceGray / DeviceCMYK the
    // pipeline must produce the same RGBA the inline shading
    // path would compute (modulo the inline path's
    // long-standing DeviceCMYK truncation bug, which is the
    // entire reason wave 4 exists). The pin here is on the
    // resolver's behaviour, not on the inline path: for each
    // device family the resolved RGBA must equal the
    // mathematically-correct device→RGB conversion. ~keep
    let renderer = PageRenderer::new(RenderOptions::default());
    let doc = fixture_doc();
    let color_spaces: HashMap<String, Object> = HashMap::new();

    let rgb_space = Object::Name("DeviceRGB".to_string());
    let rgba = renderer
        .pipeline_resolve_components(&doc, &color_spaces, &rgb_space, &[0.5, 0.25, 0.75], 0.8)
        .expect("DeviceRGB must resolve");
    let (r, g, b, a) = rgba;
    assert!(
        (r - 0.5).abs() < 1.0e-6 && (g - 0.25).abs() < 1.0e-6 && (b - 0.75).abs() < 1.0e-6 && (a - 0.8).abs() < 1.0e-6,
        "DeviceRGB must pass components through verbatim with alpha folded; got ({r}, {g}, {b}, {a})"
    );

    let gray_space = Object::Name("DeviceGray".to_string());
    let rgba = renderer
        .pipeline_resolve_components(&doc, &color_spaces, &gray_space, &[0.42], 1.0)
        .expect("DeviceGray must resolve");
    let (r, g, b, _a) = rgba;
    assert!(
        (r - 0.42).abs() < 1.0e-6 && (g - 0.42).abs() < 1.0e-6 && (b - 0.42).abs() < 1.0e-6,
        "DeviceGray must expand the single component to (g, g, g); got ({r}, {g}, {b})"
    );

    // DeviceCMYK: process-ink conversion (tetralinear over the 16
    // measured ink corners). Pure cyan (1, 0, 0, 0) lands on the
    // measured cyan corner #00ADEF = (0, 0.6784, 0.9373). ~keep
    let cmyk_space = Object::Name("DeviceCMYK".to_string());
    let rgba = renderer
        .pipeline_resolve_components(&doc, &color_spaces, &cmyk_space, &[1.0, 0.0, 0.0, 0.0], 1.0)
        .expect("DeviceCMYK must resolve");
    let (r, g, b, _a) = rgba;
    assert!(
        r.abs() < 1.0e-3 && (g - 0.6784).abs() < 1.0e-3 && (b - 0.9373).abs() < 1.0e-3,
        "DeviceCMYK pure cyan must map to process-ink #00ADEF (0, 0.6784, 0.9373); got ({r}, {g}, {b})"
    );
}

// Perf-regression probe: apply_pending_clip's only expensive work is the
// path-rasterization branch that runs when `pending_clip` is Some. A naive
// refactor (e.g. dropping the `Option::take` short-circuit, or treating
// every paint op as a fresh clip) would explode the materialization count
// to O(paint ops). This test pins the contract by driving the function
// directly with K paint-op-style invocations and N clip-state changes, and
// asserting the materialization count equals N — not K.
//
// The probe reads and resets its own thread's `APC_MATERIALIZED` counter, so
// concurrent tests rendering clipped pages on other threads cannot touch it. ~keep
#[test]
fn apply_pending_clip_materializes_only_per_clip_state_change() {
    use crate::content::GraphicsStateStack;
    use tiny_skia::{FillRule, PathBuilder, Pixmap, Rect, Transform};

    let pixmap = Pixmap::new(200, 200).expect("pixmap");
    let gs_stack = GraphicsStateStack::new();
    let base_transform = Transform::identity();

    let make_clip_path = || {
        let mut pb = PathBuilder::new();
        pb.push_rect(Rect::from_xywh(10.0, 10.0, 50.0, 50.0).unwrap());
        pb.finish().unwrap()
    };

    // Scenario A: 1 clip-state change followed by K paint-op-style calls
    // with no pending clip. Only the first call should materialize. ~keep
    const K: usize = 100;
    reset_apc_materialized();
    let mut clip: Option<Arc<tiny_skia::Mask>> = None;
    let mut pending: Option<(tiny_skia::Path, FillRule)> = Some((make_clip_path(), FillRule::Winding));
    for _ in 0..K {
        apply_pending_clip(&mut pending, &mut clip, &pixmap, base_transform, &gs_stack);
    }
    let after_one_clip = apc_materialized();
    assert_eq!(
        after_one_clip, 1,
        "1 W operator followed by {K} paint ops must materialize the clip \
             mask exactly once (got {after_one_clip})"
    );

    // Scenario B: N clip-state changes each followed by K paint ops.
    // Materialization count must equal N, not K*N. ~keep
    const N: usize = 5;
    reset_apc_materialized();
    let mut clip: Option<Arc<tiny_skia::Mask>> = None;
    for _ in 0..N {
        let mut pending: Option<(tiny_skia::Path, FillRule)> = Some((make_clip_path(), FillRule::Winding));
        for _ in 0..K {
            apply_pending_clip(&mut pending, &mut clip, &pixmap, base_transform, &gs_stack);
        }
    }
    let after_n_clips = apc_materialized();
    assert_eq!(
        after_n_clips, N as u64,
        "{N} W operators each followed by {K} paint ops must materialize \
             exactly {N} times (got {after_n_clips})"
    );
}

#[test]
fn save_state_shares_the_clip_until_the_new_level_narrows_it() {
    use crate::content::GraphicsStateStack;
    use crate::content::walk::WalkState;
    use tiny_skia::{FillRule, PathBuilder, Pixmap, Rect, Transform};

    let excluded = crate::optional_content::ExcludedLayers::new();
    let mut st = OpLoopState::new(GraphicsStateStack::new(), &excluded, None);
    let pixmap = Pixmap::new(64, 64).expect("pixmap");
    let rect_clip = |left: f32| {
        let mut pb = PathBuilder::new();
        pb.push_rect(Rect::from_xywh(left, 0.0, 32.0, 32.0).unwrap());
        Some((pb.finish().unwrap(), FillRule::Winding))
    };
    let coverage =
        |clip: &Option<Arc<tiny_skia::Mask>>, x: usize| clip.as_deref().expect("clip mask").data()[10 * 64 + x];

    st.pending_clip = rect_clip(0.0);
    apply_pending_clip(
        &mut st.pending_clip,
        &mut st.clip,
        &pixmap,
        Transform::identity(),
        &st.gs_stack,
    );
    let outer = st.save();
    assert!(
        Arc::ptr_eq(
            outer.as_ref().expect("outer clip"),
            st.clip.as_ref().expect("inner clip"),
        ),
        "q must share the page-sized clip mask, not copy it"
    );

    st.pending_clip = rect_clip(16.0);
    apply_pending_clip(
        &mut st.pending_clip,
        &mut st.clip,
        &pixmap,
        Transform::identity(),
        &st.gs_stack,
    );
    assert_eq!(coverage(&st.clip, 5), 0, "the inner level is narrowed to x >= 16");
    assert_eq!(coverage(&st.clip, 20), 255);
    assert_eq!(
        coverage(&outer, 5),
        255,
        "narrowing the inner level must not touch the outer clip"
    );

    st.restore(outer);
    assert_eq!(st.gs_stack.depth(), 1);
    assert_eq!(coverage(&st.clip, 5), 255);
}

/// `type3_font_matrix` returns the explicit `/FontMatrix` when well-formed,
/// and falls back to the Type 1 default for missing / malformed entries.
#[test]
fn type3_font_matrix_parse() {
    let mut d: HashMap<String, Object> = HashMap::new();
    d.insert(
        "FontMatrix".into(),
        Object::Array(vec![
            Object::Real(0.01),
            Object::Integer(0),
            Object::Integer(0),
            Object::Real(0.02),
            Object::Integer(5),
            Object::Integer(6),
        ]),
    );
    let m = type3_font_matrix(&d);
    assert!((m.sx - 0.01).abs() < 1e-9 && (m.sy - 0.02).abs() < 1e-9);
    assert!((m.tx - 5.0).abs() < 1e-6 && (m.ty - 6.0).abs() < 1e-6);

    // Missing entry → 1/1000 default. ~keep
    let empty: HashMap<String, Object> = HashMap::new();
    let def = type3_font_matrix(&empty);
    assert!((def.sx - 0.001).abs() < 1e-9 && (def.sy - 0.001).abs() < 1e-9);

    let mut bad: HashMap<String, Object> = HashMap::new();
    bad.insert("FontMatrix".into(), Object::Array(vec![Object::Real(0.5)]));
    let badm = type3_font_matrix(&bad);
    assert!((badm.sx - 0.001).abs() < 1e-9);
}

/// Build a minimal single-page PDF with a Type 3 font whose only glyph
/// (`/rect`, code 65) is a `d1` stencil that fills a 700×700 glyph-space
/// rectangle. The page shows it once, at font size 100, after setting the
/// fill colour to red.
fn build_type3_rect_pdf() -> Vec<u8> {
    build_type3_rect_pdf_showing(b"BT /T3 100 Tf 1 0 0 rg 10 10 Td (A) Tj ET")
}

/// [`build_type3_rect_pdf`] with the page content stream `content`.
fn build_type3_rect_pdf_showing(content: &[u8]) -> Vec<u8> {
    build_type3_rect_pdf_with_form(content, None)
}

/// [`build_type3_rect_pdf_showing`] with, when `form` is given, a Form XObject `/Fm` (object 9,
/// `/BBox [0 0 100 100]`) holding that content stream and the Type 3 font as its own resource.
fn build_type3_rect_pdf_with_form(content: &[u8], form: Option<(&str, &[u8])>) -> Vec<u8> {
    build_type3_pdf(TYPE3_RECT_GLYPH, content, form, "")
}

const TYPE3_RECT_GLYPH: &[u8] = b"700 0 0 0 700 700 d1 0 0 700 700 re f";

/// [`build_type3_rect_pdf_with_form`] with the glyph procedure `glyph` and `form_entries` added to
/// the form's dictionary.
fn build_type3_pdf(glyph: &[u8], content: &[u8], form: Option<(&str, &[u8])>, form_entries: &str) -> Vec<u8> {
    let mut pdf = Vec::new();
    let mut offsets: Vec<usize> = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");

    offsets.push(pdf.len());
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\n");

    offsets.push(pdf.len());
    pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\n");

    offsets.push(pdf.len());
    pdf.extend_from_slice(
        b"3 0 obj\n\
              << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100]\n\
                 /Contents 4 0 R\n\
                 /Resources << /Font << /T3 5 0 R >> /XObject << /Fm 9 0 R >> >>\n\
              >>\nendobj\n\n",
    );

    offsets.push(pdf.len());
    let hdr = format!("4 0 obj\n<< /Length {} >>\nstream\n", content.len());
    pdf.extend_from_slice(hdr.as_bytes());
    pdf.extend_from_slice(content);
    pdf.extend_from_slice(b"\nendstream\nendobj\n\n");

    offsets.push(pdf.len());
    pdf.extend_from_slice(
        b"5 0 obj\n\
              << /Type /Font /Subtype /Type3 /FontBBox [0 0 750 750]\n\
                 /FontMatrix [0.001 0 0 0.001 0 0]\n\
                 /FirstChar 32 /LastChar 65 /Widths [500 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 700]\n\
                 /Encoding 6 0 R /CharProcs 7 0 R >>\nendobj\n\n",
    );

    offsets.push(pdf.len());
    pdf.extend_from_slice(b"6 0 obj\n<< /Type /Encoding /Differences [65 /rect] >>\nendobj\n\n");

    offsets.push(pdf.len());
    pdf.extend_from_slice(b"7 0 obj\n<< /rect 8 0 R >>\nendobj\n\n");

    offsets.push(pdf.len());
    let ghdr = format!("8 0 obj\n<< /Length {} >>\nstream\n", glyph.len());
    pdf.extend_from_slice(ghdr.as_bytes());
    pdf.extend_from_slice(glyph);
    pdf.extend_from_slice(b"\nendstream\nendobj\n\n");

    if let Some((bbox, stream)) = form {
        offsets.push(pdf.len());
        let fhdr = format!(
            "9 0 obj\n<< /Type /XObject /Subtype /Form /BBox {bbox} {form_entries} /Resources << /Font << /T3 5 0 R >> >> /Length {} >>\nstream\n",
            stream.len()
        );
        pdf.extend_from_slice(fhdr.as_bytes());
        pdf.extend_from_slice(stream);
        pdf.extend_from_slice(b"\nendstream\nendobj\n\n");
    }

    let xref_offset = pdf.len();
    let n_obj = offsets.len() + 1;
    let mut xref = format!("xref\n0 {}\n", n_obj);
    xref.push_str("0000000000 65535 f \n");
    for off in &offsets {
        xref.push_str(&format!("{:010} 00000 n \n", off));
    }
    pdf.extend_from_slice(xref.as_bytes());
    let trailer = format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
        n_obj, xref_offset
    );
    pdf.extend_from_slice(trailer.as_bytes());
    pdf
}

/// The Type 3 `d1` glyph paints a filled rectangle that takes the current
/// (red) fill colour, producing non-blank red pixels in the glyph cell.
#[test]
fn type3_d1_glyph_renders_filled_rect() {
    use crate::document::PdfDocument;

    let pdf = build_type3_rect_pdf();
    let doc = PdfDocument::from_bytes(pdf).expect("parse Type3 PDF");

    let opts = RenderOptions {
        format: ImageFormat::RawRgba8,
        ..RenderOptions::with_dpi(150)
    };
    let mut renderer = PageRenderer::new(opts);
    let img = renderer.render_page(&doc, 0).expect("render page");

    assert_eq!(img.format, ImageFormat::RawRgba8);
    assert_eq!(img.data.len(), (img.width * img.height * 4) as usize);

    // Count red pixels: R high, G/B low. A blank page (glyph not painted)
    // yields zero; the d1 stencil taking the current fill colour yields a
    // solid red rectangle. ~keep
    let mut red = 0usize;
    for px in img.data.as_chunks::<4>().0 {
        if px[0] > 200 && px[1] < 80 && px[2] < 80 {
            red += 1;
        }
    }
    assert!(
        red > 200,
        "expected a red Type3 d1 glyph rectangle, found {red} red pixels \
             in a {}x{} image",
        img.width,
        img.height
    );
}

/// Columns of the page that hold a red pixel.
fn red_columns(img: &RenderedImage) -> usize {
    let width = img.width as usize;
    (0..width)
        .filter(|&x| {
            img.data
                .as_chunks::<4>()
                .0
                .iter()
                .skip(x)
                .step_by(width)
                .any(|px| px[0] > 200 && px[1] < 80 && px[2] < 80)
        })
        .count()
}

/// `Tz` stretches a Type 3 glyph description along the line, as it does an outline glyph
/// (ISO 32000-1 9.3.4): the bar is half as wide at 50, twice as wide at 200.
#[test]
fn type3_glyph_width_follows_horizontal_scaling() {
    use crate::document::PdfDocument;

    let columns_at = |tz: u32| {
        let content = format!("BT /T3 20 Tf {tz} Tz 1 0 0 rg 10 10 Td (A) Tj ET");
        let doc = PdfDocument::from_bytes(build_type3_rect_pdf_showing(content.as_bytes())).expect("parse");
        let opts = RenderOptions {
            format: ImageFormat::RawRgba8,
            ..RenderOptions::with_dpi(72)
        };
        let img = PageRenderer::new(opts).render_page(&doc, 0).expect("render page");
        red_columns(&img)
    };
    let (half, full, double) = (columns_at(50), columns_at(100), columns_at(200));
    assert_eq!(full, 14, "a 700-unit bar at 20 pt is 14 columns");
    assert_eq!(half, 7, "Tz 50 halves the bar");
    assert_eq!(double, 28, "Tz 200 doubles the bar");
}

/// The 100 x 100 px page of [`build_type3_rect_pdf_showing`] rendered at 72 dpi with `content`,
/// as the sorted columns and rows that hold a red pixel.
fn type3_red_footprint(content: &str) -> (Vec<usize>, Vec<usize>) {
    type3_red_footprint_without_layers(content, &[])
}

/// [`type3_red_footprint`] with the optional-content groups named `excluded_layers` hidden.
fn type3_red_footprint_without_layers(content: &str, excluded_layers: &[&str]) -> (Vec<usize>, Vec<usize>) {
    type3_red_footprint_of(build_type3_rect_pdf_showing(content.as_bytes()), excluded_layers)
}

fn type3_red_footprint_of(pdf: Vec<u8>, excluded_layers: &[&str]) -> (Vec<usize>, Vec<usize>) {
    use crate::document::PdfDocument;

    let doc = PdfDocument::from_bytes(pdf).expect("parse");
    let opts = RenderOptions {
        format: ImageFormat::RawRgba8,
        excluded_layers: excluded_layers.iter().map(|name| name.to_string()).collect(),
        ..RenderOptions::with_dpi(72)
    };
    let img = PageRenderer::new(opts).render_page(&doc, 0).expect("render page");
    let width = img.width as usize;
    let (mut columns, mut rows) = (Vec::new(), Vec::new());
    for (i, px) in img.data.as_chunks::<4>().0.iter().enumerate() {
        if px[0] > 200 && px[1] < 80 && px[2] < 80 {
            columns.push(i % width);
            rows.push(i / width);
        }
    }
    columns.sort_unstable();
    columns.dedup();
    rows.sort_unstable();
    rows.dedup();
    (columns, rows)
}

fn span(ranges: &[std::ops::Range<usize>]) -> Vec<usize> {
    ranges.iter().flat_map(|r| r.clone()).collect()
}

/// A 20 pt glyph is a 14 px bar on a 14 px advance. Glyph `n` of a string starts `Th` times the
/// advance of the glyphs before it, so at Tz 50 and 200 the bars touch with no gap or overlap.
#[test]
fn type3_second_glyph_sits_one_scaled_advance_from_the_first() {
    for (tz, end) in [(50, 24), (100, 38), (200, 66)] {
        let (columns, _) = type3_red_footprint(&format!("BT /T3 20 Tf {tz} Tz 1 0 0 rg 10 10 Td (AA) Tj ET"));
        assert_eq!(columns, (10..end).collect::<Vec<_>>(), "Tz {tz}");
    }
}

/// `'` moves to the next line, then shows the string through the Type 3 path and advances.
#[test]
fn type3_quote_operator_paints_on_the_next_line_and_advances_by_th() {
    let (columns, rows) = type3_red_footprint("BT /T3 20 Tf 20 TL 50 Tz 1 0 0 rg 10 50 Td (A) ' (A) Tj ET");
    assert_eq!(columns, (10..24).collect::<Vec<_>>());
    assert_eq!(rows, (56..70).collect::<Vec<_>>());
}

/// `"` sets Tw and Tc, moves to the next line and shows through the Type 3 path: with Tc 4 and
/// Tz 50 the second glyph starts (14 + 4) * 0.5 = 9 px on.
#[test]
fn type3_double_quote_operator_paints_with_its_character_spacing_scaled_by_th() {
    let (columns, rows) = type3_red_footprint("BT /T3 20 Tf 20 TL 50 Tz 1 0 0 rg 10 50 Td 0 4 (AA) \" ET");
    assert_eq!(columns, span(&[10..17, 19..26]));
    assert_eq!(rows, (56..70).collect::<Vec<_>>());
}

/// A `TJ` array shows each string through the Type 3 path; its -500 shift moves 0.5 * 20 * Th = 5
/// px right of the first glyph's 7 px advance.
#[test]
fn type3_tj_array_paints_each_string_and_scales_the_offset_by_th() {
    let (columns, _) = type3_red_footprint("BT /T3 20 Tf 50 Tz 1 0 0 rg 10 10 Td [(A) -500 (A)] TJ ET");
    assert_eq!(columns, span(&[10..17, 22..29]));
}

/// Tz 0 collapses the glyph and its advance: nothing is inked, and the next glyph at Tz 100
/// starts where the first would have.
#[test]
fn type3_zero_horizontal_scaling_inks_nothing_and_does_not_advance() {
    let (columns, _) = type3_red_footprint("BT /T3 20 Tf 1 0 0 rg 10 10 Td 0 Tz (AA) Tj 100 Tz (A) Tj ET");
    assert_eq!(columns, (10..24).collect::<Vec<_>>());
}

/// A negative Tz mirrors the glyph and the line to the left of the origin (ISO 32000-1 9.3.4).
#[test]
fn type3_negative_horizontal_scaling_mirrors_the_glyphs_left_of_the_origin() {
    let (columns, _) = type3_red_footprint("BT /T3 20 Tf -50 Tz 1 0 0 rg 50 10 Td (AA) Tj ET");
    assert_eq!(columns, (36..50).collect::<Vec<_>>());
}

/// Rise lifts the glyph along y by its full amount whatever Tz is: Tz does not scale it.
#[test]
fn type3_text_rise_is_not_scaled_by_horizontal_scaling() {
    let (columns, rows) = type3_red_footprint("BT /T3 20 Tf 50 Tz 10 Ts 1 0 0 rg 10 10 Td (A) Tj ET");
    assert_eq!(columns, (10..17).collect::<Vec<_>>());
    assert_eq!(rows, (66..80).collect::<Vec<_>>());
}

/// A space code (byte 32) adds the word space `Tw` on top of its own 10 px advance (500 units at
/// 20 pt): the second `A` starts 14 + 10 + 5 = 29 px after the first. Any other code skips `Tw`.
#[test]
fn type3_space_code_advances_by_its_width_plus_the_word_space() {
    let (columns, _) = type3_red_footprint("BT /T3 20 Tf 1 0 0 rg 10 10 Td 5 Tw (A A) Tj ET");
    assert_eq!(columns, span(&[10..24, 39..53]));
    let (columns, _) = type3_red_footprint("BT /T3 20 Tf 1 0 0 rg 10 10 Td 5 Tw (AA) Tj ET");
    assert_eq!(
        columns,
        (10..38).collect::<Vec<_>>(),
        "Tw leaves a non-space code alone"
    );
}

/// Clip-only text (Tr 7) paints nothing but advances like visible text: only the second glyph
/// is inked, one advance on.
#[test]
fn type3_clip_only_text_paints_nothing_and_still_advances() {
    let (columns, _) = type3_red_footprint("BT /T3 20 Tf 1 0 0 rg 10 10 Td 7 Tr (A) Tj 0 Tr (A) Tj ET");
    assert_eq!(columns, (24..38).collect::<Vec<_>>());
    let (columns, _) = type3_red_footprint("BT /T3 20 Tf 1 0 0 rg 10 10 Td 7 Tr (AA) Tj ET");
    assert!(columns.is_empty(), "Tr 7 alone leaves the page blank");
}

/// Inside an excluded optional-content section every text operator paints nothing and advances
/// by measure only, so the glyph after it lands one advance on.
#[test]
fn type3_text_in_an_excluded_layer_paints_nothing_and_advances_by_measure() {
    let hidden = "/OC << /Type /OCG /Name (Hidden) >> BDC";
    for (show, columns) in [
        ("(A) Tj", (24..38).collect::<Vec<_>>()),
        ("[(A) -500 (A)] TJ", (48..62).collect::<Vec<_>>()),
    ] {
        let content = format!("BT /T3 20 Tf 1 0 0 rg 10 10 Td {hidden} {show} EMC (A) Tj ET");
        let (found, _) = type3_red_footprint_without_layers(&content, &["Hidden"]);
        assert_eq!(found, columns, "{show}");
    }
    // `'` and `"` move to the next line first: the hidden glyph's advance carries along it.
    for show in ["(A) '", "0 0 (A) \""] {
        let content = format!("BT /T3 20 Tf 20 TL 1 0 0 rg 10 50 Td {hidden} {show} EMC (A) Tj ET");
        let (found, rows) = type3_red_footprint_without_layers(&content, &["Hidden"]);
        assert_eq!(found, (24..38).collect::<Vec<_>>(), "{show}");
        assert_eq!(rows, (56..70).collect::<Vec<_>>(), "{show}");
    }
}

/// A form `/BBox` wholly off the raster shows nothing, even when it is too large to rasterize.
#[test]
fn form_bbox_beyond_precision_and_off_the_raster_clips_everything() {
    let pixmap = Pixmap::new(200, 200).unwrap();
    let doc = minimal_pdf_doc();
    let bbox = |x0: i64, x1: i64| {
        HashMap::from([(
            "BBox".to_string(),
            Object::Array([x0, 0, x1, 200].into_iter().map(Object::Integer).collect()),
        )])
    };
    let off_raster = form_bbox_clip(&bbox(300, 2_000_000_000), &doc, &pixmap, Transform::identity())
        .expect("a box wholly past the raster edge clips everything");
    assert!(off_raster.data().iter().all(|&v| v == 0));
    assert!(
        form_bbox_clip(
            &bbox(-2_000_000_000, 2_000_000_000),
            &doc,
            &pixmap,
            Transform::identity()
        )
        .is_none(),
        "a box enclosing the raster restricts nothing"
    );
}

/// An ICCBased profile whose `/Alternate` leads back to itself, under a Pattern base, must
/// stop at the depth bound instead of overflowing the stack.
#[test]
fn pattern_base_icc_alternate_cycle_terminates() {
    let doc = pdf_doc_with_extra_object(Some(
        b"<< /N 3 /Alternate [/ICCBased 4 0 R] /Length 0 >>\nstream\n\nendstream",
    ));
    let space = Object::Array(vec![
        Object::Name("ICCBased".to_string()),
        Object::Reference(crate::object::ObjectRef::new(4, 0)),
    ]);
    assert_eq!(
        components_to_rgb_in_space(&space, &[0.1, 0.2, 0.3], &doc),
        Some((0.1, 0.2, 0.3))
    );
}

/// `sc` over an Indexed space with an ICCBased CMYK base builds its transform through the
/// renderer's cache, not a fresh one per operator.
#[test]
fn indexed_fill_color_uses_the_renderer_icc_cache() {
    let mut header_only = vec![0u8; 128];
    header_only[8..12].copy_from_slice(&0x04000000u32.to_be_bytes());
    header_only[12..16].copy_from_slice(b"prtr");
    header_only[16..20].copy_from_slice(b"CMYK");
    header_only[20..24].copy_from_slice(b"Lab ");
    header_only[36..40].copy_from_slice(b"acsp");
    let icc = Object::Stream {
        dict: HashMap::from([("N".to_string(), Object::Integer(4))]),
        data: header_only.into(),
    };
    let space = Object::Array(vec![
        Object::Name("Indexed".to_string()),
        Object::Array(vec![Object::Name("ICCBased".to_string()), icc]),
        Object::Integer(0),
        Object::String(vec![0, 0, 0, 0]),
    ]);
    let doc = minimal_pdf_doc();
    let cache = IccTransformCache::new();
    let _ = resolve_generic_fill_color(Some(&space), &doc, &[0.0], Some(&cache));
    assert_eq!(cache.lookup_count(), 1);
}

#[test]
fn icc_projection_transform_builds_once_per_stream_and_declared_n() {
    let doc = minimal_pdf_doc();
    let reference = ObjectRef { id: 4, generation: 0 };
    let builds = std::cell::Cell::new(0);
    let build = || {
        builds.set(builds.get() + 1);
        None
    };
    assert!(doc.icc_projection_transform(reference, 4, build).is_none());
    assert!(doc.icc_projection_transform(reference, 4, build).is_none());
    assert_eq!(builds.get(), 1, "a failed build is remembered, not retried per colour");
    assert!(doc.icc_projection_transform(reference, 3, build).is_none());
    assert_eq!(builds.get(), 2, "the declared /N is part of the key");
}

#[test]
fn iccbased_projection_through_a_reference_matches_the_device_fallback_on_repeat() {
    let mut header_only = vec![0u8; 128];
    header_only[8..12].copy_from_slice(&0x04000000u32.to_be_bytes());
    header_only[12..16].copy_from_slice(b"prtr");
    header_only[16..20].copy_from_slice(b"CMYK");
    header_only[20..24].copy_from_slice(b"Lab ");
    header_only[36..40].copy_from_slice(b"acsp");
    let mut body = format!("<< /N 4 /Length {} >>\nstream\n", header_only.len()).into_bytes();
    body.extend_from_slice(&header_only);
    body.extend_from_slice(b"\nendstream");
    let doc = pdf_doc_with_extra_object(Some(&body));
    let space = Object::Array(vec![
        Object::Name("ICCBased".to_string()),
        Object::Reference(ObjectRef { id: 4, generation: 0 }),
    ]);
    let values = [0.2, 0.4, 0.6, 0.1];
    let first = project_bc_altspace_to_rgb(&doc, &space, &values);
    assert_eq!(first, Some(cmyk_to_rgb(0.2, 0.4, 0.6, 0.1)));
    assert_eq!(project_bc_altspace_to_rgb(&doc, &space, &values), first);
}

/// A `W n` clip bounds the paints of a Type 3 glyph procedure shown under it: the 70 px glyph
/// at (10, 10) is cut to the 20 px square at (20, 60) in device space.
#[test]
fn type3_glyph_is_bounded_by_the_clip_in_force_at_the_show() {
    let (columns, rows) = type3_red_footprint("q 20 20 20 20 re W n BT /T3 100 Tf 1 0 0 rg 10 10 Td (A) Tj ET Q");
    assert_eq!(columns, (20..40).collect::<Vec<_>>());
    assert_eq!(rows, (60..80).collect::<Vec<_>>());
}

/// A glyph wholly inside the clip is painted unchanged.
#[test]
fn type3_glyph_inside_the_clip_is_unchanged() {
    let (columns, rows) = type3_red_footprint("q 0 0 100 100 re W n BT /T3 20 Tf 1 0 0 rg 10 10 Td (A) Tj ET Q");
    assert_eq!(columns, (10..24).collect::<Vec<_>>());
    assert_eq!(rows, (76..90).collect::<Vec<_>>());
}

/// A `TJ` array shows through the same clip.
#[test]
fn type3_tj_array_glyphs_are_bounded_by_the_clip() {
    let (columns, _) =
        type3_red_footprint("q 20 0 20 100 re W n BT /T3 20 Tf 1 0 0 rg 10 10 Td [(A) -500 (A)] TJ ET Q");
    assert_eq!(columns, span(&[20..24, 34..40]));
}

/// A form's `/BBox` bounds a Type 3 glyph shown inside it.
#[test]
fn type3_glyph_in_a_form_is_bounded_by_the_form_bbox() {
    let pdf = build_type3_rect_pdf_with_form(
        b"/Fm Do",
        Some(("[20 20 40 40]", b"BT /T3 100 Tf 1 0 0 rg 10 10 Td (A) Tj ET")),
    );
    let (columns, rows) = type3_red_footprint_of(pdf, &[]);
    assert_eq!(columns, (20..40).collect::<Vec<_>>());
    assert_eq!(rows, (60..80).collect::<Vec<_>>());
}

/// A `/BBox` also bounds a Type 3 glyph where the form is a transparency or knockout group.
#[test]
fn type3_glyph_in_a_group_form_is_bounded_by_the_form_bbox() {
    for group in ["/Group << /S /Transparency >>", "/Group << /S /Transparency /K true >>"] {
        let pdf = build_type3_pdf(
            TYPE3_RECT_GLYPH,
            b"/Fm Do",
            Some(("[20 20 40 40]", b"BT /T3 100 Tf 1 0 0 rg 10 10 Td (A) Tj ET")),
            group,
        );
        let (columns, rows) = type3_red_footprint_of(pdf, &[]);
        assert_eq!(columns, (20..40).collect::<Vec<_>>(), "{group}");
        assert_eq!(rows, (60..80).collect::<Vec<_>>(), "{group}");
    }
}

/// The caller's clip at `Do` bounds a Type 3 glyph inside the form, and the glyph's own `W n`
/// narrows it further.
#[test]
fn type3_glyph_in_a_form_is_bounded_by_the_caller_clip_and_its_own_clip() {
    // The glyph clips itself to page x and y 20..50, which the caller's 30..70 only partly covers.
    let footprint = |glyph: &[u8]| {
        let pdf = build_type3_pdf(
            glyph,
            b"q 30 30 40 40 re W n /Fm Do Q",
            Some(("[0 0 100 100]", b"BT /T3 100 Tf 1 0 0 rg 10 10 Td (A) Tj ET")),
            "",
        );
        type3_red_footprint_of(pdf, &[])
    };
    let (columns, rows) = footprint(b"700 0 0 0 700 700 d1 100 100 300 300 re W n 0 0 700 700 re f");
    assert_eq!(columns, (30..50).collect::<Vec<_>>());
    assert_eq!(rows, (50..70).collect::<Vec<_>>());

    // Its own clip ends at `Q`; a further, unmatched `Q` leaves the caller's clip in force.
    let (columns, rows) = footprint(b"700 0 0 0 700 700 d1 q 100 100 300 300 re W n Q Q 0 0 700 700 re f");
    assert_eq!(columns, (30..70).collect::<Vec<_>>());
    assert_eq!(rows, (30..70).collect::<Vec<_>>());
}

/// Every glyph of a string shown under one clip enters its procedure with a handle on that mask
/// (`Arc` clone), not a page-sized copy.
#[test]
fn type3_glyphs_under_one_clip_share_the_mask() {
    use crate::document::PdfDocument;

    let content = b"q 0 0 100 100 re W n BT /T3 5 Tf 1 0 0 rg 10 10 Td (AAAA) Tj ET Q";
    let doc = PdfDocument::from_bytes(build_type3_rect_pdf_showing(content)).expect("parse");
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72));
    renderer.render_page(&doc, 0).expect("render page");
    assert_eq!(renderer.type3_clip_shares.len(), 4);
    for (caller, installed) in &renderer.type3_clip_shares {
        assert!(
            std::sync::Arc::ptr_eq(caller, installed),
            "glyph entry must hold the caller's mask, not a copy"
        );
    }
}

#[test]
fn stitching_function_with_a_reversed_domain_evaluates() {
    let transfer = SMaskTransfer::Type3 {
        subfunctions: vec![SMaskTransfer::Identity],
        bounds: Vec::new(),
        encode: vec![(0.0, 1.0)],
        domain: (1.0, 0.0),
    };
    assert_eq!(transfer.eval(0.25), 0.75);

    let numbers = |values: &[i64]| Object::Array(values.iter().map(|&v| Object::Integer(v)).collect());
    let ramp = Object::Dictionary(std::collections::HashMap::from([
        ("FunctionType".to_string(), Object::Integer(2)),
        ("Domain".to_string(), numbers(&[0, 1])),
        ("C0".to_string(), numbers(&[0])),
        ("C1".to_string(), numbers(&[1])),
        ("N".to_string(), Object::Integer(1)),
    ]));
    let stitching = std::collections::HashMap::from([
        ("Domain".to_string(), numbers(&[1, 0])),
        ("Functions".to_string(), Object::Array(vec![ramp])),
        ("Bounds".to_string(), numbers(&[])),
        ("Encode".to_string(), numbers(&[0, 1])),
    ]);
    assert_eq!(
        evaluate_type3_multi(&minimal_pdf_doc(), &stitching, 0.25),
        Some(vec![0.75])
    );
}
