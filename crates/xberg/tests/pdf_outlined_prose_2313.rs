#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

mod helpers;

use xberg::core::config::PdfConfig;
use xberg::{ExtractInput, ExtractionConfig, OcrConfig};

// Synthetic 12pt DejaVu Sans glyph outlines, placed as five rows on a Letter page. ~keep
const OUTLINED: &[u8] = include_bytes!("fixtures/ocr/outlined_prose_2313.pdf");
const SINGLE_OUTLINE: &[u8] = include_bytes!("fixtures/ocr/outlined_caption_2313.pdf");
const RASTER_PROSE: &[u8] = include_bytes!("fixtures/ocr/raster_prose_stubs_2313.pdf");
const RASTER_CAPTION: &[u8] = include_bytes!("fixtures/ocr/raster_caption_stubs_2313.pdf");
// MuPDF 1.28.6 embeds the same source pixels with a generated D50/2.2 Gray ICC profile. ~keep
const ICC_RASTER_PROSE: &[u8] = include_bytes!("fixtures/ocr/raster_prose_icc_stubs_2313.pdf");
const HEADER: &str = "Minutes of the municipal library planning committee and public consultation working group";
const PROSE: [&str; 5] = [
    "The committee met on Tuesday to review the plans for the library.",
    "Members asked about the schedule, budget, and planned parking.",
    "The architect said work would start after the winter season ends.",
    "A vote is planned for the next regular meeting of the council.",
    "Residents may send written comments before the end of the month.",
];

fn lines_with_stubs() -> Vec<&'static str> {
    std::iter::once(HEADER).chain(PROSE).chain(["Page 7"]).collect()
}

fn text_lines(document: &xberg::ExtractedDocument) -> Vec<&str> {
    document
        .content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect()
}

async fn read(pdf: &[u8], force_ocr: bool, fallback: Option<bool>) -> xberg::ExtractedDocument {
    read_with(pdf, force_ocr, fallback, None).await
}

async fn read_with(
    pdf: &[u8],
    force_ocr: bool,
    fallback: Option<bool>,
    pdf_options: Option<PdfConfig>,
) -> xberg::ExtractedDocument {
    let output = xberg::extract(
        ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None),
        &ExtractionConfig {
            ocr_mode: if force_ocr {
                xberg::OcrMode::Force
            } else {
                xberg::OcrMode::Auto
            },
            ocr_near_empty_fallback: fallback,
            use_cache: false,
            ocr: Some(OcrConfig::default()),
            pdf_options,
            ..Default::default()
        },
    )
    .await
    .expect("extract outlined-prose control");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    let [document] = <[_; 1]>::try_from(output.results).unwrap();
    document
}

#[tokio::test]
async fn auto_ocr_recovers_outline_only_paragraphs_between_native_stubs() {
    let expected = std::iter::once(HEADER)
        .chain(PROSE)
        .chain(std::iter::once("Page 7"))
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>();
    for force in [true, false] {
        let document = read(OUTLINED, force, None).await;
        let expected_method = if force {
            xberg::types::ExtractionMethod::Ocr
        } else {
            xberg::types::ExtractionMethod::Mixed
        };
        assert_eq!(document.extraction_method, Some(expected_method));
        assert_eq!(
            document.content.split_whitespace().collect::<Vec<_>>(),
            expected,
            "all five outlined lines and both native stubs with force_ocr={force}"
        );
    }
}

#[tokio::test]
async fn page_raster_prose_recovers_between_visible_native_stubs() {
    let expected: Vec<_> = std::iter::once(HEADER)
        .chain(PROSE)
        .chain(std::iter::once("Page 7"))
        .flat_map(str::split_whitespace)
        .collect();
    for (force, method) in [
        (true, xberg::types::ExtractionMethod::Ocr),
        (false, xberg::types::ExtractionMethod::Mixed),
    ] {
        let document = read(RASTER_PROSE, force, None).await;
        assert_eq!(
            document.content.split_whitespace().collect::<Vec<_>>(),
            expected,
            "five raster-only lines and both independently painted native stubs with force_ocr={force}"
        );
        assert_eq!(document.extraction_method, Some(method));
    }

    let disabled = read(RASTER_PROSE, false, Some(false)).await;
    assert_eq!(disabled.content.trim(), format!("{HEADER}\n\nPage 7"));
    assert!(!disabled.metadata.ocr_used);
}

#[tokio::test]
async fn mupdf_icc_gray_raster_recovers_the_same_prose_and_native_stubs() {
    use sha2::{Digest, Sha256};
    use xberg_native_pdf::rendering::{RenderOptions, render_page};

    assert_eq!(
        hex::encode(Sha256::digest(ICC_RASTER_PROSE)),
        "5e72cb0a4a963583468c87a60a8b99f1865d7a7bfc67aafbe961bdc52b5dff3f"
    );
    let render = |pdf: &[u8]| {
        let document = xberg_native_pdf::PdfDocument::from_bytes(pdf.to_vec()).unwrap();
        render_page(&document, 0, &RenderOptions::with_dpi(150)).unwrap()
    };
    let plain = render(RASTER_PROSE);
    let icc = render(ICC_RASTER_PROSE);
    assert_eq!((icc.width, icc.height), (1275, 1650));
    assert_eq!((icc.width, icc.height), (plain.width, plain.height));
    assert!(
        icc.data == plain.data,
        "ICC and DeviceGray must paint the same Native raster"
    );

    let expected: Vec<_> = std::iter::once(HEADER)
        .chain(PROSE)
        .chain(std::iter::once("Page 7"))
        .flat_map(str::split_whitespace)
        .collect();
    let forced = read(ICC_RASTER_PROSE, true, None).await;
    assert_eq!(forced.content.split_whitespace().collect::<Vec<_>>(), expected);
    let automatic = read(ICC_RASTER_PROSE, false, None).await;
    assert_eq!(automatic.content.split_whitespace().collect::<Vec<_>>(), expected);
    assert_eq!(automatic.extraction_method, Some(xberg::types::ExtractionMethod::Mixed));
}

#[tokio::test]
async fn a_raster_with_an_explicit_icc_range_is_read_from_the_rendered_page() {
    let mut pdf = lopdf::Document::load_mem(ICC_RASTER_PROSE).unwrap();
    let profile = pdf.get_object_mut((5, 0)).unwrap().as_stream_mut().unwrap();
    assert_eq!(profile.dict.get(b"N").and_then(lopdf::Object::as_i64).unwrap(), 1);
    profile
        .dict
        .set("Range", vec![lopdf::Object::from(0), lopdf::Object::from(1)]);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();

    // The send rule measures the rendered page, so the picture is read whatever its profile says. ~keep
    let automatic = read(&bytes, false, None).await;
    let mut expected = lines_with_stubs();
    // The read of this page misses the last period. ~keep
    expected[PROSE.len()] = PROSE[PROSE.len() - 1].trim_end_matches('.');
    assert_eq!(text_lines(&automatic), expected);
    assert_eq!(automatic.extraction_method, Some(xberg::types::ExtractionMethod::Mixed));
}

#[tokio::test]
async fn page_raster_figure_and_caption_keep_visible_native_stubs() {
    let document = read(RASTER_CAPTION, false, None).await;
    assert_eq!(document.content.trim(), format!("{HEADER}\n\nPage 7"));
    assert_eq!(document.extraction_method, Some(xberg::types::ExtractionMethod::Native));
    assert!(!document.metadata.ocr_used);
}

#[tokio::test]
async fn explicit_fallback_opt_out_keeps_the_native_stubs() {
    let document = read(OUTLINED, false, Some(false)).await;
    assert_eq!(document.content.trim(), format!("{HEADER}\n\nPage 7"));
    assert!(!document.metadata.ocr_used);
}

#[tokio::test]
async fn a_single_outlined_caption_leaves_native_text_untouched() {
    let document = read(SINGLE_OUTLINE, false, None).await;
    assert_eq!(document.content.trim(), format!("{HEADER}\n\nPage 7"));
    assert!(!document.metadata.ocr_used);
}

/// The page paints the prose and the page number. The text layer holds a heading that the read lacks.
/// The page keeps every prose line the read found and gains the heading once.
fn assert_keeps_read_and_heading(document: &xberg::ExtractedDocument) {
    assert!(PROSE.iter().all(|line| document.content.contains(line)));
    assert!(document.content.contains("Page 7"));
    assert_eq!(document.content.matches(HEADER).count(), 1);
    assert!(document.metadata.ocr_used);
}

#[tokio::test]
async fn an_ocr_read_that_loses_the_native_heading_keeps_the_read_and_gains_the_heading() {
    let mut pdf = lopdf::Document::load_mem(OUTLINED).expect("load outlined prose fixture");
    let page = pdf.get_pages()[&1];
    let [stream] = <[_; 1]>::try_from(pdf.get_page_contents(page)).expect("one content stream");
    let content = String::from_utf8(pdf.get_page_content(page)).expect("ASCII PDF drawing commands");
    let edited = content
        .replacen("f\nBT", "f\n1 g BT", 1)
        .replace("(Page 7) Tj", "0 g (Page 7) Tj");
    assert_ne!(content, edited);
    pdf.get_object_mut(stream)
        .unwrap()
        .as_stream_mut()
        .unwrap()
        .set_plain_content(edited.into_bytes());
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("serialize invisible-heading control");

    // White text over no painted content is dropped since f69c1cd53b; keep it so the native
    // page still holds the heading that OCR cannot see. ~keep
    let keep_white_text = || {
        Some(PdfConfig {
            keep_white_text: true,
            ..Default::default()
        })
    };
    let forced = read_with(&bytes, true, None, keep_white_text()).await;
    assert!(!forced.content.contains(HEADER));
    assert!(PROSE.iter().all(|line| forced.content.contains(line)));

    // The page paints the five prose lines (the forced read above holds them), and only the text layer holds
    // the heading. The read keeps the page and the heading follows it, so neither is lost. ~keep
    let automatic = read_with(&bytes, false, None, keep_white_text()).await;
    assert_keeps_read_and_heading(&automatic);
}

#[tokio::test]
async fn auto_ocr_keeps_an_opted_in_short_white_heading_below_the_margin() {
    let heading = "Ledger heading";
    let mut pdf = lopdf::Document::load_mem(OUTLINED).expect("load outlined prose fixture");
    let page = pdf.get_pages()[&1];
    let [stream] = <[_; 1]>::try_from(pdf.get_page_contents(page)).expect("one content stream");
    let content = String::from_utf8(pdf.get_page_content(page)).expect("ASCII PDF drawing commands");
    let original = format!("72 740 Tm ({HEADER})");
    assert!(content.contains(&original));
    let edited = content
        .replacen("f\nBT", "f\n1 g BT", 1)
        .replace("72 740 Tm", "72 690 Tm")
        .replace(HEADER, heading)
        .replace("(Page 7) Tj", "0 g (Page 7) Tj");
    pdf.get_object_mut(stream)
        .unwrap()
        .as_stream_mut()
        .unwrap()
        .set_plain_content(edited.into_bytes());
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes)
        .expect("serialize white heading below the margin");

    let default = read(&bytes, false, None).await;
    assert!(!default.content.contains(heading));

    let settings = PdfConfig {
        keep_white_text: true,
        ..Default::default()
    };
    let opted_in = read_with(&bytes, false, None, Some(settings)).await;
    assert_eq!(opted_in.content.matches(heading).count(), 1);
    for line in PROSE.into_iter().chain(["Page 7"]) {
        assert_eq!(opted_in.content.matches(line).count(), 1);
    }
    assert!(opted_in.metadata.ocr_used);
}

#[tokio::test]
async fn a_hidden_heading_beside_white_margin_text_the_read_drops_gains_the_heading() {
    // The heading is drawn in render mode 3. A white copy of it sits in the same margin over no painted
    // content, so the read drops it. ~keep
    let mut pdf = lopdf::Document::load_mem(OUTLINED).expect("load outlined prose fixture");
    let page = pdf.get_pages()[&1];
    let [stream] = <[_; 1]>::try_from(pdf.get_page_contents(page)).expect("one content stream");
    let content = String::from_utf8(pdf.get_page_content(page)).expect("ASCII PDF drawing commands");
    let edited = content.replacen("f\nBT", "f\nBT 3 Tr", 1).replace(
        "(Page 7) Tj ET",
        &format!("0 Tr (Page 7) Tj 1 g 1 0 0 1 72 760 Tm ({HEADER}) Tj ET"),
    );
    assert_ne!(content, edited);
    pdf.get_object_mut(stream)
        .unwrap()
        .as_stream_mut()
        .unwrap()
        .set_plain_content(edited.into_bytes());
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("serialize hidden-heading control");
    let pdf_options = Some(PdfConfig {
        keep_white_text: false,
        ..Default::default()
    });

    let forced = read_with(&bytes, true, None, pdf_options.clone()).await;
    assert!(!forced.content.contains(HEADER));

    let automatic = read_with(&bytes, false, None, pdf_options).await;
    assert_keeps_read_and_heading(&automatic);
}

/// The five outlined rows painted `copies` times, cycling through three heights, between the same native stubs.
/// Three copies make fifteen drawn rows; a copy that repeats a height lies exactly over the first.
fn outlined_rows_painted(copies: usize) -> Vec<u8> {
    let mut pdf = lopdf::Document::load_mem(OUTLINED).expect("load outlined prose fixture");
    let page = pdf.get_pages()[&1];
    let [stream] = <[_; 1]>::try_from(pdf.get_page_contents(page)).expect("one content stream");
    let content = String::from_utf8(pdf.get_page_content(page)).expect("ASCII PDF drawing commands");
    let (outline, stubs) = content.split_once("BT").expect("outline paint before the native stubs");
    let rows: String = [0, -165, -330]
        .iter()
        .cycle()
        .take(copies)
        .map(|dy| format!("q 1 0 0 1 0 {dy} cm\n{outline}Q\n"))
        .collect();
    pdf.get_object_mut(stream)
        .unwrap()
        .as_stream_mut()
        .unwrap()
        .set_plain_content(format!("{rows}BT{stubs}").into_bytes());
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("serialize repeated-row page");
    bytes
}

#[tokio::test]
async fn auto_ocr_recovers_outlined_rows_past_the_seven_row_paint_budget() {
    let bytes = outlined_rows_painted(3);
    let pdf = xberg_native_pdf::PdfDocument::from_bytes(bytes.clone()).expect("load fifteen-row page");
    assert!(
        pdf.extract_bounded_page_local_paths(0, 512 * 1024, 12_000)
            .unwrap()
            .is_empty(),
        "the page paints more than the seven-row budget allowed"
    );
    assert_eq!(
        pdf.extract_bounded_page_local_paths(0, usize::MAX, usize::MAX)
            .unwrap()
            .len(),
        3
    );

    let document = read(&bytes, false, None).await;
    assert_eq!(document.extraction_method, Some(xberg::types::ExtractionMethod::Mixed));
    for line in std::iter::once(HEADER).chain(PROSE).chain(std::iter::once("Page 7")) {
        assert!(
            document.content.contains(line),
            "missing {line:?} in {:?}",
            document.content
        );
    }
}

#[tokio::test]
async fn auto_ocr_recovers_outlined_rows_past_the_first_raised_page_budgets() {
    // Eight copies pass 30000 operators and 1 MiB (asserted below) and stay inside the audit budgets. ~keep
    let bytes = outlined_rows_painted(8);
    let pdf = lopdf::Document::load_mem(&bytes).expect("load repeated-row page");
    let content = pdf.get_page_content(pdf.get_pages()[&1]);
    let operators = lopdf::content::Content::decode(&content)
        .expect("decode page")
        .operations
        .len();
    assert!(operators > 30_000, "the page holds {operators} operators");
    assert!(
        content.len() > 1024 * 1024,
        "the page content holds {} bytes",
        content.len()
    );
    let paths = xberg_native_pdf::PdfDocument::from_bytes(bytes.clone()).expect("load repeated-row page");
    assert!(
        !paths
            .extract_bounded_page_local_paths(0, 6 * 1024 * 1024, 160_000)
            .unwrap()
            .is_empty(),
        "the page sits inside the audit budgets"
    );

    let document = read(&bytes, false, None).await;
    assert_eq!(document.extraction_method, Some(xberg::types::ExtractionMethod::Mixed));
    for line in std::iter::once(HEADER).chain(PROSE).chain(std::iter::once("Page 7")) {
        assert!(
            document.content.contains(line),
            "missing {line:?} in {:?}",
            document.content
        );
    }
}

/// The five outlined rows with a picture XObject of the given subtype painted below them.
fn outlined_rows_beside_xobject(subtype: &str) -> Vec<u8> {
    use lopdf::{Object, Stream, dictionary};

    let mut pdf = lopdf::Document::load_mem(OUTLINED).expect("load outlined prose fixture");
    let page = pdf.get_pages()[&1];
    let mut dict = dictionary! { "Type" => "XObject", "Subtype" => subtype };
    let body = if subtype == "Image" {
        dict.set("Width", 2);
        dict.set("Height", 2);
        dict.set("ColorSpace", "DeviceGray");
        dict.set("BitsPerComponent", 8);
        vec![90, 160, 160, 90]
    } else {
        dict.set("BBox", vec![0.into(), 0.into(), 1.into(), 1.into()]);
        b"0 0 1 1 re f".to_vec()
    };
    let picture = Stream::new(dict, body);
    let picture = pdf.add_object(picture);
    let resources = pdf
        .get_object_mut(page)
        .and_then(Object::as_dict_mut)
        .and_then(|page| page.get_mut(b"Resources"))
        .and_then(Object::as_dict_mut)
        .expect("inline page resources");
    resources.set("XObject", dictionary! { "Im1" => picture });
    paint_before_rows(&mut pdf, "q 300 0 0 150 156 300 cm /Im1 Do Q");
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("serialize outlined page with a picture");
    bytes
}

/// Prepend `paint` to the one content stream of the outlined-prose page.
fn paint_before_rows(pdf: &mut lopdf::Document, paint: &str) {
    let page = pdf.get_pages()[&1];
    let [stream] = <[_; 1]>::try_from(pdf.get_page_contents(page)).expect("one content stream");
    let content = String::from_utf8(pdf.get_page_content(page)).expect("ASCII PDF drawing commands");
    pdf.get_object_mut(stream)
        .unwrap()
        .as_stream_mut()
        .unwrap()
        .set_plain_content(format!("{paint}\n{content}").into_bytes());
}

/// The five outlined rows with `paint` drawn before them.
fn outlined_rows_behind(paint: &str) -> Vec<u8> {
    let mut pdf = lopdf::Document::load_mem(OUTLINED).expect("load outlined prose fixture");
    paint_before_rows(&mut pdf, paint);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes)
        .expect("serialize outlined page with paint before the rows");
    bytes
}

/// The page-local paths the outline audit reports for the first page, with no byte or operator budget.
fn page_local_paths(pdf: &[u8]) -> usize {
    xberg_native_pdf::PdfDocument::from_bytes(pdf.to_vec())
        .expect("load outlined page")
        .extract_bounded_page_local_paths(0, usize::MAX, usize::MAX)
        .unwrap()
        .len()
}

/// The page keeps its native route: header and footer only, no OCR.
async fn stays_native(pdf: &[u8]) {
    let document = read(pdf, false, None).await;
    assert_eq!(document.extraction_method, Some(xberg::types::ExtractionMethod::Native));
    assert_eq!(document.content.trim(), format!("{HEADER}\n\nPage 7"));
    assert!(!document.metadata.ocr_used);
}

#[tokio::test]
async fn auto_ocr_recovers_outlined_rows_beside_a_picture() {
    let bytes = outlined_rows_beside_xobject("Image");
    let document = read(&bytes, false, None).await;
    assert_eq!(document.extraction_method, Some(xberg::types::ExtractionMethod::Mixed));
    for line in std::iter::once(HEADER).chain(PROSE).chain(std::iter::once("Page 7")) {
        assert!(
            document.content.contains(line),
            "missing {line:?} in {:?}",
            document.content
        );
    }
}

#[test]
fn vector_inventory_abstains_at_a_form_xobject() {
    let paths = |subtype| page_local_paths(&outlined_rows_beside_xobject(subtype));
    assert_eq!(
        paths("Image"),
        1,
        "an image XObject leaves the page-local outline readable"
    );
    assert_eq!(
        paths("Form"),
        0,
        "a form XObject can hold paths the page stream does not show"
    );
}

#[tokio::test]
async fn vector_inventory_abstains_at_an_inline_image() {
    // A 2 by 2 gray inline image, hex encoded so the content stream stays ASCII. ~keep
    let image = "q 300 0 0 150 156 300 cm BI /W 2 /H 2 /CS /G /BPC 8 /F /AHx ID\n5aa0a05a>\nEI Q";
    let page = outlined_rows_behind(image);
    assert_eq!(page_local_paths(&page), 0, "the audit stops at an inline image");
    assert_eq!(
        page_local_paths(&outlined_rows_behind("q 300 0 0 150 156 300 cm Q")),
        1,
        "the same transform without the image leaves the outline readable"
    );
    // The send rule reads the rendered page, so the rows behind the image are recovered. ~keep
    let document = read(&page, false, None).await;
    assert_eq!(document.extraction_method, Some(xberg::types::ExtractionMethod::Mixed));
    let paragraphs = [
        HEADER.to_string(),
        PROSE[..2].join(" "),
        PROSE[2..4].join(" "),
        PROSE[4].to_string(),
        "Page 7".to_string(),
    ];
    assert_eq!(text_lines(&document), paragraphs);
}

#[test]
fn the_page_local_path_list_stops_at_a_clip() {
    for clip in ["W n", "W* n"] {
        assert_eq!(
            page_local_paths(&outlined_rows_behind(&format!("0 0 612 792 re {clip}"))),
            0,
            "the list stops at `{clip}`"
        );
    }
    assert_eq!(
        page_local_paths(&outlined_rows_behind("0 0 612 792 re n")),
        1,
        "the same rectangle ended without a clip leaves the outline readable"
    );
}

#[tokio::test]
async fn auto_ocr_recovers_outlined_rows_inside_a_page_clip() {
    for clip in ["0 0 612 792 re W n", "0 0 612 792 re W* n"] {
        let document = read(&outlined_rows_behind(clip), false, None).await;
        assert_eq!(
            document.extraction_method,
            Some(xberg::types::ExtractionMethod::Mixed),
            "clip `{clip}`"
        );
        for line in std::iter::once(HEADER).chain(PROSE).chain(std::iter::once("Page 7")) {
            assert!(
                document.content.contains(line),
                "missing {line:?} in {:?} under `{clip}`",
                document.content
            );
        }
    }
}

#[tokio::test]
async fn a_page_clip_that_hides_the_outlined_rows_keeps_the_page_native() {
    stays_native(&outlined_rows_behind("0 0 50 50 re W n")).await;
}

#[test]
fn vector_inventory_abstains_before_materializing_out_of_budget_paths() {
    let pdf = xberg_native_pdf::PdfDocument::from_bytes(OUTLINED.to_vec()).expect("load outlined prose fixture");
    let paths = pdf.extract_bounded_page_local_paths(0, 512 * 1024, 12_000).unwrap();
    let [outline] = paths.as_slice() else {
        panic!("fixture contains one painted outline path");
    };
    assert!(outline.operations.len() > 3000);
    for (byte_limit, operator_limit) in [(1024, 12_000), (512 * 1024, 1000)] {
        assert!(
            pdf.extract_bounded_page_local_paths(0, byte_limit, operator_limit)
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test]
async fn a_raster_figure_keeps_its_native_text_extraction_method() {
    let bytes = include_bytes!("fixtures/pdf/regressions/scan_detect/gh1793-control-native-text-with-figure.pdf");
    let document = read(bytes, false, None).await;
    for line in 1..=12 {
        assert!(document.content.contains(&format!(
            "Line {line}: the fund supports public safety, parks and library services."
        )));
    }
    assert_eq!(document.extraction_method, Some(xberg::types::ExtractionMethod::Native));
}

#[derive(Default)]
struct DocumentCache {
    entry: std::sync::Mutex<Option<(String, Vec<u8>)>>,
    hits: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl xberg::engine::seams::CacheBackend for DocumentCache {
    async fn get(&self, key: &xberg::engine::seams::CacheKey<'_>) -> xberg::Result<Option<bytes::Bytes>> {
        let guard = self.entry.lock().unwrap();
        let Some((_, bytes)) = guard.as_ref().filter(|(stored_key, _)| stored_key == key.digest) else {
            return Ok(None);
        };
        self.hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(Some(bytes::Bytes::from(bytes.clone())))
    }

    async fn put(&self, key: &xberg::engine::seams::CacheKey<'_>, value: Vec<u8>, _ttl: Option<std::time::Duration>) {
        *self.entry.lock().unwrap() = Some((key.digest.to_owned(), value));
    }
}

#[cfg(feature = "ocr-tesseract-bundled-eng")]
const CACHED_AUTO_OCR_CASE: &str = "cached_auto_ocr_keeps_the_recovered_outline_text";

#[tokio::test]
async fn cached_auto_ocr_keeps_the_recovered_outline_text() {
    use std::sync::{Arc, atomic::Ordering};

    #[cfg(feature = "ocr-tesseract-bundled-eng")]
    if !helpers::is_bundled_english_tessdata_child(CACHED_AUTO_OCR_CASE) {
        helpers::run_with_bundled_english_tessdata_only(CACHED_AUTO_OCR_CASE);
        return;
    }

    let cache = Arc::new(DocumentCache::default());
    let engine = xberg::engine::Engine::builder()
        .with_cache_backend(cache.clone())
        .build();
    let config = ExtractionConfig {
        ocr: Some(OcrConfig::default()),
        use_cache: true,
        ..Default::default()
    };
    let options = Default::default();
    let extract = || {
        engine.extract(
            ExtractInput::from_bytes(OUTLINED.to_vec(), "application/pdf", None),
            &config,
            &options,
        )
    };
    let cold = extract().await.unwrap();
    assert!(cold.errors.is_empty(), "{:?}", cold.errors);
    let [cold] = <[_; 1]>::try_from(cold.results).unwrap();
    assert!(PROSE.iter().all(|line| cold.content.contains(line)));
    assert_eq!(cold.extraction_method, Some(xberg::types::ExtractionMethod::Mixed));
    assert_eq!(cache.hits.load(Ordering::Relaxed), 0);

    let warm = extract().await.unwrap();
    assert!(warm.errors.is_empty(), "{:?}", warm.errors);
    let [warm] = <[_; 1]>::try_from(warm.results).unwrap();
    assert_eq!(cache.hits.load(Ordering::Relaxed), 1);
    assert_eq!(serde_json::to_value(cold).unwrap(), serde_json::to_value(warm).unwrap());
}
