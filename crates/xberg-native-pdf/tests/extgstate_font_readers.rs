//! An ExtGState `/Font` (ISO 32000-1 Table 58) in the readers beside the page renderer and the
//! extractor (#4296, #4297, #4298), and its ordering against `Tf` (#4299).

mod common;

use common::build_pdf_from_objects;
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

/// Redacts a box over the last glyph of `SECRET` as the extractor places it, and returns the
/// number of glyphs removed and the rewritten stream.
fn redact_last_glyph(content: &str, resources: &str) -> (usize, String) {
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";
    let doc = open(page(
        content,
        resources,
        vec![(5, font.to_string()), (7, font.to_string())],
    ));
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
    let page_fonts = resources
        .as_dict()
        .and_then(|resources| resources.get("Font"))
        .and_then(|fonts| fonts.as_dict().cloned())
        .unwrap_or_default()
        .into_iter()
        .map(|(name, font)| (name, doc.get_or_load_font_for_rendering(&font).expect("font loads")))
        .collect();
    let metrics = FontInfoMetrics::new(page_fonts).with_ext_g_states(&doc, &resources);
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
        assert!(!out.contains("SECRET"), "{content}: {out}");
    }
}

#[test]
fn redaction_restores_the_font_an_ext_g_state_replaced_inside_q() {
    let resources = "/Font << /F1 7 0 R >> /ExtGState << /GS0 << /Font [5 0 R 1] >> >>";
    let content = "BT /F1 24 Tf ET q /GS0 gs Q BT 20 100 Td (SECRET) Tj ET";
    let (removed, out) = redact_last_glyph(content, resources);
    assert_eq!(removed, 1, "{out}");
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
