//! The colour resolution pipeline runs a bounded number of times per paint operator: once per
//! side per path paint, image mask or text show, and once per sampled stop of a shading ramp.
//! A resolution per glyph, or a cost that grows with the paints before it, overruns the bounds.

use super::{PIPELINE_GS_CLONES, PIPELINE_RESOLUTIONS, PngRenderBudget, RenderedImage};
use crate::document::PdfDocument;
use crate::rendering::{PageRenderer, RenderOptions};

const PAINTS: usize = 1000;
/// Stops `pipeline_resolve_shading_endpoints` samples per Type 2 / 3 shading ramp.
const SHADING_STOPS: usize = 33;
/// Resolutions a page may run besides its paints (setup, a background), however many paints it has.
const FIXED_RESOLUTIONS: usize = 8;

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut object = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    object.extend_from_slice(data);
    object.extend_from_slice(b"\nendstream");
    object
}

fn document(resources: &str, content: &str, extra: &[Vec<u8>]) -> PdfDocument {
    document_with_page_entries("", resources, content, extra)
}

fn document_with_page_entries(page_entries: &str, resources: &str, content: &str, extra: &[Vec<u8>]) -> PdfDocument {
    document_with_page_size([100, 100], page_entries, resources, content, extra)
}

fn document_with_page_size(
    [width, height]: [u32; 2],
    page_entries: &str,
    resources: &str,
    content: &str,
    extra: &[Vec<u8>],
) -> PdfDocument {
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Resources << {resources} >> /Contents 4 0 R {page_entries} >>")
            .into_bytes(),
        stream("", content.as_bytes()),
    ];
    objects.extend(extra.iter().cloned());
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        bytes.extend_from_slice(object);
        bytes.extend_from_slice(b"\nendobj\n");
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
    PdfDocument::from_bytes(bytes).expect("valid synthetic PDF")
}

/// Renders page 0 and returns (resolutions, graphics-state clones) the render made.
fn render_counting(doc: &PdfDocument) -> (usize, usize) {
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    PIPELINE_RESOLUTIONS.set(0);
    PIPELINE_GS_CLONES.set(0);
    renderer.render_page(doc, 0).expect("render succeeds");
    (PIPELINE_RESOLUTIONS.get(), PIPELINE_GS_CLONES.get())
}

fn grid_of(paint: impl Fn(usize, usize) -> String) -> String {
    (0..PAINTS).map(|i| paint(i % 32 * 3, i / 32 * 3)).collect()
}

/// Wave-1 probe 25: 1000 DeviceRGB fills resolve once each, and the resolved colour equals the
/// graphics state's, so no paint clones it.
#[test]
fn device_rgb_fills_resolve_once_per_fill_without_a_clone() {
    let content = format!("1 0 0 rg\n{}", grid_of(|x, y| format!("{x} {y} 1 1 re f\n")));
    let (resolutions, clones) = render_counting(&document("", &content, &[]));

    assert!(
        (PAINTS..=PAINTS + FIXED_RESOLUTIONS).contains(&resolutions),
        "{PAINTS} fills ran {resolutions} resolutions"
    );
    assert_eq!(clones, 0, "a Device-family fill must short-circuit without a clone");
}

/// Wave-2 probe 30: ten `Tj` of 100 glyphs each resolve once per show, not once per glyph.
#[test]
fn text_shows_resolve_once_per_show_not_per_glyph() {
    const SHOWS: usize = 10;
    let row = "ABCDEFGHIJ".repeat(10);
    let shows: String = (0..SHOWS).map(|_| format!("({row}) Tj 0 -7 Td ")).collect();
    let content = format!("BT 0 0 1 rg /F1 6 Tf 5 90 Td {shows}ET");
    let font = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec();
    let (resolutions, _) = render_counting(&document("/Font << /F1 5 0 R >>", &content, &[font]));

    assert!(
        (SHOWS..=SHOWS + FIXED_RESOLUTIONS).contains(&resolutions),
        "{SHOWS} shows of {} glyphs ran {resolutions} resolutions",
        row.len()
    );
}

/// Wave-3 probe 31: 1000 ImageMask paints in a Device fill resolve once each and short-circuit
/// without cloning the graphics state.
#[test]
fn image_mask_paints_resolve_once_per_paint_without_a_clone() {
    let content = format!(
        "0 0 1 rg\n{}",
        grid_of(|x, y| format!("q 2 0 0 2 {x} {y} cm /IM1 Do Q\n"))
    );
    let mask = stream(
        "/Type /XObject /Subtype /Image /ImageMask true /Width 2 /Height 2 /BitsPerComponent 1",
        &[0x00, 0x00],
    );
    let (resolutions, clones) = render_counting(&document("/XObject << /IM1 5 0 R >>", &content, &[mask]));

    assert!(
        (PAINTS..=PAINTS + FIXED_RESOLUTIONS).contains(&resolutions),
        "{PAINTS} image masks ran {resolutions} resolutions"
    );
    assert_eq!(
        clones, 0,
        "a Device-family image mask must short-circuit without a clone"
    );
}

/// Wave-4 probe: 1000 DeviceRGB axial shadings resolve at most their sampled stops each; a
/// helper whose cost grew with the shadings before it would overrun the bound.
#[test]
fn shadings_resolve_at_most_their_sampled_stops() {
    let content = grid_of(|x, y| format!("q 2 0 0 2 {x} {y} cm /Sh1 sh Q\n"));
    let shading = b"<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 1 0] /Domain [0 1] \
        /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >>"
        .to_vec();
    let (resolutions, _) = render_counting(&document("/Shading << /Sh1 5 0 R >>", &content, &[shading]));

    assert!(
        (SHADING_STOPS..=PAINTS * SHADING_STOPS + FIXED_RESOLUTIONS).contains(&resolutions),
        "{PAINTS} shadings ran {resolutions} resolutions"
    );
}

/// Renders page 0 without the ink of its outline fonts under `limit`. Returns the work and the paint operators that
/// the render ran, and whether it needed more work.
fn work_run(doc: &PdfDocument, limit: u64) -> (u64, usize, bool) {
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw()).without_text_ink();
    let (render, spent) = measured_render(&mut renderer, doc, limit);
    let refused = render.is_err();
    assert_eq!(refused, renderer.over_work_limit, "only the limit refuses the page");
    (spent, renderer.paint_operator_calls, renderer.over_work_limit)
}

/// The work that the renders of page 0 may do, and what each of them used.
struct Shared {
    limit: u64,
    used: std::sync::Mutex<Vec<u64>>,
}

impl crate::limits::RenderWork for Shared {
    fn left(&self, page: usize) -> Option<u64> {
        let used: u64 = self.used.lock().unwrap().iter().sum();
        (page == 0).then(|| self.limit - used)
    }

    fn spend(&self, page: usize, units: u64) {
        assert_eq!(page, 0);
        self.used.lock().unwrap().push(units);
    }
}

fn with_work_limit(doc: &PdfDocument, limit: u64) -> (PdfDocument, std::sync::Arc<Shared>) {
    let shared = std::sync::Arc::new(Shared {
        limit,
        used: Default::default(),
    });
    let limits = crate::ResourceLimits::default().with_render_work(shared.clone());
    let limited = PdfDocument::from_bytes_with_limits(doc.source_bytes().to_vec(), limits).expect("the PDF opens");
    (limited, shared)
}

pub(super) fn measured_render(
    renderer: &mut PageRenderer,
    doc: &PdfDocument,
    limit: u64,
) -> (crate::Result<RenderedImage>, u64) {
    let (result, spent) = measured_render_with_budget(renderer, doc, limit, None);
    (result.map(|(image, _)| image), spent)
}

pub(super) fn measured_render_with_budget(
    renderer: &mut PageRenderer,
    doc: &PdfDocument,
    limit: u64,
    budget: Option<PngRenderBudget>,
) -> (crate::Result<(RenderedImage, u32)>, u64) {
    let (limited, work) = with_work_limit(doc, limit);
    let result = renderer.render_page_with_budget(0, &limited, budget);
    let charges = work.used.lock().unwrap();
    let [spent] = charges.as_slice() else {
        panic!("the render must report work exactly once");
    };
    (result, *spent)
}

fn assert_work_limit(result: crate::Result<RenderedImage>, expected: u64) {
    assert!(matches!(result, Err(crate::Error::LimitExceeded { limit: "render_work", max, .. }) if max == expected));
}

fn assert_painted(image: &RenderedImage) {
    assert_eq!((image.width, image.height), (100, 100));
    let (pixels, _) = image.data.as_chunks::<4>();
    assert!(pixels.iter().any(|pixel| pixel[..3] != [255; 3]));
}

#[test]
fn exhausted_document_work_does_not_limit_the_next_unlimited_render() {
    let doc = document("", "1 0 0 rg 10 10 35 25 re f", &[]);
    let options = RenderOptions::with_dpi(72).as_raw();
    let mut renderer = PageRenderer::new(options.clone());
    let (refused, spent) = measured_render(&mut renderer, &doc, 1);
    assert_work_limit(refused, 1);
    assert_eq!(spent, 1);

    let fresh = PageRenderer::new(options).render_page(&doc, 0).expect("fresh render");
    assert_painted(&fresh);
    let reused = renderer
        .render_page(&doc, 0)
        .expect("unlimited render on the same renderer");
    assert_eq!(reused.data, fresh.data);
}

#[test]
fn stroked_outline_glyphs_keep_their_pixels_at_the_work_limit() {
    let font = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec();
    let doc = document(
        "/Font << /F 5 0 R >>",
        "BT /F 24 Tf 1 Tr 1 w 10 20 Td (H) Tj ET",
        &[font],
    );
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    let ordinary = renderer.render_page(&doc, 0).expect("ordinary stroked glyph");
    assert_painted(&ordinary);
    let (render, spent) = measured_render(&mut renderer, &doc, u64::MAX);
    assert_eq!(render.expect("measured stroked glyph").data, ordinary.data);
    let (exact, charged) = measured_render(&mut renderer, &doc, spent);
    assert_eq!(charged, spent);
    assert_eq!(exact.expect("the measured limit fits").data, ordinary.data);
    let (refused, charged) = measured_render(&mut renderer, &doc, spent - 1);
    assert_work_limit(refused, spent - 1);
    assert_eq!(charged, spent - 1);
}

#[test]
fn equivalent_cmyk_images_spend_the_same_work() {
    let image = |space| {
        stream(
            &format!("/Type /XObject /Subtype /Image /Width 2 /Height 2 /BitsPerComponent 8 /ColorSpace {space}"),
            &[0, 255, 255, 0].repeat(4),
        )
    };
    let draw = "q 24 0 0 24 10 10 cm /Picture Do Q";
    let resources = "/XObject << /Picture 5 0 R >> /ColorSpace << /Ink /DeviceCMYK /InkArray [/DeviceCMYK] >>";
    let direct = document(resources, draw, &[image("/DeviceCMYK")]);
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    let (ordinary, spent) = measured_render(&mut renderer, &direct, u64::MAX);
    let ordinary = ordinary.expect("direct CMYK image");
    assert_painted(&ordinary);
    for space in ["/Ink", "[/DeviceCMYK]", "/InkArray"] {
        let equivalent = document(resources, draw, &[image(space)]);
        let (render, equivalent_spent) = measured_render(&mut renderer, &equivalent, u64::MAX);
        assert_eq!(render.expect("equivalent CMYK image").data, ordinary.data, "{space}");
        assert_eq!(
            equivalent_spent, spent,
            "equal CMYK rasters must charge equal sample work: {space}"
        );
        let (exact, charged) = measured_render(&mut renderer, &equivalent, spent);
        assert_eq!(charged, spent);
        assert_eq!(exact.expect("the measured limit fits").data, ordinary.data);
        let (refused, charged) = measured_render(&mut renderer, &equivalent, spent - 1);
        assert_work_limit(refused, spent - 1);
        assert_eq!(charged, spent - 1);
    }
}

#[test]
fn a_final_knockout_paint_charges_its_surface_without_a_next_operator() {
    let group = "/Group << /S /Transparency /I true /K true >>";
    let ending_with_paint = document_with_page_entries(group, "", "0 1 0 rg 0 0 100 100 re f", &[]);
    let with_no_op = document_with_page_entries(group, "", "0 1 0 rg 0 0 100 100 re f n", &[]);
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    let (paint, spent) = measured_render(&mut renderer, &ending_with_paint, u64::MAX);
    let paint = paint.expect("final knockout fill");
    assert_painted(&paint);
    let (control, with_extra_operator) = measured_render(&mut renderer, &with_no_op, u64::MAX);
    assert_eq!(control.expect("same knockout fill with a no-op").data, paint.data);
    assert_eq!(with_extra_operator - spent, 400, "only the extra operator adds work");
    let (exact, charged) = measured_render(&mut renderer, &ending_with_paint, spent);
    assert_eq!(charged, spent);
    assert_eq!(exact.expect("the measured limit fits").data, paint.data);
    let (refused, charged) = measured_render(&mut renderer, &ending_with_paint, spent - 1);
    assert_work_limit(refused, spent - 1);
    assert_eq!(charged, spent - 1);
}

#[test]
fn a_refused_pattern_charge_prevents_the_tile_blits() {
    let cell = b"1 0 0 rg 0 0 4 4 re f";
    let cell_work = 4_096 + cell.len() as u64;
    let pattern = stream(
        "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 5 5] /XStep 5 /YStep 5 /Resources << >>",
        cell,
    );
    let doc = document(
        "/Pattern << /P 5 0 R >>",
        "/Pattern cs /P scn 10 10 30 30 re f",
        &[pattern],
    );
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    let ordinary = renderer.render_page(&doc, 0).expect("ordinary tiling pattern");
    assert_painted(&ordinary);
    let (render, spent) = measured_render(&mut renderer, &doc, u64::MAX);
    assert_eq!(render.expect("measured tiling pattern").data, ordinary.data);
    let completed_work = renderer.tiling_work;
    assert!(completed_work > cell_work, "the fixture must run the tile blits");
    let (exact, charged) = measured_render(&mut renderer, &doc, spent);
    assert_eq!(charged, spent);
    assert_eq!(exact.expect("the measured limit fits").data, ordinary.data);
    assert_eq!(renderer.tiling_work, completed_work);
    let (refused, charged) = measured_render(&mut renderer, &doc, spent - 1);
    assert_work_limit(refused, spent - 1);
    assert_eq!(charged, spent - 1);
    assert_eq!(
        renderer.tiling_work, cell_work,
        "the cell was prepared before the tile charge failed, and no tiles were blitted"
    );
}

/// Two renders of a page take their work from one limit. The one that needs more than the rest fails with no
/// diagnostic, and each later render fails too.
#[test]
fn the_renders_of_a_page_share_the_work_that_the_document_leaves_it() {
    let bytes = document("/XObject << /F 9 0 R >>", &"0 0 9 9 re f /F Do ".repeat(50), &[]);
    let (alone, _, _) = work_run(&bytes, u64::MAX);
    let shared = std::sync::Arc::new(Shared {
        limit: alone + alone / 2,
        used: Default::default(),
    });
    let limits = crate::ResourceLimits::default().with_render_work(shared.clone());
    let doc = PdfDocument::from_bytes_with_limits(bytes.source_bytes().to_vec(), limits).expect("the PDF opens");
    let render = || {
        crate::diagnostics::collect(|| {
            crate::rendering::render_page_without_glyphs(&doc, 0, 72, 64 << 20).map(|(width, ..)| width)
        })
    };

    let (first, _) = render();
    assert_eq!(first.expect("the first render fits"), 100);
    for _ in 0..2 {
        let (refused, diagnostics) = render();
        assert!(
            matches!(
                refused,
                Err(crate::Error::LimitExceeded {
                    limit: "render_work",
                    ..
                })
            ),
            "{refused:?}"
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }
    assert_eq!(*shared.used.lock().unwrap(), [alone, alone / 2, 0]);
}

/// The work of one more draw of an empty form, pattern cell or glyph, and of a picture.
#[test]
fn each_draw_of_a_form_a_pattern_a_glyph_or_a_picture_adds_its_work() {
    let cell = "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 /Resources << >>";
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << >>";
    let font = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 9 9] /FontMatrix [0.1 0 0 0.1 0 0] /FirstChar 97 \
                /LastChar 97 /Widths [9] /Encoding << /Type /Encoding /Differences [97 /a] >> \
                /CharProcs << /a 6 0 R >> /Resources << >> >>";
    let picture = "/Type /XObject /Subtype /Image /Width 1000 /Height 1000 /BitsPerComponent 8 /ColorSpace /DeviceGray";
    let sample = "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray";
    let short: Vec<(&str, u64)> = [
        (
            "a form",
            "/XObject << /X 5 0 R >>",
            "/X Do ",
            vec![stream(form, b"")],
            20_000,
        ),
        (
            "a pattern",
            "/Pattern << /T 5 0 R >>",
            "/Pattern cs /T scn 0 0 1 1 re f ",
            vec![stream(cell, b"")],
            20_000,
        ),
        (
            "a glyph",
            "/Font << /A 5 0 R >>",
            "BT /A 1 Tf (a) Tj ET ",
            vec![font.as_bytes().to_vec(), stream("", b"9 0 d0")],
            20_000,
        ),
        (
            "a picture",
            "/XObject << /X 5 0 R >>",
            "/X Do ",
            vec![stream(picture, b"")],
            5_000_000,
        ),
        (
            "an enlarged picture",
            "/XObject << /X 5 0 R >>",
            "q 100 0 0 100 0 0 cm /X Do Q ",
            vec![stream(sample, b"\xff")],
            1_800_000,
        ),
    ]
    .into_iter()
    .filter_map(|(case, resources, draw, extra, least)| {
        let work = |draws: usize| work_run(&document(resources, &draw.repeat(draws), &extra), u64::MAX).0;
        let each = work(2) - work(1);
        (each < least).then_some((case, each))
    })
    .collect();
    assert!(short.is_empty(), "{short:?}");
}

/// The work of one more draw of other kinds of paint. The page has 10,000 pixels.
#[test]
fn a_kind_of_paint_adds_work_for_each_pixel_or_sample() {
    let cell = "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 5 5] /XStep 5 /YStep 5 /Resources << >>";
    let tint = "/FunctionType 4 /Domain [0 1] /Range [0 1 0 1 0 1 0 1]";
    let overprint = b"<< /Type /ExtGState /OP true /op true /OPM 1 >>".to_vec();
    let picture = |entries: &str| {
        let size = "/Type /XObject /Subtype /Image /Width 1000 /Height 1000";
        vec![stream(&format!("{size} {entries}"), b"")]
    };
    let font = vec![b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec()];
    let letters = format!("BT /F 50 Tf 9 9 Td ({}) Tj ET ", "H".repeat(200));
    let patterned = format!("/Pattern cs /T scn {letters}");
    let single = "BT /F 9 Tf 9 9 Td (H) Tj ET ".repeat(20);
    let short: Vec<(&str, u64)> = [
        (
            "400 tiles",
            "/Pattern << /T 5 0 R >>",
            "/Pattern cs /T scn 0 0 100 100 re f ",
            vec![stream(cell, b"1 0 0 rg 0 0 4 4 re f")],
            1_000_000,
        ),
        (
            "a fill under overprint",
            "/ColorSpace << /S [/Separation /Gold /DeviceCMYK 5 0 R] >> /ExtGState << /G 6 0 R >>",
            "/G gs /S cs 0.5 scn 0 0 100 100 re f 0.7 scn 0 0 100 100 re f ",
            vec![
                stream(tint, b"{ dup 0.2 mul exch dup 0.3 mul exch dup 0.8 mul exch 0.1 mul }"),
                overprint,
            ],
            1_500_000,
        ),
        (
            "a shading",
            "/Shading << /S 5 0 R >>",
            "/S sh ",
            vec![
                b"<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] /Extend [true true] \
                   /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >>"
                    .to_vec(),
            ],
            850_000,
        ),
        (
            "20 shows of one letter",
            "/Font << /F 5 0 R >>",
            &single,
            font.clone(),
            400_000,
        ),
        (
            "20 shows in a knockout group",
            "/Font << /F 5 0 R >> /XObject << /X 6 0 R >>",
            "/X Do ",
            [
                font.clone(),
                vec![stream(
                    "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Group << /S /Transparency /K true >> \
                     /Resources << /Font << /F 5 0 R >> >>",
                    single.as_bytes(),
                )],
            ]
            .concat(),
            4_000_000,
        ),
        (
            "a picture in four inks",
            "/XObject << /X 5 0 R >>",
            "/X Do ",
            picture("/BitsPerComponent 8 /ColorSpace /DeviceCMYK"),
            35_000_000,
        ),
        (
            "a stencil",
            "/XObject << /X 5 0 R >>",
            "/X Do ",
            picture("/BitsPerComponent 1 /ImageMask true"),
            10_000_000,
        ),
        (
            "4 tiles that hold 100 tiles each, twice",
            "/Pattern << /T 5 0 R >>",
            "/Pattern cs /T scn 0 0 100 100 re f ",
            vec![
                stream(
                    "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 50 50] /XStep 50 /YStep 50 \
                     /Resources << /Pattern << /Q 6 0 R >> >>",
                    b"/Pattern cs /Q scn 0 0 50 50 re f /Q scn 0 0 50 50 re f",
                ),
                stream(cell, b"1 0 0 rg 0 0 4 4 re f"),
            ],
            780_000,
        ),
        (
            "a picture with a soft mask",
            "/XObject << /X 5 0 R >>",
            "/X Do ",
            [
                picture("/BitsPerComponent 8 /ColorSpace /DeviceGray /SMask 6 0 R"),
                picture("/BitsPerComponent 8 /ColorSpace /DeviceGray"),
            ]
            .concat(),
            25_000_000,
        ),
        (
            "200 letters under a pattern that holds a letter",
            "/Font << /F 5 0 R >> /Pattern << /T 6 0 R >>",
            &patterned,
            [
                font.clone(),
                vec![stream(
                    "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 50 50] /XStep 50 /YStep 50 /Resources << /Font << /F 5 0 R >> >>",
                    b"BT /F 9 Tf (H) Tj ET",
                )],
            ]
            .concat(),
            10_000_000,
        ),
        (
            "a dashed outline of letters",
            "/Font << /F 5 0 R >>",
            "BT /F 90 Tf 1 Tr 0.01 w [0.02 0.02] 0 d 0 9 Td (HHHH) Tj ET ",
            font.clone(),
            10_000_000,
        ),
        (
            "a letter that clips",
            "/Font << /F 5 0 R >>",
            "q BT /F 9 Tf 7 Tr 9 9 Td (H) Tj ET Q ",
            font.clone(),
            250_000,
        ),
        (
            "a letter under a soft mask",
            "/Font << /F 5 0 R >> /ExtGState << /G 6 0 R >>",
            "q /G gs BT /F 90 Tf 9 9 Td (H) Tj ET Q ",
            [
                font.clone(),
                vec![
                    b"<< /Type /ExtGState /SMask << /S /Luminosity /G 7 0 R >> >>".to_vec(),
                    stream("/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Group << /S /Transparency /CS /DeviceGray >>", b"1 g 0 0 100 100 re f"),
                ],
            ]
            .concat(),
            250_000,
        ),
        (
            "a JBIG2 picture",
            "/XObject << /X 5 0 R >>",
            "/X Do ",
            picture("/BitsPerComponent 1 /ColorSpace /DeviceGray /Filter /JBIG2Decode"),
            10_000_000,
        ),
        (
            "a picture behind a predictor",
            "/XObject << /X 5 0 R >>",
            "/X Do ",
            picture(
                "/BitsPerComponent 8 /ColorSpace /DeviceRGB /Filter /FlateDecode \
                 /DecodeParms << /Predictor 15 /Colors 3 /Columns 1000 >>",
            ),
            15_000_000,
        ),
        (
            "a JPEG picture in an ICC space",
            "/XObject << /X 5 0 R >>",
            "/X Do ",
            [
                picture("/BitsPerComponent 8 /ColorSpace [/ICCBased 6 0 R] /Filter /DCTDecode"),
                vec![stream("/N 3 /Alternate /DeviceRGB", b"")],
            ]
            .concat(),
            20_000_000,
        ),
        (
            "a picture in an ICC space of four inks",
            "/XObject << /X 5 0 R >>",
            "/X Do ",
            [
                picture("/BitsPerComponent 8 /ColorSpace [/ICCBased 6 0 R]"),
                vec![stream("/N 4 /Alternate /DeviceCMYK", b"")],
            ]
            .concat(),
            35_000_000,
        ),
    ]
    .into_iter()
    .filter_map(|(case, resources, draw, extra, least)| {
        let work = |draws: usize| work_run(&document(resources, &draw.repeat(draws), &extra), u64::MAX).0;
        let each = work(2) - work(1);
        (each < least).then_some((case, each))
    })
    .collect();
    assert!(short.is_empty(), "{short:?}");
}

#[test]
fn visible_large_glyphs_add_work_for_their_outlines() {
    let font = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec();
    let row = format!("({}) Tj 0 -60 Td ", "H".repeat(20));
    let letters = format!("BT /F 60 Tf 12 552 Td {}ET ", row.repeat(10));
    let work = |draws| {
        let doc = document_with_page_size(
            [920, 620],
            "",
            "/Font << /F 5 0 R >>",
            &letters.repeat(draws),
            std::slice::from_ref(&font),
        );
        work_run(&doc, u64::MAX).0
    };
    let each = work(2) - work(1);
    assert!(each >= 7_000_000, "200 visible 60-point letters added {each} work");
}

/// The page draws one form 1,000 times.
#[test]
fn a_render_ends_at_its_limit_of_work() {
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << >>",
        b"0 0 9 9 re f",
    );
    let forms = document("/XObject << /F 5 0 R >>", &"/F Do ".repeat(1_000), &[form]);
    let (work, paints, over) = work_run(&forms, 10_000_000);
    assert!(over);
    assert_eq!(work, 10_000_000);
    assert!((100..1_000).contains(&paints), "{paints} paints");

    let doc = document("", "0 0 9 9 re f", &[]);
    let (work, paints, over) = work_run(&doc, u64::MAX);
    assert_eq!((paints, over), (1, false));
    assert_eq!(work_run(&doc, work), (work, 1, false));
    assert!(work_run(&doc, work - 1).2);
}
