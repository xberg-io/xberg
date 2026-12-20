//! An ExtGState `/Font` (ISO 32000-1 Table 58) in the readers beside the page renderer and the
//! extractor (#4296, #4297, #4298), and its ordering against `Tf` (#4299).

mod common;

use common::build_pdf_from_objects;
use std::collections::HashMap;
use std::sync::Arc;
use xberg_native_pdf::fonts::FontInfo;
use xberg_native_pdf::object::Object;
use xberg_native_pdf::rendering::{RenderOptions, render_page, render_separations};
use xberg_native_pdf::{
    FontInfoMetrics, PdfDocument, RedactionOptions, RedactionRegion, RegionSet, redact_content_stream,
};

/// Font 5 reads `ABC` as `XYZ`, font 7 as `PQR`.
fn helvetica(id: u32, letters: &str) -> (u32, String) {
    (
        id,
        format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [65 {letters}] >> >>"
        ),
    )
}

fn stream(id: u32, dict: &str, content: &str) -> (u32, String) {
    (
        id,
        format!("<< {dict} /Length {} >>\nstream\n{content}\nendstream", content.len()),
    )
}

/// A one-page PDF with `resources` as the page's resource dictionary body.
fn page(content: &str, resources: &str, extra: Vec<(u32, String)>) -> Vec<u8> {
    let mut objects = vec![
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 150] /Contents 4 0 R /Resources << {resources} >> >>"
            ),
        ),
        stream(4, "", content),
    ];
    objects.extend(extra);
    build_pdf_from_objects(&objects)
}

/// [`page`] with `annots` (references) as the page's `/Annots`.
fn page_with_annots(content: &str, resources: &str, annots: &str, extra: Vec<(u32, String)>) -> Vec<u8> {
    let mut objects = vec![
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 150] /Contents 4 0 R /Annots [{annots}] \
                 /Resources << {resources} >> >>"
            ),
        ),
        stream(4, "", content),
    ];
    objects.extend(extra);
    build_pdf_from_objects(&objects)
}

/// `/GS0` selects font 5 at `size`; `/F1` is font 7.
fn two_font_page(content: &str, size: u32) -> Vec<u8> {
    page(
        content,
        &format!("/Font << /F1 7 0 R >> /ExtGState << /GS0 << /Font [5 0 R {size}] >> >>"),
        vec![helvetica(5, "/X /Y /Z"), helvetica(7, "/P /Q /R")],
    )
}

fn open(bytes: Vec<u8>) -> PdfDocument {
    PdfDocument::from_bytes(bytes).expect("fixture parses")
}

fn raster(bytes: Vec<u8>) -> Vec<u8> {
    render_page(&open(bytes), 0, &RenderOptions::default().as_raw())
        .expect("page renders")
        .data
}

fn words(bytes: Vec<u8>) -> String {
    let text = open(bytes).extract_text(0).expect("page extracts");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn separation_plates_take_the_ext_g_state_font_like_tf() {
    let plates = |content: &str, resources: &str| {
        let bytes = page(content, resources, vec![helvetica(5, "/X /Y /Z")]);
        render_separations(&open(bytes), 0, 72)
            .expect("separations render")
            .into_iter()
            .map(|plate| (plate.ink_name, plate.data))
            .collect::<Vec<_>>()
    };
    let via_gs = plates(
        "0 0 0 1 k /GS0 gs BT 20 60 Td (ABC) Tj (ABC) Tj ET",
        "/ExtGState << /GS0 << /Font [5 0 R 24] >> >>",
    );
    let via_tf = plates(
        "0 0 0 1 k BT /F1 24 Tf 20 60 Td (ABC) Tj (ABC) Tj ET",
        "/Font << /F1 5 0 R >>",
    );
    assert!(
        via_tf.iter().any(|(_, data)| data.iter().any(|&value| value != 0)),
        "the control paints a plate"
    );
    assert_eq!(via_gs, via_tf);
}

#[test]
fn small_text_probe_takes_a_font_selected_only_by_ext_g_state() {
    let text = "A long line of small painted letters that qualifies";
    let probe = |content: String, state: &str| {
        let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";
        let bytes = page(
            &content,
            &format!("/ExtGState << /GS0 << {state} >> >>"),
            vec![(5, font.to_string())],
        );
        open(bytes).has_small_painted_text_for_ocr()
    };
    assert!(probe(format!("/GS0 gs BT 20 60 Td ({text}) Tj ET"), "/Font [5 0 R 3]"));
    assert!(probe(format!("BT /GS0 gs 20 60 Td ({text}) Tj ET"), "/Font [5 0 R 3]"));
    assert!(
        !probe(format!("/GS0 gs BT 20 60 Td ({text}) Tj ET"), "/Font [5 0 R 24]"),
        "text above the small size does not qualify"
    );
    assert!(!probe(format!("/GS0 gs BT 20 60 Td ({text}) Tj ET"), "/ca 1"));
}

/// The fonts of the `/Font` entry of `resources`, loaded.
fn page_fonts(doc: &PdfDocument, resources: &Object) -> HashMap<String, Arc<FontInfo>> {
    resources
        .as_dict()
        .and_then(|resources| resources.get("Font"))
        .and_then(|fonts| fonts.as_dict().cloned())
        .unwrap_or_default()
        .into_iter()
        .map(|(name, font)| (name, doc.get_or_load_font_for_rendering(&font).expect("font loads")))
        .collect()
}

/// Redacts a box over the last glyph of `SECRET` as the extractor places it, and returns the
/// number of glyphs removed and the rewritten stream.
fn redact_last_glyph(content: &str, resources: &str) -> (usize, String) {
    // Font 7 advances twice as far as font 5, so measuring with the wrong one moves the box.
    let font = |advance: u32| {
        format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding \
             /FirstChar 32 /LastChar 90 /Widths [{}] >>",
            vec![advance.to_string(); 59].join(" ")
        )
    };
    let doc = open(page(content, resources, vec![(5, font(500)), (7, font(1000))]));
    let chars = doc.extract_chars(0).expect("chars extract");
    let last = chars.iter().rfind(|c| c.char == 'T').expect("the word ends in T");
    let mut regions = RegionSet::new(0);
    regions.push(RedactionRegion::from_rect(
        last.bbox.x + last.bbox.width * 0.5,
        last.bbox.y,
        last.bbox.x + last.bbox.width * 0.6,
        last.bbox.y + last.bbox.height,
        None,
    ));
    let resources = doc.get_page_resources(0).expect("page resources");
    let metrics = FontInfoMetrics::new(page_fonts(&doc, &resources)).with_ext_g_states(&doc, &resources);
    let (out, report) = redact_content_stream(content.as_bytes(), &regions, &RedactionOptions::default(), &metrics)
        .expect("redaction runs");
    (report.glyphs_removed, String::from_utf8_lossy(&out).into_owned())
}

#[test]
fn redaction_measures_glyphs_with_the_ext_g_state_font() {
    let states = "/ExtGState << /GS0 << /Font [5 0 R 24] >> >>";
    let with_f1 = format!("/Font << /F1 7 0 R >> {states}");
    for (content, resources) in [
        ("/GS0 gs BT 20 100 Td (SECRET) Tj ET", states),
        ("BT /F1 1 Tf ET /GS0 gs BT 20 100 Td (SECRET) Tj ET", with_f1.as_str()),
    ] {
        let (removed, out) = redact_last_glyph(content, resources);
        assert_eq!(removed, 1, "{content}: {out}");
        assert!(out.contains("(SECRE)"), "{content}: {out}");
    }
}

#[test]
fn redaction_restores_the_font_an_ext_g_state_replaced_inside_q() {
    let resources = "/Font << /F1 7 0 R >> /ExtGState << /GS0 << /Font [5 0 R 1] >> >>";
    let content = "BT /F1 24 Tf ET q /GS0 gs Q BT 20 100 Td (SECRET) Tj ET";
    let (removed, out) = redact_last_glyph(content, resources);
    assert_eq!(removed, 1, "{out}");
    assert!(out.contains("(SECRE)"), "{out}");
}

#[test]
fn redaction_refuses_a_stream_that_nests_q_past_the_text_state_stack() {
    let resources = "/Font << /F1 7 0 R >>";
    let content = format!("{}BT /F1 12 Tf 20 100 Td (SECRET) Tj ET", "q ".repeat(257));
    let doc = open(page(&content, resources, vec![helvetica(7, "/P /Q /R")]));
    let mut regions = RegionSet::new(0);
    regions.push(RedactionRegion::from_rect(0.0, 0.0, 200.0, 150.0, None));
    let page_resources = doc.get_page_resources(0).expect("page resources");
    let metrics = FontInfoMetrics::new(page_fonts(&doc, &page_resources));
    let error = redact_content_stream(content.as_bytes(), &regions, &RedactionOptions::default(), &metrics)
        .expect_err("a stream nesting q 257 deep is refused, not redacted");
    assert!(error.to_string().contains("nests q too deeply"), "{error}");
}

/// `content` with enough path painting at the marker `|` to take the large-stream path.
fn padded(content: &str) -> (String, String) {
    let filler: String = (0..14_000)
        .map(|i| format!("{}.0 {}.0 m {}.0 {}.0 l n\n", i % 190, i % 140, i % 97, i % 89))
        .collect();
    assert!(filler.len() > 256 * 1024, "the filler passes the prescan threshold");
    (content.replace('|', ""), content.replace('|', &filler))
}

#[test]
fn large_stream_extracts_the_same_text_as_a_small_one_under_ext_g_state_fonts() {
    for (content, expected) in [
        ("/GS0 gs | BT 20 100 Td (ABC) Tj ET", "XYZ"),
        ("/GS#30 gs | BT 20 100 Td (ABC) Tj ET", "XYZ"),
        ("BT /F1 12 Tf ET /GS0 gs | BT 20 100 Td (ABC) Tj ET", "XYZ"),
        ("/GS0 gs BT /F1 12 Tf ET | BT 20 100 Td (ABC) Tj ET", "PQR"),
        ("/F1 12 Tf q /GS0 gs Q | BT 20 100 Td (ABC) Tj ET", "PQR"),
        ("/F1 12 Tf q /GS0 gs | BT 20 100 Td (ABC) Tj ET Q", "XYZ"),
        ("BT /F1 12 Tf ET /GS0 gs BT 20 100 Td (ABC) Tj ET |", "XYZ"),
        ("/GS0 gs BT 20 100 Td (ABC) Tj ET |", "XYZ"),
        ("/GS#30 gs BT 20 100 Td (ABC) Tj ET |", "XYZ"),
        ("/F1 12 Tf /GS0 gs BT 20 100 Td (ABC) Tj ET |", "XYZ"),
        ("/F1 12 Tf BT 20 100 Td (ABC) Tj ET |", "PQR"),
        ("/F#31 12 Tf BT 20 100 Td (ABC) Tj ET |", "PQR"),
        ("BT /F#31 12 Tf ET | BT 20 100 Td (ABC) Tj ET", "PQR"),
    ] {
        let (small, large) = padded(content);
        assert_eq!(words(two_font_page(&small, 12)), expected, "small: {content}");
        assert_eq!(words(two_font_page(&large, 12)), expected, "large: {content}");
    }
}

#[test]
fn a_large_stream_keeps_the_marked_content_scope_of_a_region_when_a_font_stands_outside_it() {
    let content = format!(
        "/F1 12 Tf q /Span << /ActualText (replacement) >> BDC {}BT /F1 12 Tf 20 60 Td (x) Tj ET EMC Q |",
        " ".repeat(300)
    );
    let (small, large) = padded(&content);
    assert_eq!(words(two_font_page(&small, 12)), "replacement");
    assert_eq!(words(two_font_page(&large, 12)), "replacement");
}

#[test]
fn redaction_refuses_a_type3_font_whose_matrix_the_metrics_cannot_represent() {
    let type3 = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 10 10] /FontMatrix [1 0 0 1 0 0] \
                 /CharProcs << >> /Encoding << /Type /Encoding /Differences [65 /A /B] >> \
                 /FirstChar 65 /LastChar 66 /Widths [10 10] >>";
    for (content, resources) in [
        (
            "/GS0 gs BT 100 100 Td (AB) Tj ET",
            "/ExtGState << /GS0 << /Font [5 0 R 1] >> >>",
        ),
        ("BT /F1 1 Tf 100 100 Td (AB) Tj ET", "/Font << /F1 5 0 R >>"),
    ] {
        let doc = open(page(content, resources, vec![(5, type3.to_string())]));
        let resources = doc.get_page_resources(0).expect("page resources");
        let metrics = FontInfoMetrics::new(page_fonts(&doc, &resources)).with_ext_g_states(&doc, &resources);
        let mut regions = RegionSet::new(0);
        regions.push(RedactionRegion::from_rect(110.0, 99.0, 120.0, 101.0, None));
        let result = redact_content_stream(content.as_bytes(), &regions, &RedactionOptions::default(), &metrics);
        assert!(result.is_err(), "{content}: {result:?}");
    }
}

#[test]
fn ext_g_state_font_and_tf_apply_in_stream_order() {
    for (content, control) in [
        (
            "BT /F1 12 Tf /GS0 gs 20 60 Td (ABC) Tj ET",
            "BT /F2 24 Tf 20 60 Td (ABC) Tj ET",
        ),
        (
            "/GS0 gs BT /F1 12 Tf 20 60 Td (ABC) Tj ET",
            "BT /F1 12 Tf 20 60 Td (ABC) Tj ET",
        ),
        (
            "/F1 12 Tf q /GS0 gs BT 20 100 Td (ABC) Tj ET Q BT 20 40 Td (ABC) Tj ET",
            "BT /F2 24 Tf 20 100 Td (ABC) Tj ET BT /F1 12 Tf 20 40 Td (ABC) Tj ET",
        ),
    ] {
        let resources = "/Font << /F1 7 0 R /F2 5 0 R >> /ExtGState << /GS0 << /Font [5 0 R 24] >> >>";
        let fonts = || vec![helvetica(5, "/X /Y /Z"), helvetica(7, "/P /Q /R")];
        let via_gs = page(content, resources, fonts());
        let via_tf = page(control, resources, fonts());
        assert_eq!(raster(via_gs.clone()), raster(via_tf.clone()), "{content}");
        assert_eq!(words(via_gs), words(via_tf), "{content}");
    }
}

#[test]
fn a_form_reads_gs_from_its_own_resources() {
    let form = |content: &str| {
        stream(
            9,
            "/Type /XObject /Subtype /Form /BBox [0 0 200 150] \
             /Resources << /Font << /F1 7 0 R >> /ExtGState << /GS0 << /Font [7 0 R 24] >> >> >>",
            content,
        )
    };
    let build = |form_content: &str| {
        page(
            "/GS0 gs /Fm Do",
            "/XObject << /Fm 9 0 R >> /ExtGState << /GS0 << /Font [5 0 R 24] >> >>",
            vec![helvetica(5, "/X /Y /Z"), helvetica(7, "/P /Q /R"), form(form_content)],
        )
    };
    let via_gs = build("/GS0 gs BT 20 60 Td (ABC) Tj ET");
    let via_tf = build("BT /F1 24 Tf 20 60 Td (ABC) Tj ET");
    assert_eq!(words(via_gs.clone()), "PQR");
    assert_eq!(raster(via_gs), raster(via_tf));
}

#[test]
fn text_selected_only_by_an_indirect_ext_g_state_is_not_taken_for_a_text_free_page() {
    let bytes = page(
        "/GS0 gs BT 20 60 Td (ABC) Tj ET",
        "/ExtGState << /GS0 8 0 R >>",
        vec![helvetica(5, "/X /Y /Z"), (8, "<< /Font [5 0 R 24] >>".to_string())],
    );
    assert_eq!(words(bytes), "XYZ");
}

/// The document font cache holds 512 fonts, so a form with more than that evicts the font the page
/// selected, and a pattern cell that names it loads it again as a second object.
#[test]
fn an_ext_g_state_type3_font_still_paints_after_a_nested_scope_reloads_it() {
    let others: Vec<u32> = (100..700).collect();
    let fonts: String = others.iter().map(|id| format!("/O{id} {id} 0 R ")).collect();
    let build = |cell: &str| {
        let mut extra = vec![
            (
                5,
                "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
                 /CharProcs << /A 6 0 R >> /Encoding << /Type /Encoding /Differences [65 /A] >> \
                 /FirstChar 65 /LastChar 65 /Widths [1000] >>"
                    .to_string(),
            ),
            stream(6, "", "1000 0 d0 0 0 1000 1000 re f"),
            stream(
                8,
                &format!("/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << /Font << {fonts}>> >>"),
                "",
            ),
            stream(
                9,
                "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 \
                 /Resources << /Font << /~gs#205#200 5 0 R >> /ExtGState << /GS0 << /Font [5 0 R 40] >> >> >>",
                cell,
            ),
        ];
        extra.extend(others.iter().map(|&id| helvetica(id, "/X")));
        page(
            "/GS0 gs /Fm Do q /Pattern cs /P0 scn 0 0 10 10 re f Q 0 g BT 100 60 Td (A) Tj ET",
            "/ExtGState << /GS0 << /Font [5 0 R 40] >> >> /XObject << /Fm 8 0 R >> /Pattern << /P0 9 0 R >>",
            extra,
        )
    };
    let without_gs = raster(build("0 0 5 5 re f"));
    assert!(
        without_gs.chunks(4).filter(|pixel| pixel[0] < 128).count() > 1000,
        "the control paints the glyph"
    );
    assert_eq!(raster(build("/GS0 gs 0 0 5 5 re f")), without_gs);
}

/// Form 8 loads 600 fonts, which evicts the Type 3 font `/GS0` selects from the document's font
/// cache of 512; a scope that names the font under the key the renderer gives an ExtGState font
/// (`~gs 5 0`) then loads it again as a second object.
fn evicting_objects() -> Vec<(u32, String)> {
    let ids: Vec<u32> = (100..700).collect();
    let fonts: String = ids.iter().map(|id| format!("/O{id} {id} 0 R ")).collect();
    let mut objects = vec![
        (
            5,
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
             /CharProcs << /A 6 0 R >> /Encoding << /Type /Encoding /Differences [65 /A] >> \
             /FirstChar 65 /LastChar 65 /Widths [1000] >>"
                .to_string(),
        ),
        stream(6, "", "1000 0 d0 0 0 1000 1000 re f"),
        stream(
            8,
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << /Font << {fonts}>> >>"),
            "",
        ),
    ];
    objects.extend(ids.iter().map(|&id| helvetica(id, "/X")));
    objects
}

const GS0: &str = "/ExtGState << /GS0 << /Font [5 0 R 40] >> >>";
const SELECTED_KEY_FONT: &str = "/Font << /~gs#205#200 5 0 R >>";

fn dark_pixels(raster: &[u8]) -> usize {
    raster.chunks(4).filter(|pixel| pixel[0] < 128).count()
}

/// The page selects the Type 3 font only through `/GS0`. A nested scope that names it again after
/// the eviction, and selects `/GS0` itself, holds a second object of it; the page's font paints
/// afterwards only if the scope puts the page's own font record back.
fn assert_scope_keeps_the_page_ext_g_state_font(build: impl Fn(&str) -> Vec<u8>) {
    let control = raster(build(""));
    assert!(dark_pixels(&control) > 1000, "the control paints the glyph");
    assert_eq!(raster(build("/GS0 gs ")), control);
}

#[test]
fn an_ext_g_state_font_still_paints_after_a_form_selects_it_again() {
    assert_scope_keeps_the_page_ext_g_state_font(|inner| {
        let mut extra = evicting_objects();
        extra.push(stream(
            10,
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << {SELECTED_KEY_FONT} {GS0} >>"),
            inner,
        ));
        page(
            "/GS0 gs /Evict Do /Fm Do 0 g BT 100 60 Td (A) Tj ET",
            &format!("{GS0} /XObject << /Evict 8 0 R /Fm 10 0 R >>"),
            extra,
        )
    });
}

#[test]
fn an_ext_g_state_font_still_paints_after_an_annotation_selects_it_again() {
    // The second annotation shows text with the key's font and no resources of its own, so what
    // it paints is what the first one left in the renderer.
    assert_scope_keeps_the_page_ext_g_state_font(|inner| {
        let mut extra = evicting_objects();
        let appearance = |id: u32, resources: &str, content: &str| {
            stream(
                id,
                &format!("/Type /XObject /Subtype /Form /BBox [0 0 40 40] {resources}"),
                content,
            )
        };
        extra.push(appearance(
            10,
            &format!("/Resources << {SELECTED_KEY_FONT} {GS0} >>"),
            inner,
        ));
        extra.push(appearance(11, "", "0 g BT /~gs#205#200 40 Tf (A) Tj ET"));
        for (id, rect, appearance) in [(12, "[0 0 1 1]", 10), (13, "[100 60 140 100]", 11)] {
            extra.push((
                id,
                format!("<< /Type /Annot /Subtype /Widget /Rect {rect} /F 4 /AP << /N {appearance} 0 R >> >>"),
            ));
        }
        page_with_annots(
            "/GS0 gs /Evict Do",
            &format!("{GS0} /XObject << /Evict 8 0 R >>"),
            "12 0 R 13 0 R",
            extra,
        )
    });
}

#[test]
fn an_ext_g_state_font_still_paints_after_a_type3_glyph_selects_it_again() {
    assert_scope_keeps_the_page_ext_g_state_font(|inner| {
        let mut extra = evicting_objects();
        extra.push((
            11,
            format!(
                "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 10 10] /FontMatrix [0.001 0 0 0.001 0 0] \
                 /CharProcs << /A 12 0 R >> /Encoding << /Type /Encoding /Differences [65 /A] >> \
                 /FirstChar 65 /LastChar 65 /Widths [1000] /Resources << {SELECTED_KEY_FONT} {GS0} >> >>"
            ),
        ));
        extra.push(stream(12, "", &format!("1000 0 d0 {inner}0 0 1 1 re f")));
        page(
            "/GS0 gs /Evict Do q BT /T 10 Tf 0 0 Td (A) Tj ET Q 0 g BT 100 60 Td (A) Tj ET",
            &format!("/Font << /T 11 0 R >> {GS0} /XObject << /Evict 8 0 R >>"),
            extra,
        )
    });
}
