#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

#[path = "support/hidden_probe_capture.rs"]
mod probe_capture;

use lopdf::{Dictionary, Document, Object, Stream, dictionary};
use std::fmt::Write;
#[cfg(feature = "ocr-tesseract-bundled-eng")]
use xberg::cancellation::ExtractOptions;
use xberg::core::config::{ExtractInput, ExtractionConfig, OcrConfig, OutputFormat};
use xberg::types::{ExtractedDocument, ExtractionMethod};
use xberg_native_pdf::{PdfDocument, rendering};

const PAGE_WIDTH: f32 = 612.0;
const PAGE_HEIGHT: f32 = 792.0;
const RASTER_WIDTH: u32 = 1275;
const RASTER_HEIGHT: u32 = 1650;
const RASTER_DPI: u32 = 150;
const PARTIAL: &[usize] = &[0, 1, 2, 3, 10];
const SPARSE: &[usize] = &[0, 10];
const COMPLETE: &[usize] = &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10];

// ~keep Avoid ambiguous adjacent r/n glyphs in the synthetic OCR text.
const LINES: &[(f32, &str)] = &[
    (135.0, "Heading"),
    (
        245.0,
        "The coastal archive opened its wooden shutters before sunrise. Volunteers",
    ),
    (
        279.0,
        "carried maps into the reading room and carefully recorded each original",
    ),
    (313.0, "label beside the central register."),
    (
        435.0,
        "Beyond the courtyard, a narrow pathway led toward the lighthouse. During",
    ),
    (
        469.0,
        "at midday, the keeper inspected a brass compass and repaired a cracked",
    ),
    (503.0, "window before supper."),
    (
        625.0,
        "Across the quiet harbor, fishing boats arrived with silver baskets.",
    ),
    (
        659.0,
        "Neighbors delivered warm bread to the dock and counted lamps while the",
    ),
    (693.0, "evening tide rose gently."),
    (1215.0, "Page 7"),
];

fn page_pdf(operators: String, raster: Option<Stream>) -> Vec<u8> {
    pages_pdf(vec![(operators, raster)])
}

fn pages_pdf(pages_content: Vec<(String, Option<Stream>)>) -> Vec<u8> {
    let mut document = Document::with_version("1.4");
    let pages = document.new_object_id();
    let font = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
    });
    let code_font = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier", "Encoding" => "WinAnsiEncoding",
    });
    let mut children = Vec::new();
    for (operators, raster) in pages_content {
        let mut resources = dictionary! { "Font" => dictionary! { "F1" => font, "F2" => code_font } };
        if let Some(raster) = raster {
            resources.set("XObject", dictionary! { "Scan" => document.add_object(raster) });
        }
        let content = document.add_object(Stream::new(Dictionary::new(), operators.into_bytes()));
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages,
            "MediaBox" => vec![0.into(), 0.into(), PAGE_WIDTH.into(), PAGE_HEIGHT.into()],
            "Resources" => resources, "Contents" => content,
        });
        children.push(Object::Reference(page));
    }
    let count = children.len() as i64;
    document.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => children, "Count" => count }),
    );
    let root = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    document.trailer.set("Root", root);
    document.compress();
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("serialize synthetic PDF");
    bytes
}

fn add_text(operators: &mut String, rows: &[usize], scale: f32, bottom: f32, render_mode: u8, extra: Option<&str>) {
    let font_size = 12.0 * scale;
    let horizontal_scale = 100.0 / scale;
    writeln!(
        operators,
        "BT /F1 {font_size} Tf {horizontal_scale} Tz {render_mode} Tr"
    )
    .expect("write text state");
    for &index in rows {
        let (y, text) = LINES[index];
        let y = bottom + scale * (PAGE_HEIGHT - y * 72.0 / RASTER_DPI as f32);
        writeln!(operators, "1 0 0 1 67.2 {y} Tm ({text}) Tj").expect("write text operation");
    }
    if let Some(extra) = extra {
        writeln!(operators, "1 0 0 1 67.2 143 Tm ({extra}) Tj").expect("write independent text");
    }
    operators.push_str("ET\n");
}

fn make_raster() -> Stream {
    let mut operators = String::new();
    add_text(&mut operators, COMPLETE, 1.0, 0.0, 0, None);
    raster_of(operators)
}

/// A picture of the text that `operators` draw on one page.
fn raster_of(operators: String) -> Stream {
    let vector = PdfDocument::from_bytes(page_pdf(operators, None)).expect("open synthetic source page");
    let rendered = rendering::render_page(&vector, 0, &rendering::RenderOptions::with_dpi(RASTER_DPI))
        .expect("render independent vector source text");
    assert_eq!((rendered.width, rendered.height), (RASTER_WIDTH, RASTER_HEIGHT));
    let image = image::load_from_memory(&rendered.data)
        .expect("decode rendered PNG")
        .into_rgb8();
    Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
            "Width" => RASTER_WIDTH, "Height" => RASTER_HEIGHT,
        },
        image.into_raw(),
    )
}

fn scanned_page(raster: &Stream, percent: u8, rows: &[usize], render_mode: u8, extra_native: Option<&str>) -> Vec<u8> {
    let scale = f64::from(percent) / 100.0;
    let image_height = f64::from(PAGE_HEIGHT) * scale;
    let bottom = (f64::from(PAGE_HEIGHT) - image_height) / 2.0;
    let mut operators = format!("q {PAGE_WIDTH} 0 0 {image_height} 0 {bottom} cm /Scan Do Q\n");
    add_text(
        &mut operators,
        rows,
        scale as f32,
        bottom as f32,
        render_mode,
        extra_native,
    );
    let bytes = page_pdf(operators, Some(raster.clone()));
    let native = PdfDocument::from_bytes(bytes.clone()).expect("open scan");
    let handles = native.page_image_handles(0).expect("read painted images");
    assert_eq!(handles.len(), 1);
    let image = &handles[0];
    assert_eq!((image.width, image.height), (RASTER_WIDTH, RASTER_HEIGHT));
    let area = f64::from(image.bbox.width) * f64::from(image.bbox.height);
    let coverage = area / f64::from(PAGE_WIDTH * PAGE_HEIGHT);
    assert!((coverage - f64::from(percent) / 100.0).abs() < 1e-6, "{coverage}");
    assert!(coverage >= 0.85);
    let signals = native.classify_page(0).expect("classify scan").signals;
    assert_eq!(signals.invisible_text_ratio, if render_mode == 3 { 1.0 } else { 0.0 },);
    bytes
}

fn default_tesseract() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        pages: Some(xberg::core::config::PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

async fn extract(bytes: &[u8], config: &ExtractionConfig) -> ExtractedDocument {
    let mut batch = xberg::extract(
        ExtractInput::from_bytes(bytes.to_vec(), "application/pdf", None),
        config,
    )
    .await
    .expect("extract synthetic scan");
    assert!(batch.errors.is_empty());
    assert_eq!(batch.results.len(), 1);
    batch.results.remove(0)
}

fn words(doc: &ExtractedDocument) -> Vec<&str> {
    let content = doc.content.split_whitespace().collect::<Vec<_>>();
    let pages = &doc.pages;
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].page_number, 1);
    assert_eq!(pages[0].content.split_whitespace().collect::<Vec<_>>(), content);
    content
}

fn expected(rows: &[usize]) -> Vec<&'static str> {
    rows.iter()
        .flat_map(|&index| LINES[index].1.split_whitespace())
        .collect()
}

/// The read holds every word of the native result once and every word of the picture: the picture's words,
/// plus the native words the picture does not show.
fn assert_native_words_kept_once_with_the_picture(doc: &ExtractedDocument, native: &[&str]) {
    let mut actual = words(doc);
    let mut source: Vec<&str> = expected(COMPLETE);
    let mut picture = source.clone();
    for word in native {
        if let Some(at) = picture.iter().position(|seen| seen == word) {
            picture.swap_remove(at);
        } else {
            source.push(*word);
        }
    }
    actual.sort_unstable();
    source.sort_unstable();
    assert_eq!(actual, source);
    assert_eq!(doc.extraction_method, Some(ExtractionMethod::Mixed));
    assert!(doc.metadata.ocr_used);
}

fn assert_exact_word_inventory(doc: &ExtractedDocument) {
    let mut actual = doc.content.split_whitespace().collect::<Vec<_>>();
    let mut source = expected(COMPLETE);
    assert_eq!(source.len(), 81);
    actual.sort_unstable();
    source.sort_unstable();
    assert_eq!(actual, source);
}

#[tokio::test]
async fn plain_auto_recovers_words_missing_from_a_partial_hidden_layer() {
    let raster = make_raster();
    let mut missing = Vec::new();
    for percent in [85, 100] {
        let pdf = scanned_page(&raster, percent, PARTIAL, 3, None);
        let native = extract(
            &pdf,
            &ExtractionConfig {
                ocr_mode: xberg::OcrMode::Disabled,
                output_format: OutputFormat::Plain,
                ..default_tesseract()
            },
        )
        .await;
        assert_eq!(native.extraction_method, Some(ExtractionMethod::Native));
        assert_eq!(words(&native), expected(PARTIAL));
        let forced = extract(
            &pdf,
            &ExtractionConfig {
                ocr_mode: xberg::OcrMode::Force,
                output_format: OutputFormat::Plain,
                ..default_tesseract()
            },
        )
        .await;
        assert_exact_word_inventory(&forced);
        let automatic = extract(
            &pdf,
            &ExtractionConfig {
                output_format: OutputFormat::Plain,
                ..default_tesseract()
            },
        )
        .await;
        if words(&automatic) != expected(COMPLETE) {
            missing.push((percent, words(&automatic).len()));
        } else {
            assert!(automatic.metadata.ocr_used);
            assert!(automatic.tables.is_empty(), "{:?}", automatic.tables);
        }
    }
    assert!(
        missing.is_empty(),
        "automatic OCR lost raster words at these coverage/word counts: {missing:?}"
    );
}

#[tokio::test]
async fn complete_hidden_layer_keeps_its_exact_native_text() {
    let raster = make_raster();
    for percent in [85, 100] {
        let pdf = scanned_page(&raster, percent, COMPLETE, 3, None);
        let native = extract(
            &pdf,
            &ExtractionConfig {
                ocr_mode: xberg::OcrMode::Disabled,
                ..default_tesseract()
            },
        )
        .await;
        let automatic = extract(&pdf, &default_tesseract()).await;
        assert_eq!(automatic.extraction_method, Some(ExtractionMethod::Native));
        assert!(!automatic.metadata.ocr_used);
        assert_eq!(automatic.content, native.content);
        assert_eq!(words(&automatic), expected(COMPLETE));
    }
}

#[tokio::test]
async fn sparse_visible_or_hidden_layers_still_use_page_ocr_without_duplication() {
    let raster = make_raster();
    for render_mode in [0, 3] {
        let pdf = scanned_page(&raster, 100, SPARSE, render_mode, None);
        let automatic = extract(&pdf, &default_tesseract()).await;
        assert!(automatic.metadata.ocr_used);
        assert_exact_word_inventory(&automatic);
    }
}

#[tokio::test]
async fn automatic_ocr_keeps_hidden_words_that_the_raster_does_not_contain() {
    let raster = make_raster();
    let pdf = scanned_page(&raster, 100, PARTIAL, 3, Some("Sealed voucher X512"));
    let native = extract(
        &pdf,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Disabled,
            ..default_tesseract()
        },
    )
    .await;
    let automatic = extract(&pdf, &default_tesseract()).await;
    assert!(words(&native).contains(&"X512"));
    assert_native_words_kept_once_with_the_picture(&automatic, &words(&native));
}

#[tokio::test]
async fn explicit_page_ocr_opt_out_keeps_the_partial_native_layer() {
    let raster = make_raster();
    let pdf = scanned_page(&raster, 100, PARTIAL, 3, None);
    let automatic = extract(
        &pdf,
        &ExtractionConfig {
            ocr_near_empty_fallback: Some(false),
            ..default_tesseract()
        },
    )
    .await;
    assert_eq!(automatic.extraction_method, Some(ExtractionMethod::Native));
    assert!(!automatic.metadata.ocr_used);
    assert_eq!(words(&automatic), expected(PARTIAL));
}

#[tokio::test]
async fn unknown_hidden_font_keeps_every_native_word_and_adds_the_picture_words() {
    let mut operators = "q 612 0 0 792 0 0 cm /Scan Do Q\n".to_owned();
    add_text(&mut operators, PARTIAL, 1.0, 0.0, 3, None);
    assert_eq!(operators.matches("/F1 ").count(), 1);
    let pdf = page_pdf(operators.replace("/F1 ", "/Z9 "), Some(make_raster()));
    let native = extract(
        &pdf,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Disabled,
            ..default_tesseract()
        },
    )
    .await;
    assert_eq!(words(&native), expected(PARTIAL));
    let automatic = extract(&pdf, &default_tesseract()).await;
    assert_native_words_kept_once_with_the_picture(&automatic, &words(&native));
}

#[tokio::test]
async fn plain_auto_recovers_trailing_picture_words_with_no_missing_rows() {
    let mut operators = "q 612 0 0 792 0 0 cm /Scan Do Q\n".to_owned();
    add_text(&mut operators, COMPLETE, 1.0, 0.0, 3, None);
    let prefix = "The coastal archive opened its wooden shutters";
    assert!(LINES[1].1.starts_with(prefix));
    assert_eq!(operators.matches(LINES[1].1).count(), 1);
    let pdf = page_pdf(operators.replace(LINES[1].1, prefix), Some(make_raster()));
    let native = extract(
        &pdf,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Disabled,
            ..default_tesseract()
        },
    )
    .await;
    let mut truncated = expected(COMPLETE);
    let start = 1 + prefix.split_whitespace().count();
    let end = 1 + LINES[1].1.split_whitespace().count();
    truncated.drain(start..end);
    assert_eq!(words(&native), truncated);
    let forced = extract(
        &pdf,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Force,
            ..default_tesseract()
        },
    )
    .await;
    assert_exact_word_inventory(&forced);

    let automatic = extract(&pdf, &default_tesseract()).await;
    assert_eq!(words(&automatic), expected(COMPLETE));
    assert!(automatic.metadata.ocr_used);
    assert!(automatic.tables.is_empty());
}

fn trailing_cut_scan(raster: &Stream, cut: bool, extra: Option<&str>) -> (String, Option<Stream>) {
    let mut operators = "q 612 0 0 792 0 0 cm /Scan Do Q\n".to_owned();
    add_text(&mut operators, COMPLETE, 1.0, 0.0, 3, extra);
    if cut {
        let prefix = "The coastal archive opened its wooden shutters";
        assert!(LINES[1].1.starts_with(prefix));
        operators = operators.replace(LINES[1].1, prefix);
    }
    (operators, Some(raster.clone()))
}

fn assert_page_words(document: &ExtractedDocument, page: usize, expected: &[&str]) {
    let pages = &document.pages;
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[page].page_number as usize, page + 1);
    let actual = pages[page].content.split_whitespace().collect::<Vec<_>>();
    assert_eq!(actual, expected, "page {}", page + 1);
}

fn cut_words() -> Vec<&'static str> {
    let mut words = expected(COMPLETE);
    let prefix = "The coastal archive opened its wooden shutters";
    words.drain(1 + prefix.split_whitespace().count()..1 + LINES[1].1.split_whitespace().count());
    assert_eq!(words.len(), 78);
    words
}

#[tokio::test]
async fn multipage_hidden_layers_recover_only_the_pages_missing_picture_words() {
    let raster = make_raster();
    for (first_cut, second_cut) in [(true, false), (true, true), (false, true)] {
        let pdf = pages_pdf(vec![
            trailing_cut_scan(&raster, first_cut, None),
            trailing_cut_scan(&raster, second_cut, None),
        ]);
        let native = extract(
            &pdf,
            &ExtractionConfig {
                ocr_mode: xberg::OcrMode::Disabled,
                ..default_tesseract()
            },
        )
        .await;
        for (page, cut) in [first_cut, second_cut].into_iter().enumerate() {
            assert_page_words(&native, page, &if cut { cut_words() } else { expected(COMPLETE) });
        }
        assert!(!native.metadata.ocr_used);

        let automatic = extract(&pdf, &default_tesseract()).await;
        assert!(automatic.metadata.ocr_used, "cuts {first_cut}/{second_cut}");
        assert_eq!(automatic.content.split_whitespace().count(), 162);
        for (page, cut) in [first_cut, second_cut].into_iter().enumerate() {
            assert_page_words(&automatic, page, &expected(COMPLETE));
            let output = &automatic.pages[page];
            let native_page = &native.pages[page];
            if cut {
                assert_ne!(
                    output.content,
                    native_page.content,
                    "page {} must recover words",
                    page + 1
                );
            } else {
                assert_eq!(output.content, native_page.content);
            }
        }
    }
}

#[tokio::test]
async fn complete_scans_and_native_neighbors_preserve_their_original_page_content() {
    let raster = make_raster();
    let mut native_operators = String::new();
    add_text(&mut native_operators, COMPLETE, 1.0, 0.0, 0, None);
    for native_first in [false, true] {
        let mut pages = vec![trailing_cut_scan(&raster, true, None), (native_operators.clone(), None)];
        if native_first {
            pages.reverse();
        }
        let pdf = pages_pdf(pages);
        let automatic = extract(&pdf, &default_tesseract()).await;
        for page in 0..2 {
            assert_page_words(&automatic, page, &expected(COMPLETE));
        }
        let native_page = if native_first { 0 } else { 1 };
        assert!(automatic.pages[native_page].ocr_confidence.is_none());
    }

    let pdf = pages_pdf(vec![
        trailing_cut_scan(&raster, false, None),
        trailing_cut_scan(&raster, false, None),
    ]);
    let automatic = extract(&pdf, &default_tesseract()).await;
    assert!(!automatic.metadata.ocr_used);
    for page in 0..2 {
        assert_page_words(&automatic, page, &expected(COMPLETE));
    }
}

#[tokio::test]
async fn multipage_recovery_keeps_unmatched_hidden_words_on_their_own_page() {
    let raster = make_raster();
    let pdf = pages_pdf(vec![
        trailing_cut_scan(&raster, true, Some("Sealed voucher X512")),
        trailing_cut_scan(&raster, true, None),
    ]);
    let native = extract(
        &pdf,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Disabled,
            ..default_tesseract()
        },
    )
    .await;
    let automatic = extract(&pdf, &default_tesseract()).await;
    let native_first = &native.pages[0].content;
    assert!(native_first.contains("X512"));
    assert_eq!(automatic.pages[0].content, *native_first);
    assert_page_words(&automatic, 1, &expected(COMPLETE));
}

#[tokio::test]
async fn zero_hidden_layer_probe_iterations_preserve_both_partial_pages() {
    let raster = make_raster();
    let pdf = pages_pdf(vec![
        trailing_cut_scan(&raster, true, None),
        trailing_cut_scan(&raster, true, None),
    ]);
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            security_limits: Some(xberg::SecurityLimits {
                max_iterations: 0,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..default_tesseract()
    };
    let document = extract(&pdf, &config).await;
    assert!(!document.metadata.ocr_used);
    for page in 0..2 {
        assert_page_words(&document, page, &cut_words());
    }
}

#[tokio::test]
async fn tighter_global_or_ocr_probe_limit_recovers_only_the_first_partial_page() {
    let raster = make_raster();
    let pdf = pages_pdf(vec![
        trailing_cut_scan(&raster, true, None),
        trailing_cut_scan(&raster, true, None),
    ]);
    for (global_limit, ocr_limit) in [(1, 2), (2, 1)] {
        let config = ExtractionConfig {
            security_limits: Some(xberg::SecurityLimits {
                max_iterations: global_limit,
                ..Default::default()
            }),
            ocr: Some(OcrConfig {
                security_limits: Some(xberg::SecurityLimits {
                    max_iterations: ocr_limit,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..default_tesseract()
        };
        let document = extract(&pdf, &config).await;
        assert!(document.metadata.ocr_used, "limits {global_limit}/{ocr_limit}");
        assert_eq!(document.content.split_whitespace().count(), 159);
        assert_page_words(&document, 0, &expected(COMPLETE));
        assert_page_words(&document, 1, &cut_words());
    }
}

fn rot(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'a'..='z' => (b'a' + (c as u8 - b'a' + 13) % 26) as char,
            'A'..='Z' => (b'A' + (c as u8 - b'A' + 13) % 26) as char,
            '0'..='9' => (b'0' + (c as u8 - b'0' + 5) % 10) as char,
            other => other,
        })
        .collect()
}

fn junk_layer_operators(rows: &[usize], render_mode: u8) -> String {
    let mut operators = "q 612 0 0 792 0 0 cm /Scan Do Q\n".to_owned();
    add_text(&mut operators, rows, 1.0, 0.0, render_mode, None);
    for &index in rows {
        let text = LINES[index].1;
        assert_eq!(operators.matches(&format!("({text})")).count(), 1);
        operators = operators.replace(&format!("({text})"), &format!("({})", rot(text)));
    }
    operators
}

fn junk_layer_scan(raster: &Stream, rows: &[usize], render_mode: u8) -> Vec<u8> {
    page_pdf(junk_layer_operators(rows, render_mode), Some(raster.clone()))
}

fn junk_words(rows: &[usize]) -> Vec<String> {
    expected(rows).into_iter().map(rot).collect()
}

#[tokio::test]
async fn confident_ocr_replaces_an_invisible_layer_that_shares_no_words_with_the_picture() {
    let raster = make_raster();
    let pdf = junk_layer_scan(&raster, PARTIAL, 3);
    let native = extract(
        &pdf,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Disabled,
            ..default_tesseract()
        },
    )
    .await;
    assert_eq!(words(&native), junk_words(PARTIAL));
    let automatic = extract(&pdf, &default_tesseract()).await;
    assert!(automatic.metadata.ocr_used);
    assert_eq!(words(&automatic), expected(COMPLETE));
    assert!(automatic.tables.is_empty());
}

#[tokio::test]
async fn a_visible_layer_that_disagrees_with_the_picture_is_never_replaced() {
    let raster = make_raster();
    let pdf = junk_layer_scan(&raster, PARTIAL, 0);
    let automatic = extract(&pdf, &default_tesseract()).await;
    let kept = words(&automatic);
    for word in junk_words(PARTIAL) {
        assert!(kept.contains(&word.as_str()), "visible native word {word} was dropped");
    }
}

#[tokio::test]
async fn an_invisible_layer_that_mostly_matches_the_picture_keeps_its_unmatched_words() {
    let raster = make_raster();
    let mut operators = "q 612 0 0 792 0 0 cm /Scan Do Q\n".to_owned();
    add_text(&mut operators, PARTIAL, 1.0, 0.0, 3, Some("Sealed voucher X512"));
    let pdf = page_pdf(operators, Some(raster));
    let automatic = extract(&pdf, &default_tesseract()).await;
    let mut native = expected(PARTIAL);
    native.extend(["Sealed", "voucher", "X512"]);
    assert_native_words_kept_once_with_the_picture(&automatic, &native);
}

#[tokio::test(flavor = "current_thread")]
async fn the_probe_judges_a_thin_hidden_layer_once() {
    let raster = make_raster();
    let (document, decisions) = probe_capture::capture(
        extract(&junk_layer_scan(&raster, PARTIAL, 3), &default_tesseract()),
        "plausible",
        None,
    )
    .await;
    assert_eq!(decisions.len(), 1, "{decisions:?}");
    assert_eq!((decisions[0].0.as_str(), decisions[0].2.as_str()), ("1", "true"));
    assert_eq!(words(&document), expected(COMPLETE));
}

// Averaging 4x4 blocks leaves the lines readable at mean confidence 0.30, below the 0.75 gate.
fn blocky(raster: &Stream, factor: usize) -> Stream {
    let (width, height) = (RASTER_WIDTH as usize, RASTER_HEIGHT as usize);
    let mut blurred = raster.clone();
    for top in (0..height).step_by(factor) {
        for left in (0..width).step_by(factor) {
            let (rows, columns) = (top..(top + factor).min(height), left..(left + factor).min(width));
            for channel in 0..3 {
                let at = |y: usize, x: usize| (y * width + x) * 3 + channel;
                let sum: usize = rows
                    .clone()
                    .flat_map(|y| columns.clone().map(move |x| (y, x)))
                    .map(|(y, x)| usize::from(raster.content[at(y, x)]))
                    .sum();
                let mean = (sum / (rows.len() * columns.len())) as u8;
                for y in rows.clone() {
                    for x in columns.clone() {
                        blurred.content[at(y, x)] = mean;
                    }
                }
            }
        }
    }
    blurred
}

#[tokio::test]
async fn low_confidence_ocr_does_not_replace_an_invisible_layer() {
    let pdf = junk_layer_scan(&blocky(&make_raster(), 4), PARTIAL, 3);
    let forced = extract(
        &pdf,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Force,
            pages: Some(xberg::core::config::PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ..default_tesseract()
        },
    )
    .await;
    let confidence = forced.pages[0].ocr_confidence.as_ref();
    let score = confidence
        .and_then(|confidence| confidence.score)
        .expect("calibrated score");
    assert!(score < 0.75, "{score}");
    assert!(
        forced.content.split_whitespace().count() > 60,
        "the picture is still readable"
    );

    let automatic = extract(&pdf, &default_tesseract()).await;
    assert!(!automatic.metadata.ocr_used);
    assert_eq!(words(&automatic), junk_words(PARTIAL));
}

const OTHER_PROSE: &[&str] = &[
    "Quarterly shipping volumes rose steadily across several northern ports",
    "while regional freight rates remained broadly unchanged for most carriers",
    "Analysts expected demand to soften once seasonal contracts were renewed",
    "although warehouse capacity continued to tighten in coastal districts",
    "Municipal planners approved a new bridge connecting two growing suburbs",
    "after months of debate about funding, traffic projections and safety",
    "Engineers noted that construction would begin early next spring if permits",
    "arrived on schedule and suppliers delivered the promised steel on time",
    "Local businesses welcomed the announcement and predicted busier weekends",
    "as commuters discovered shorter routes between residential neighborhoods",
    "Officials promised regular public updates throughout the entire project",
];

fn covered_prose_layer_scan(raster: &Stream) -> Vec<u8> {
    let mut operators = "q 612 0 0 792 0 0 cm /Scan Do Q\nBT /F1 4 Tf 3 Tr\n".to_owned();
    for (index, text) in OTHER_PROSE.iter().enumerate() {
        let y = PAGE_HEIGHT - LINES[index].0 * 72.0 / RASTER_DPI as f32;
        for segment in 0..3 {
            let x = 67.2 + 160.0 * segment as f32;
            writeln!(operators, "1 0 0 1 {x} {y} Tm ({text}) Tj").expect("write covering prose");
        }
    }
    operators.push_str("ET\n");
    page_pdf(operators, Some(raster.clone()))
}

#[tokio::test]
async fn a_covered_invisible_layer_that_the_language_check_cannot_judge_is_read_and_replaced() {
    let raster = make_raster();
    let pdf = junk_layer_scan(&raster, COMPLETE, 3);
    let automatic = extract(&pdf, &default_tesseract()).await;
    assert!(automatic.metadata.ocr_used);
    assert_eq!(words(&automatic), expected(COMPLETE));
}

#[tokio::test]
async fn a_covered_invisible_layer_judged_plausible_prose_does_not_run_the_probe() {
    let raster = make_raster();
    let pdf = covered_prose_layer_scan(&raster);
    let native = extract(
        &pdf,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Disabled,
            ..default_tesseract()
        },
    )
    .await;
    assert!(
        native.content.len() > 2000,
        "enough prose for the language check to judge"
    );
    let automatic = extract(&pdf, &default_tesseract()).await;
    let Some(xberg::FormatMetadata::Pdf(metadata)) = &automatic.metadata.format else {
        panic!("PDF metadata");
    };
    assert_eq!(metadata.implausible_text_pages.as_deref(), Some(&[][..]));
    assert!(
        !automatic
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains("holds enough prose")),
        "the language check must judge the layer, not abstain"
    );
    // Forced OCR reads none of this prose, so only the probe could replace the layer.
    assert!(!automatic.metadata.ocr_used);
    assert_eq!(automatic.content, native.content);
}

#[tokio::test(flavor = "current_thread")]
async fn the_probe_decision_follows_the_language_check_on_a_covered_layer() {
    let raster = make_raster();
    let (_, judged) = probe_capture::capture(
        extract(&covered_prose_layer_scan(&raster), &default_tesseract()),
        "plausible",
        None,
    )
    .await;
    assert_eq!(judged, [("1".into(), "true".into(), "false".into())]);

    let (_, abstained) = probe_capture::capture(
        extract(&junk_layer_scan(&raster, COMPLETE, 3), &default_tesseract()),
        "plausible",
        None,
    )
    .await;
    assert_eq!(abstained, [("1".into(), "false".into(), "true".into())]);
}

#[tokio::test(flavor = "current_thread")]
async fn a_decision_is_captured_when_another_thread_logs_it_first() {
    let log = || {
        tracing::debug!(
            page = 1,
            plausible = false,
            probed = true,
            "Hidden PDF text probe decision"
        )
    };
    let ((), decisions) = probe_capture::capture(
        async {
            std::thread::scope(|scope| {
                scope.spawn(log);
            });
            log();
        },
        "plausible",
        None,
    )
    .await;
    assert_eq!(decisions, [("1".into(), "false".into(), "true".into())]);
}

#[tokio::test(flavor = "current_thread")]
async fn stock_use_native_probe_publishes_text_without_tables_and_keeps_page_ranges() {
    let raster = make_raster();
    let (document, decisions) = probe_capture::capture(
        extract(&junk_layer_scan(&raster, COMPLETE, 3), &default_tesseract()),
        "plausible",
        None,
    )
    .await;
    assert_eq!(decisions, [("1".into(), "false".into(), "true".into())]);
    assert_eq!(document.extraction_method, Some(ExtractionMethod::Mixed));
    assert_eq!(words(&document), expected(COMPLETE));
    assert!(document.tables.is_empty());
    let page = &document.pages[0];
    assert!(page.tables.is_empty());
    assert!(!document.content.contains("| --- |"));
    let boundaries = &document.metadata.pages.as_ref().unwrap().boundaries;
    assert_eq!(boundaries.len(), 1);
    let boundary = &boundaries[0];
    assert_eq!(boundary.page_number, page.page_number);
    assert_eq!(
        document.content.get(boundary.byte_start..boundary.byte_end),
        Some(page.content.as_str())
    );
}

/// A short label laid over a picture sits where the picture has no words, so it is not a transcript of the
/// picture and the read does not replace it.
#[tokio::test]
async fn confident_ocr_keeps_an_invisible_layer_that_lies_off_the_words_of_the_picture() {
    let raster = make_raster();
    let mut operators = "q 612 0 0 792 0 0 cm /Scan Do Q\n".to_owned();
    add_text(&mut operators, PARTIAL, 1.0, 8.0, 3, None);
    for &index in PARTIAL {
        let text = LINES[index].1;
        operators = operators.replace(&format!("({text})"), &format!("({})", rot(text)));
    }
    let pdf = page_pdf(operators, Some(raster));

    let automatic = extract(&pdf, &default_tesseract()).await;

    let kept = words(&automatic);
    for word in junk_words(PARTIAL) {
        assert!(kept.contains(&word.as_str()), "the layer word {word} was replaced");
    }
}

/// A hidden layer whose every character is replaced by one symbol, so that it holds no text.
fn symbol_layer(rows: &[usize]) -> String {
    let mut operators = "q 612 0 0 792 0 0 cm /Scan Do Q\n".to_owned();
    add_text(&mut operators, rows, 1.0, 0.0, 3, None);
    for &index in rows {
        let text = LINES[index].1;
        let junk: String = text.chars().map(|c| if c == ' ' { ' ' } else { '?' }).collect();
        operators = operators.replace(&format!("({text})"), &format!("({junk})"));
    }
    operators
}

fn default_config_with_pages() -> ExtractionConfig {
    ExtractionConfig {
        ocr: None,
        ..default_tesseract()
    }
}

#[tokio::test]
async fn a_default_config_reads_a_scanned_page_whose_hidden_layer_holds_only_symbols() {
    let pdf = page_pdf(symbol_layer(COMPLETE), Some(make_raster()));
    let native = extract(
        &pdf,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Disabled,
            ..default_config_with_pages()
        },
    )
    .await;
    assert!(!native.content.chars().any(char::is_alphanumeric), "{}", native.content);

    let automatic = extract(&pdf, &default_config_with_pages()).await;

    assert!(automatic.metadata.ocr_used);
    assert_eq!(words(&automatic), expected(COMPLETE));
}

#[tokio::test]
async fn a_default_config_replaces_a_hidden_junk_layer_that_covers_a_whole_scanned_page() {
    let raster = make_raster();
    let pdf = junk_layer_scan(&raster, COMPLETE, 3);
    let automatic = extract(&pdf, &default_config_with_pages()).await;
    assert_eq!(words(&automatic), expected(COMPLETE));
}

#[tokio::test]
async fn a_default_config_reads_a_long_hidden_layer_beside_a_native_page() {
    let mut native_operators = String::new();
    add_text(&mut native_operators, COMPLETE, 1.0, 0.0, 0, None);
    let pdf = pages_pdf(vec![
        (native_operators, None),
        (junk_layer_operators(COMPLETE, 3), Some(make_raster())),
    ]);

    let automatic = extract(&pdf, &default_config_with_pages()).await;

    for page in 0..2 {
        assert_page_words(&automatic, page, &expected(COMPLETE));
    }
    assert!(
        automatic.pages[0].ocr_confidence.is_none(),
        "the native page was read by OCR"
    );
}

#[tokio::test]
async fn a_symbol_layer_page_is_read_inside_a_document_with_native_pages() {
    let mut native_operators = String::new();
    add_text(&mut native_operators, COMPLETE, 1.0, 0.0, 0, None);
    let pdf = pages_pdf(vec![
        (native_operators, None),
        (symbol_layer(COMPLETE), Some(make_raster())),
    ]);

    let automatic = extract(&pdf, &default_config_with_pages()).await;

    for page in 0..2 {
        assert_page_words(&automatic, page, &expected(COMPLETE));
    }
    assert!(
        automatic.pages[0].ocr_confidence.is_none(),
        "the native page was read by OCR"
    );
}

const TITLE: &str = "Quarterly bulletin of the harbour, issued by the clerk";

fn typed_line(text: &str, y: u32) -> String {
    format!("BT /F1 12 Tf 67.2 {y} Td ({text}) Tj ET\n")
}

/// A scan of the paragraphs under [`TITLE`]. A page that types the title over it has typed text on the ink of its
/// picture, so the checks for a page of one picture leave it to the measure of uncovered marks.
fn titled_scan() -> String {
    let mut operators = typed_line(TITLE, 760);
    add_text(&mut operators, COMPLETE, 1.0, 0.0, 0, None);
    operators
}

/// A typed line at the foot of a scan, once in the body and once in the margin. The scan holds the line without the
/// space before its colon, or lacks it. With [`TITLE`] the page has enough typed text to be read without it.
#[tokio::test]
async fn a_typed_line_below_a_scan_is_printed_once_in_its_place() {
    for height in [143, 40] {
        for (typed, scanned) in [
            ("Harbour ferry : 555-0100", Some("Harbour ferry: 555-0100")),
            ("Harbour ferry: 555-0100", None),
        ] {
            let mut operators = titled_scan();
            operators.extend(scanned.map(|text| typed_line(text, height)));
            let page = format!(
                "q {PAGE_WIDTH} 0 0 {PAGE_HEIGHT} 0 0 cm /Scan Do Q\n{}{}",
                typed_line(TITLE, 760),
                typed_line(typed, height)
            );

            let text = extract(&page_pdf(page, Some(raster_of(operators))), &default_tesseract())
                .await
                .content;

            let case = format!("{typed:?} at {height}, in the scan {scanned:?}: {text}");
            for part in [TITLE, "Heading", "coastal archive", "Harbour ferry", "555-0100"] {
                assert_eq!(text.matches(part).count(), 1, "{part:?} must be there once, {case}");
            }
            assert!(text.starts_with(TITLE), "the title is not first, {case}");
            assert!(
                text.trim_end().ends_with("555-0100"),
                "the line is not at the foot, {case}"
            );
        }
    }
}

/// A typed line in the gap between two paragraphs of a scan. A word in another font splits the line into pieces, so
/// its box lists a space before the colon that its text lacks.
#[tokio::test]
async fn a_typed_line_between_two_paragraphs_of_a_scan_stays_between_them() {
    let page = format!(
        "q {PAGE_WIDTH} 0 0 {PAGE_HEIGHT} 0 0 cm /Scan Do Q\n{}\
         BT /F1 12 Tf 67.2 609 Td (The ferry leaves from pier ) Tj /F2 12 Tf (B4) Tj /F1 12 Tf (: see the notice) Tj ET\n",
        typed_line(TITLE, 760)
    );

    let text = extract(&page_pdf(page, Some(raster_of(titled_scan()))), &default_tesseract())
        .await
        .content;

    let places = [
        "central register.",
        "The ferry leaves from pier B4: see the notice",
        "Beyond the courtyard",
    ]
    .map(|part| {
        assert_eq!(text.matches(part).count(), 1, "{part:?} must be there once: {text}");
        text.find(part)
    });
    assert!(
        places.is_sorted(),
        "the typed line is not between the paragraphs: {text}"
    );
}

/// A scan under typed lines beside a page whose layer holds only symbols, so every page goes to OCR. The scan holds
/// only the first typed line, and OCR can not read the 3 point line.
#[tokio::test]
async fn typed_lines_over_a_scan_stay_when_every_page_goes_to_ocr() {
    const TYPED: &str = "The ferry leaves from pier 12: see the notice";
    const TINY: &str = "Form 7-B, issue 1,275";
    let page = format!(
        "q {PAGE_WIDTH} 0 0 {PAGE_HEIGHT} 0 0 cm /Scan Do Q\n{}{}BT /F1 3 Tf 67.2 40 Td ({TINY}) Tj ET\n",
        typed_line(TITLE, 760),
        typed_line(TYPED, 609)
    );
    let pdf = pages_pdf(vec![
        (page, Some(raster_of(titled_scan()))),
        (symbol_layer(COMPLETE), Some(make_raster())),
    ]);
    for (settings, output_format) in [
        (default_config_with_pages(), OutputFormat::Plain),
        (default_config_with_pages(), OutputFormat::Markdown),
        (default_tesseract(), OutputFormat::Markdown),
    ] {
        let case = format!("{output_format:?}, OCR settings {}", settings.ocr.is_some());
        let config = ExtractionConfig {
            output_format,
            ..settings
        };

        let text = extract(&pdf, &config).await.content;

        for part in [TITLE, TYPED, TINY] {
            assert_eq!(
                text.matches(part).count(),
                1,
                "{part:?} must be there once, {case}: {text}"
            );
        }
        assert_eq!(
            text.matches("coastal archive").count(),
            2,
            "a page is not read, {case}: {text}"
        );
        let places = ["central register.", TYPED, "Beyond the courtyard"].map(|part| text.find(part));
        assert!(places.is_sorted(), "the typed line is not in its place, {case}: {text}");
    }
}

/// A scan of a table of zero amounts under a hidden layer that says the same.
fn amounts_scan(rows: &[&str]) -> (Vec<u8>, usize) {
    let text = |render_mode: u8| {
        let mut operators = format!("BT /F1 12 Tf {render_mode} Tr\n");
        for (index, row) in rows.iter().enumerate() {
            let y = 720 - 22 * index;
            let row = row.replace('(', "\\(").replace(')', "\\)");
            writeln!(operators, "1 0 0 1 72 {y} Tm ({row}) Tj").expect("write a row");
        }
        operators.push_str("ET\n");
        operators
    };
    let layer = format!("q 612 0 0 792 0 0 cm /Scan Do Q\n{}", text(3));
    let dollars = rows.iter().map(|row| row.matches('$').count()).sum();
    (page_pdf(layer, Some(raster_of(text(0)))), dollars)
}

#[tokio::test]
async fn a_hidden_layer_of_zero_amounts_is_not_read() {
    let dashes = ["$ -    $ -    ( $ - )    $ -    % -    $ -    ** $ -"; 12];
    let mut headed = vec!["Quarterly Balance Sheet"];
    headed.extend(dashes);
    for rows in [&dashes[..], &headed[..]] {
        let (pdf, dollars) = amounts_scan(rows);

        let automatic = extract(&pdf, &default_config_with_pages()).await;

        assert!(!automatic.metadata.ocr_used, "{}", automatic.content);
        assert_eq!(automatic.content.matches('$').count(), dollars, "{}", automatic.content);
    }
}

const BAR_WIDTHS: [usize; 12] = [12, 25, 18, 31, 22, 40, 15, 28, 35, 20, 33, 26];

/// Known limit: a text bar chart is a correct layer that the rule still selects, and OCR reads its
/// marks as letters. `fixtures/pdf_symbol_layer_bar_chart/make.py` makes this page with `pdftoppm`.
#[tokio::test]
async fn known_limit_a_bar_chart_of_one_symbol_is_read_as_letters() {
    let pdf = include_bytes!("fixtures/pdf_symbol_layer_bar_chart/bar-chart.pdf");

    let automatic = extract(pdf, &default_config_with_pages()).await;

    assert!(automatic.metadata.ocr_used, "{}", automatic.content);
    assert!(
        automatic.content.matches('*').count() < BAR_WIDTHS.iter().sum::<usize>() / 2,
        "the marks are read now, so change this test and the stated limit: {}",
        automatic.content
    );
}

/// The same limit on the chart as this library's renderer rasterizes it.
#[tokio::test]
async fn known_limit_a_bar_chart_in_another_rendering_is_read_as_letters() {
    let rows: Vec<String> = BAR_WIDTHS
        .iter()
        .enumerate()
        .map(|(row, &width)| format!("Q{row} {}", "*".repeat(width)))
        .collect();
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    let (pdf, _) = amounts_scan(&rows);

    let automatic = extract(&pdf, &default_config_with_pages()).await;

    assert!(automatic.metadata.ocr_used, "{}", automatic.content);
    assert!(
        automatic.content.matches('*').count() < BAR_WIDTHS.iter().sum::<usize>() / 2,
        "the marks are read now, so change this test and the stated limit: {}",
        automatic.content
    );
}

#[cfg(feature = "ocr-tesseract-bundled-eng")]
const HELD_RENDER_LIMIT_SECS: u64 = 3;

/// Runs `call` with a render that is held until the call has returned, and fails when the call waits for the
/// render. Also tells whether the render began before the time limit.
#[cfg(feature = "ocr-tesseract-bundled-eng")]
async fn with_a_held_render<F>(
    call: impl FnOnce(ExtractInput, ExtractionConfig, ExtractOptions) -> F,
) -> (F::Output, bool)
where
    F: std::future::Future,
{
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::sync::{Arc, Mutex, OnceLock, atomic::AtomicBool, atomic::Ordering};
    use std::time::{Duration, Instant};
    use xberg::core::config::{RenderAdmissionDecision, RenderAdmissionHook};

    let (release, held) = channel::<()>();
    let (held, overran) = (Mutex::new(held), Arc::new(AtomicBool::new(false)));
    let began = Arc::new(OnceLock::new());
    let (hook_overran, hook_began) = (Arc::clone(&overran), Arc::clone(&began));
    let config = ExtractionConfig {
        extraction_timeout_secs: HELD_RENDER_LIMIT_SECS,
        ..default_config_with_pages()
    };
    let options = ExtractOptions::new().with_render_admission_hook(RenderAdmissionHook::new(move |_| {
        hook_began.get_or_init(Instant::now);
        let wait = held.lock().unwrap().recv_timeout(Duration::from_secs(300));
        hook_overran.fetch_or(wait == Err(RecvTimeoutError::Timeout), Ordering::SeqCst);
        RenderAdmissionDecision::Admit
    }));
    let pdf = page_pdf(symbol_layer(COMPLETE), Some(make_raster()));

    let limit = Instant::now() + Duration::from_secs(HELD_RENDER_LIMIT_SECS);
    let result = call(ExtractInput::from_bytes(pdf, "application/pdf", None), config, options).await;

    assert!(!overran.load(Ordering::SeqCst), "the call waited for the held render");
    drop(release);
    (result, began.get().is_some_and(|began| *began < limit))
}

/// The call ended without an error and kept the text layer, with a warning.
#[cfg(feature = "ocr-tesseract-bundled-eng")]
fn assert_the_layer_is_kept(mut result: xberg::ExtractionResult) {
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.results.len(), 1);
    let document = result.results.remove(0);
    assert!(!document.content.trim().is_empty(), "the text layer was lost");
    assert!(
        !document.content.chars().any(char::is_alphanumeric),
        "{}",
        document.content
    );
    assert!(
        document
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "timeout"),
        "{:?}",
        document.processing_warnings
    );
}

/// A render that runs on past the time limit leaves the text layer. Only a limit that ends before any render has
/// begun, on a slow host, is an error.
#[cfg(feature = "ocr-tesseract-bundled-eng")]
#[tokio::test(flavor = "multi_thread")]
async fn a_render_held_past_the_time_limit_returns_the_text_layer() {
    let (result, began_in_time) = with_a_held_render(|input, config, options| async move {
        xberg::extract_with_options(input, &config, &options).await
    })
    .await;

    match result {
        Err(xberg::XbergError::Timeout { limit_ms, .. }) if !began_in_time => {
            assert_eq!(limit_ms, HELD_RENDER_LIMIT_SECS * 1000);
        }
        result => assert_the_layer_is_kept(result.expect("the time limit is not an error once a render has begun")),
    }
}

/// The batch entry point has its own timer around each input. It must give the same grace.
#[cfg(feature = "ocr-tesseract-bundled-eng")]
#[tokio::test(flavor = "multi_thread")]
async fn a_render_held_past_the_time_limit_returns_the_text_layer_from_a_batch() {
    let (batch, began_in_time) = with_a_held_render(|input, config, options| async move {
        xberg::extract_batch_with_options(vec![input], &config, &options).await
    })
    .await;

    let batch = batch.expect("the batch runs");
    match batch.errors.first() {
        Some(error) if !began_in_time => assert_eq!(error.error_type, "timeout", "{error:?}"),
        _ => assert_the_layer_is_kept(batch),
    }
}

// ~keep Needs an unoptimized build: an optimized one reads the pages before the shortest limit.
#[cfg(all(feature = "ocr-tesseract-bundled-eng", debug_assertions))]
#[tokio::test(flavor = "multi_thread")]
async fn a_time_limit_during_a_symbol_layer_read_returns_a_result_not_an_error() {
    const SCANS: usize = 40;
    // No heading row. The same heading on every page is removed as a running header once enough pages
    // are read, so the words of a page would depend on how far the read got.
    const BODY: &[usize] = &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
    let mut native_operators = String::new();
    add_text(&mut native_operators, BODY, 1.0, 0.0, 0, None);
    let raster = raster_of(native_operators.clone());
    let mut pages = vec![(native_operators, None)];
    pages.extend((0..SCANS).map(|_| (symbol_layer(BODY), Some(raster.clone()))));
    let pdf = pages_pdf(pages);

    // A loaded host can read no page within a limit, or meet a page slower than every page before
    // it. The limit is then tried longer.
    for secs in [6, 12, 24, 48, 96] {
        let config = ExtractionConfig {
            extraction_timeout_secs: secs,
            ..default_config_with_pages()
        };
        let options = xberg::cancellation::ExtractOptions::new().with_max_threads(1);
        let input = ExtractInput::from_bytes(pdf.clone(), "application/pdf", None);
        let mut batch = match xberg::extract_with_options(input, &config, &options).await {
            Err(xberg::XbergError::Timeout { .. }) => continue,
            other => other.expect("a document that reaches the time limit returns the pages it finished"),
        };
        assert!(batch.errors.is_empty(), "{:?}", batch.errors.len());
        let document = batch.results.remove(0);
        let warning = document
            .processing_warnings
            .iter()
            .find(|warning| warning.source == "timeout")
            .unwrap_or_else(|| {
                panic!(
                    "the limit must cut the document short: {:?}",
                    document.processing_warnings
                )
            });
        if warning.message.starts_with("OCR did not finish") {
            continue;
        }
        let first_unread: usize = warning
            .message
            .split("page ")
            .nth(1)
            .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok())
            .unwrap_or_else(|| panic!("the warning names no page: {}", warning.message));
        if first_unread == 2 {
            continue;
        }
        let pages = &document.pages;
        for page in &pages[..first_unread - 1] {
            let read: Vec<&str> = page.content.split_whitespace().collect();
            assert_eq!(read, expected(BODY), "page {}", page.page_number);
        }
        let unread = &pages[first_unread - 1].content;
        assert!(!unread.trim().is_empty(), "the unread page lost its native text");
        assert!(
            !unread.chars().any(char::is_alphanumeric),
            "page {first_unread} was read"
        );
        return;
    }
    panic!("no limit tried read a scanned page");
}
