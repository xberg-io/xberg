//! A picture with two text sizes is read at two resolutions, and the words of both reads are kept.
//!
//! The read of a placed picture takes the lower of the placed resolution and the resolution the
//! glyphs imply. A picture that holds large words and small labels is also read at the resolution
//! its smaller text implies. A stub registered as `tesseract` records the `source_dpi` of each call.

#![allow(deprecated)]
#![cfg(all(feature = "pdf", feature = "ocr"))]

mod helpers;

use async_trait::async_trait;
use helpers::extract_bytes_document_blocking;
use std::sync::{Arc, Mutex};
use xberg::core::config::{ExtractionConfig, OcrConfig};
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, replace_ocr_backend, unregister_ocr_backend};
use xberg::{ExtractedDocument, OcrBoundingGeometry, OcrConfidence, OcrElement, OcrElementLevel};

const PAGE_PT: u32 = 400;
const RASTER_WIDTH_PX: u32 = 900;
const RASTER_HEIGHT_PX: u32 = 600;
/// 900 x 600 pixels over 216 x 144 points: 300 ppi.
const PLACED_AT_300: (u32, u32) = (216, 144);

/// Answers `high`, or `low` under 100 ppi.
struct RecordingBackend {
    high: ExtractedDocument,
    low: ExtractedDocument,
    dpis: Arc<Mutex<Vec<Option<f64>>>>,
}

impl Plugin for RecordingBackend {
    fn name(&self) -> &str {
        "tesseract"
    }
    fn version(&self) -> String {
        "1.0.0".to_string()
    }
    fn initialize(&self) -> xberg::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> xberg::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl OcrBackend for RecordingBackend {
    async fn process_image(&self, _image_bytes: &[u8], config: &OcrConfig) -> xberg::Result<ExtractedDocument> {
        let dpi = config.call_context.source_dpi().or_else(|| {
            config
                .backend_options
                .as_ref()
                .and_then(|options| options.get("source_dpi"))
                .and_then(serde_json::Value::as_f64)
        });
        self.dpis.lock().expect("calls lock").push(dpi);
        let is_low = dpi.is_some_and(|dpi| dpi < 100.0);
        Ok(if is_low { &self.low } else { &self.high }.clone())
    }
    fn supports_language(&self, _language: &str) -> bool {
        true
    }
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
}

/// A white raster with a row of `large_count` black squares of `large` pixels and a row of
/// `small_count` squares of `small` pixels, four glyph widths apart: two text sizes.
fn raster_of_two_sizes(large: u32, large_count: u32, small: u32, small_count: u32) -> Vec<u8> {
    let mut raster = vec![0xFFu8; (RASTER_WIDTH_PX * RASTER_HEIGHT_PX) as usize];
    for (row_top, size, count) in [(40u32, large, large_count), (300, small, small_count)] {
        for glyph in 0..count {
            let left = 20 + glyph * size * 4;
            for y in row_top..row_top + size {
                for x in left..left + size {
                    raster[(y * RASTER_WIDTH_PX + x) as usize] = 0x00;
                }
            }
        }
    }
    raster
}

fn pdf_with_raster(raster: &[u8]) -> Vec<u8> {
    assert_eq!(raster.len(), (RASTER_WIDTH_PX * RASTER_HEIGHT_PX) as usize);
    let (width, height) = PLACED_AT_300;
    let content = format!(
        "BT /F1 14 Tf 20 380 Td (The quick brown fox jumps over the lazy dog) Tj ET\n\
         q {width} 0 0 {height} 20 20 cm /Im0 Do Q\n"
    );
    let mut buf = Vec::<u8>::new();
    buf.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = Vec::new();
    offsets.push(buf.len());
    buf.extend_from_slice(b"1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n");
    offsets.push(buf.len());
    buf.extend_from_slice(b"2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1>>\nendobj\n");
    offsets.push(buf.len());
    buf.extend_from_slice(
        format!(
            "3 0 obj\n<</Type /Page /MediaBox [0 0 {PAGE_PT} {PAGE_PT}] /Parent 2 0 R /Contents 4 0 R \
             /Resources <</XObject <</Im0 5 0 R>> /Font <</F1 6 0 R>> >> >>\nendobj\n"
        )
        .as_bytes(),
    );
    offsets.push(buf.len());
    buf.extend_from_slice(
        format!(
            "4 0 obj\n<</Length {}>>\nstream\n{content}\nendstream\nendobj\n",
            content.len() + 1
        )
        .as_bytes(),
    );
    offsets.push(buf.len());
    buf.extend_from_slice(
        format!(
            "5 0 obj\n<</Type /XObject /Subtype /Image /Width {RASTER_WIDTH_PX} /Height {RASTER_HEIGHT_PX} \
             /ColorSpace /DeviceGray /BitsPerComponent 8 /Length {}>>\nstream\n",
            raster.len()
        )
        .as_bytes(),
    );
    buf.extend_from_slice(raster);
    buf.extend_from_slice(b"\nendstream\nendobj\n");
    offsets.push(buf.len());
    buf.extend_from_slice(b"6 0 obj\n<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>\nendobj\n");

    let xref_offset = buf.len();
    buf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for offset in &offsets {
        buf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    buf.extend_from_slice(format!("trailer\n<</Size {} /Root 1 0 R>>\n", offsets.len() + 1).as_bytes());
    buf.extend_from_slice(format!("startxref\n{xref_offset}\n%%EOF\n").as_bytes());
    buf
}

/// The resolutions the reads of the one picture of the PDF that holds `raster` carry, sorted.
fn stamps_of(raster: &[u8]) -> Vec<f64> {
    read_of(raster, None).0
}

/// The stamps of the reads of the picture, and the text the extraction of the PDF returns. The
/// caller states `stated_dpi` in the OCR config when it is given.
fn read_of(raster: &[u8], stated_dpi: Option<f64>) -> (Vec<f64>, String) {
    read_with(raster, stated_dpi, read("largeword", &[]), read("tinylabel", &[]))
}

/// A read with the text `content` and its words: the text, the confidence, the left and the top of each.
fn read(content: &str, words: &[(&str, f64, u32, u32)]) -> ExtractedDocument {
    let words = words.iter().map(|&(text, recognition, left, top)| {
        let geometry = OcrBoundingGeometry::Rectangle {
            left,
            top,
            width: 50,
            height: 12,
        };
        let confidence = OcrConfidence {
            detection: None,
            recognition,
        };
        OcrElement {
            text: text.to_string(),
            geometry,
            confidence,
            level: OcrElementLevel::Word,
            ..Default::default()
        }
    });
    let mut document = ExtractedDocument::default();
    document.content = content.to_string();
    document.ocr_elements = Some(words.collect());
    document
}

/// As [`read_of`], with a backend that answers `high` and `low`.
fn read_with(
    raster: &[u8],
    stated_dpi: Option<f64>,
    high: ExtractedDocument,
    low: ExtractedDocument,
) -> (Vec<f64>, String) {
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            backend_options: stated_dpi.map(|dpi| serde_json::json!({ "source_dpi": dpi })),
            ..Default::default()
        }),
        ocr_embedded_images: Some(true),
        use_cache: false,
        ..Default::default()
    };
    let dpis = Arc::new(Mutex::new(Vec::new()));
    let _ = unregister_ocr_backend("tesseract");
    let backend = RecordingBackend {
        high,
        low,
        dpis: dpis.clone(),
    };
    replace_ocr_backend(Arc::new(backend)).expect("the stub backend registers");
    let result = extract_bytes_document_blocking(&pdf_with_raster(raster), "application/pdf", &config);
    unregister_ocr_backend("tesseract").expect("the stub backend unregisters");
    let content = result.expect("extraction of the fixture must not error").content;
    let mut stamps: Vec<f64> = dpis
        .lock()
        .expect("calls lock")
        .iter()
        .map(|dpi| dpi.expect("every read carries a resolution"))
        .collect();
    stamps.sort_by(f64::total_cmp);
    (stamps, content)
}

/// The words of both reads reach the extracted text of the document; a picture with one text size
/// gives only the words of its one read.
#[test]
#[serial_test::serial]
fn the_words_of_both_reads_reach_the_extracted_text() {
    let (_, content) = read_of(&raster_of_two_sizes(33, 6, 8, 12), None);
    assert!(
        content.contains("largeword") && content.contains("tinylabel"),
        "got {content:?}"
    );
    let (_, content) = read_of(&raster_of_two_sizes(33, 6, 33, 0), None);
    assert!(
        content.contains("largeword") && !content.contains("tinylabel"),
        "got {content:?}"
    );
}

/// How often `48V` is in the text of a page whose picture gives the reads `high` and `low`.
fn copies_of_48v(high: ExtractedDocument, low: ExtractedDocument) -> usize {
    let (stamps, content) = read_with(&raster_of_two_sizes(33, 6, 8, 12), None, high, low);
    assert_eq!(stamps.len(), 2, "two reads, got {stamps:?}");
    content.split_whitespace().filter(|word| *word == "48V").count()
}

/// Two devices carry the label `48V`. The engine is unsure of the second one, and the first read has no
/// word there.
#[test]
#[serial_test::serial]
fn a_label_on_two_devices_is_kept_for_each_device() {
    let low = read(
        "48V CHARGER\n48V INVERTER",
        &[
            ("48V", 0.9, 20, 300),
            ("CHARGER", 0.9, 80, 300),
            ("48V", 0.2, 20, 400),
            ("INVERTER", 0.9, 80, 400),
        ],
    );
    assert_eq!(copies_of_48v(read("SCHEMATIC", &[("SCHEMATIC", 0.9, 20, 40)]), low), 2);
}

/// The second `48V` stands alone: no word is near it.
#[test]
#[serial_test::serial]
fn an_isolated_repeat_of_a_label_is_kept() {
    let low = read(
        "48V CHARGER\n\n48V",
        &[("48V", 0.9, 20, 300), ("CHARGER", 0.9, 80, 300), ("48V", 0.2, 700, 560)],
    );
    assert_eq!(copies_of_48v(read("SCHEMATIC", &[("SCHEMATIC", 0.9, 20, 40)]), low), 2);
}

/// The first read holds the only `48V`. The second read gives it twice at that place, the second time
/// unsure.
#[test]
#[serial_test::serial]
fn a_label_read_twice_at_one_place_is_kept_once() {
    let high = read("SCHEMATIC\n48V", &[("SCHEMATIC", 0.9, 20, 40), ("48V", 0.9, 20, 300)]);
    let low = read("48V 48V", &[("48V", 0.9, 21, 300), ("48V", 0.2, 24, 302)]);
    assert_eq!(copies_of_48v(high, low), 1);
}

/// Large words (33 px) and small labels (8 px): the labels imply 72 ppi and the words 275. Both reads run.
#[test]
#[serial_test::serial]
fn a_picture_with_two_text_sizes_is_read_at_both_resolutions() {
    let stamps = stamps_of(&raster_of_two_sizes(33, 6, 8, 12));
    assert_eq!(stamps.len(), 2, "two reads, got {stamps:?}");
    assert!(
        (stamps[0] - 72.0).abs() < 1e-6,
        "one read takes 72 ppi from the labels, got {stamps:?}"
    );
    assert!(
        (stamps[1] - 275.0).abs() < 1.0,
        "one read keeps about 275 ppi, got {stamps:?}"
    );
}

/// A resolution the caller states is the resolution of every read, so there is one read.
#[test]
#[serial_test::serial]
fn a_picture_is_read_once_at_the_resolution_the_caller_states() {
    let (stamps, content) = read_of(&raster_of_two_sizes(33, 6, 8, 12), Some(150.0));
    assert_eq!(stamps, [150.0]);
    assert!(content.contains("largeword"), "got {content:?}");
}

/// One text size: one read, at the resolution of that size, as before.
#[test]
#[serial_test::serial]
fn a_picture_with_one_text_size_is_read_once() {
    let stamps = stamps_of(&raster_of_two_sizes(33, 6, 33, 0));
    assert_eq!(stamps.len(), 1, "one read, got {stamps:?}");
    assert!(
        (stamps[0] - 275.0).abs() < 1.0,
        "the read takes about 275 ppi, got {stamps:?}"
    );
}

/// Specks far under the letter size are not a smaller text population: one read.
#[test]
#[serial_test::serial]
fn specks_beside_large_text_make_no_second_read() {
    let stamps = stamps_of(&raster_of_two_sizes(33, 6, 5, 12));
    assert_eq!(stamps.len(), 1, "one read, got {stamps:?}");
    assert!(
        (stamps[0] - 275.0).abs() < 1.0,
        "the read keeps about 275 ppi, got {stamps:?}"
    );
}

/// Fewer than five small components are not a population: one read.
#[test]
#[serial_test::serial]
fn a_few_small_components_make_no_second_read() {
    let stamps = stamps_of(&raster_of_two_sizes(33, 6, 10, 4));
    assert_eq!(stamps.len(), 1, "one read, got {stamps:?}");
    assert!(
        (stamps[0] - 275.0).abs() < 1.0,
        "the read keeps about 275 ppi, got {stamps:?}"
    );
}
