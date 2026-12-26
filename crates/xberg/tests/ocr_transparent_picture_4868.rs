//! OCR of a transparent picture, end to end with the Tesseract engine (#4868, #4716).

#![cfg(all(feature = "ocr", feature = "pdf"))]

mod helpers;

use helpers::{extract_uri_document_blocking, get_test_file_path, skip_if_missing};
use xberg::core::config::{ExtractionConfig, OcrConfig};
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin};
use xberg::types::{ExtractedDocument, OcrConfidence, OcrElement, OcrElementLevel};

const WIDTH: usize = 900;
const HEIGHT: usize = 420;
const SCALE: usize = 5;

/// The rows of the 5x7 glyphs that the two labels need, one bit for each column.
fn glyph(letter: char) -> [u8; 7] {
    match letter {
        'A' => [0x0e, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
        'C' => [0x0e, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0e],
        'D' => [0x1e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1e],
        'E' => [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x1f],
        'G' => [0x0e, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0e],
        'H' => [0x11, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
        'I' => [0x0e, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0e],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1f],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'P' => [0x1e, 0x11, 0x11, 0x1e, 0x10, 0x10, 0x10],
        'R' => [0x1e, 0x11, 0x11, 0x1e, 0x14, 0x12, 0x11],
        'S' => [0x0f, 0x10, 0x10, 0x0e, 0x01, 0x01, 0x1e],
        'T' => [0x1f, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        _ => [0; 7],
    }
}

/// A picture whose transparent pixels are all stored as black, with its colour and alpha samples.
struct Picture {
    rgb: Vec<u8>,
    alpha: Vec<u8>,
}

impl Picture {
    fn paint(&mut self, x: usize, y: usize, color: [u8; 3]) {
        let at = y * WIDTH + x;
        self.rgb[3 * at..3 * at + 3].copy_from_slice(&color);
        self.alpha[at] = u8::MAX;
    }

    fn label(&mut self, text: &str, left: usize, top: usize) {
        self.label_at_alpha(text, left, top, u8::MAX);
    }

    fn label_at_alpha(&mut self, text: &str, mut left: usize, top: usize, alpha: u8) {
        for letter in text.chars() {
            for (row, bits) in glyph(letter).into_iter().enumerate() {
                for column in (0..5).filter(|column| bits & (0x10 >> column) != 0) {
                    for y in 0..SCALE {
                        for x in 0..SCALE {
                            let (x, y) = (left + column * SCALE + x, top + row * SCALE + y);
                            self.paint(x, y, [0, 0, 0]);
                            self.alpha[y * WIDTH + x] = alpha;
                        }
                    }
                }
            }
            left += 6 * SCALE;
        }
    }
}

fn stream(dictionary: &str, data: &[u8]) -> Vec<u8> {
    let mut object = format!("<< {dictionary} /Length {} >>\nstream\n", data.len()).into_bytes();
    object.extend_from_slice(data);
    object.extend_from_slice(b"\nendstream");
    object
}

/// The generated file of #4868: two text lines around pictures with dark labels on transparent pixels
/// that hide black. A coloured box gives each picture more than one visible colour.
fn pdf_with_dark_labels_over_hidden_black(count: usize) -> Vec<u8> {
    pdf_of_pictures(&dark_labels(), count)
}

/// The same pictures with a white box, so each one has both dark and light ink.
fn pdf_with_dark_and_light_ink(count: usize) -> Vec<u8> {
    let mut picture = dark_labels();
    for y in 170..250 {
        for x in 600..700 {
            picture.paint(x, y, [255, 255, 255]);
        }
    }
    pdf_of_pictures(&picture, count)
}

fn dark_labels() -> Picture {
    let mut picture = Picture {
        rgb: vec![0; 3 * WIDTH * HEIGHT],
        alpha: vec![0; WIDTH * HEIGHT],
    };
    for y in 170..250 {
        for x in 330..570 {
            let green = u8::try_from(90 + (x - 330) / 4).expect("a colour sample");
            picture.paint(x, y, [40, green, 200]);
        }
    }
    picture.label("DETECT THE SIGNAL", 60, 60);
    picture.label("PRINT THE RESULT", 60, 320);
    picture
}

/// Two text lines around `count` copies of `picture`, each with its alpha as a soft mask.
fn pdf_of_pictures(picture: &Picture, count: usize) -> Vec<u8> {
    let size = format!("/Type /XObject /Subtype /Image /Width {WIDTH} /Height {HEIGHT} /BitsPerComponent 8");
    let mut page =
        "BT /F1 12 Tf 72 760 Td (The charts below show the two steps of the method in order.) Tj ET\n".to_string();
    let mut names = String::new();
    let mut images = Vec::new();
    for index in 0..count {
        let bottom = 520 - 220 * index;
        page.push_str(&format!("q 432 0 0 201.6 72 {bottom} cm /Im{index} Do Q\n"));
        let number = 6 + 2 * index;
        names.push_str(&format!("/Im{index} {number} 0 R "));
        // One sample differs, so no two pictures are the same picture.
        let mut rgb = picture.rgb.clone();
        rgb[3 * (200 * WIDTH + 400)] = u8::try_from(index).expect("a colour sample");
        images.push(stream(
            &format!("{size} /ColorSpace /DeviceRGB /SMask {} 0 R", number + 1),
            &rgb,
        ));
        images.push(stream(&format!("{size} /ColorSpace /DeviceGray"), &picture.alpha));
    }
    page.push_str("BT /F1 12 Tf 72 40 Td (Both steps run once for each picture of the series.) Tj ET\n");
    let page_object = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> /XObject << {names}>> >> >>"
    );
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        page_object.into_bytes(),
        stream("", page.as_bytes()),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    objects.extend(images);

    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    let count = objects.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {count}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

fn ocr_text(path: &std::path::Path) -> String {
    let config = ExtractionConfig {
        ocr: Some(OcrConfig::default()),
        use_cache: false,
        ..Default::default()
    };
    extract_uri_document_blocking(path, Some("application/pdf"), &config)
        .expect("extraction")
        .content
}

/// #4868: dark labels over transparent pixels that hide black are unreadable as stored.
#[test]
fn dark_labels_over_hidden_black_are_read() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = directory.path().join("transparent.pdf");
    std::fs::write(&path, pdf_with_dark_labels_over_hidden_black(1)).expect("write the PDF");

    let text = ocr_text(&path);

    for label in ["SIGNAL", "RESULT"] {
        assert!(text.contains(label), "{label} is missing from:\n{text}");
    }
}

/// The colours of the pictures of this document carry their content, and a background loses these labels.
/// The preprocessing block and the larger size limit are what lets OCR composite these large pictures.
#[test]
fn labels_that_a_background_hides_are_still_read() {
    const DOCUMENT: &str = "pdf/nougat_005.pdf";
    if skip_if_missing(DOCUMENT) {
        return;
    }

    let config: ExtractionConfig = serde_json::from_str(
        r#"{"use_cache": false,
            "ocr": {"tesseract_config": {"preprocessing": {"invert_colors": false}}},
            "security_limits": {"max_content_size": 536870912}}"#,
    )
    .expect("the settings");
    let text = extract_uri_document_blocking(get_test_file_path(DOCUMENT), Some("application/pdf"), &config)
        .expect("extraction")
        .content;

    for (label, count) in [("Product", 5), ("chain", 6), ("diversion", 5), ("innovation", 5)] {
        let found = text.matches(label).count();
        assert!(found >= count, "{label}: {found} of {count} in:\n{text}");
    }
}

const SLOW_BACKEND: &str = "slow-added-read-test-backend";
const THREE_PICTURES_BACKEND: &str = "slow-added-read-of-three-test-backend";

/// A time limit in seconds that leaves this host ample time for all but the added reads: ten times what
/// the same extraction takes when no read is slow. The tests share one registry and run at the same time, so
/// each gives a `quick_backend` name of its own.
fn ample_time_limit(path: &std::path::Path, quick_backend: &'static str) -> u64 {
    let backend = SlowOffGrey(quick_backend, Default::default(), std::time::Duration::ZERO);
    xberg::plugins::register_ocr_backend(std::sync::Arc::new(backend)).expect("register the quick backend");
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: quick_backend.to_string(),
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };
    let started = std::time::Instant::now();
    let result = extract_uri_document_blocking(path, Some("application/pdf"), &config);
    let _ = xberg::plugins::unregister_ocr_backend(quick_backend);
    result.expect("an extraction without a time limit");
    5 + 10 * started.elapsed().as_secs()
}

/// Longer than any time limit of these tests.
const NEVER_IN_TIME: std::time::Duration = std::time::Duration::from_secs(3600);

/// Answers at once for a picture on grey, and after the duration for it on another background. After the
/// limit cut such a read, it refuses every read, as Tesseract does.
struct SlowOffGrey(&'static str, std::sync::atomic::AtomicBool, std::time::Duration);

/// Marks the engine as past the limit when a read that never ends is dropped.
struct Cut<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for Cut<'_> {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Plugin for SlowOffGrey {
    fn name(&self) -> &str {
        self.0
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

#[async_trait::async_trait]
impl OcrBackend for SlowOffGrey {
    async fn process_image(&self, image: &[u8], _config: &OcrConfig) -> xberg::Result<ExtractedDocument> {
        // The top left pixel of the picture is transparent, so it shows the background.
        let background = image::load_from_memory(image)
            .expect("a PNG")
            .into_rgb8()
            .get_pixel(0, 0)
            .0;
        if self.1.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(xberg::XbergError::Ocr {
                message: "the time limit is reached".to_string(),
                source: None,
            });
        }
        if background != [152, 152, 152] && !self.2.is_zero() {
            let _cut = Cut(&self.1);
            tokio::time::sleep(self.2).await;
        }
        let word = OcrElement {
            text: "FIRSTREAD".to_string(),
            level: OcrElementLevel::Word,
            confidence: OcrConfidence {
                detection: None,
                recognition: 0.9,
            },
            page_number: 1,
            ..Default::default()
        };
        let mut read = ExtractedDocument::default();
        read.content = "FIRSTREAD".to_string();
        read.ocr_elements = Some(vec![word]);
        Ok(read)
    }

    fn supports_language(&self, _lang: &str) -> bool {
        true
    }

    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
}

/// The time limit passes during an added read of a picture: the read on grey is still returned.
#[test]
fn a_time_limit_in_an_added_read_keeps_the_read_on_grey() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = directory.path().join("transparent.pdf");
    std::fs::write(&path, pdf_with_dark_and_light_ink(1)).expect("write the PDF");
    let limit = ample_time_limit(&path, "quick-added-read-test-backend");
    let backend = SlowOffGrey(SLOW_BACKEND, Default::default(), NEVER_IN_TIME);
    xberg::plugins::register_ocr_backend(std::sync::Arc::new(backend)).expect("register the slow backend");
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: SLOW_BACKEND.to_string(),
            ..Default::default()
        }),
        use_cache: false,
        extraction_timeout_secs: limit,
        ..Default::default()
    };

    let started = std::time::Instant::now();
    let result = extract_uri_document_blocking(&path, Some("application/pdf"), &config);
    let _ = xberg::plugins::unregister_ocr_backend(SLOW_BACKEND);

    let text = result.expect("the first read, not the timeout error").content;
    assert!(text.contains("FIRSTREAD"), "the first read is missing from:\n{text}");
    assert!(
        started.elapsed() >= std::time::Duration::from_secs(limit),
        "the limit was not reached"
    );
    assert!(started.elapsed() < NEVER_IN_TIME, "the added read was awaited");
}

/// The time limit keeps its meaning with more than one picture. When all reads on grey are done, the
/// document is returned. When an added read of one picture leaves the next ones unread, the
/// extraction ends with the timeout error.
#[test]
fn a_time_limit_drops_added_reads_only() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = directory.path().join("transparent.pdf");
    std::fs::write(&path, pdf_with_dark_and_light_ink(3)).expect("write the PDF");
    let limit = ample_time_limit(&path, "quick-added-read-of-three-test-backend");
    let extract = |max_threads| {
        // A new engine for each extraction: it has not seen the limit.
        let _ = xberg::plugins::unregister_ocr_backend(THREE_PICTURES_BACKEND);
        let backend = SlowOffGrey(THREE_PICTURES_BACKEND, Default::default(), NEVER_IN_TIME);
        xberg::plugins::register_ocr_backend(std::sync::Arc::new(backend)).expect("register the slow backend");
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: THREE_PICTURES_BACKEND.to_string(),
                ..Default::default()
            }),
            use_cache: false,
            extraction_timeout_secs: limit,
            ..Default::default()
        };
        let pdf = std::fs::read(&path).expect("read the PDF");
        let options = xberg::cancellation::ExtractOptions::new().with_max_threads(max_threads);
        helpers::extract_bytes_document_with_options_blocking(&pdf, "application/pdf", &config, &options)
    };

    let all_first_reads_done = extract(8);
    let pictures_left_unread = extract(1);
    let _ = xberg::plugins::unregister_ocr_backend(THREE_PICTURES_BACKEND);

    let text = all_first_reads_done
        .expect("three first reads, not the timeout error")
        .content;
    assert_eq!(
        text.matches("FIRSTREAD").count(),
        3,
        "a first read is missing from:\n{text}"
    );
    let error = pictures_left_unread
        .map(|read| read.content)
        .expect_err("two pictures were not read in time");
    assert!(matches!(error, xberg::XbergError::Timeout { .. }), "{error}");
}

/// A reader does not see text under a transparent pixel, so OCR does not print it. Text at half alpha
/// is visible. `light_box` adds a white box, so the picture has both dark and light ink.
fn assert_only_visible_text_is_printed(light_box: bool) {
    let mut picture = Picture {
        rgb: vec![255; 3 * WIDTH * HEIGHT],
        alpha: vec![0; WIDTH * HEIGHT],
    };
    picture.label("PRINT THE RESULT", 60, 40);
    picture.label_at_alpha("HIDDEN", 60, 130, 0);
    picture.label_at_alpha("UNSEEN", 60, 220, 1);
    picture.label_at_alpha("SIGNAL", 60, 310, 127);
    for y in 170..250 {
        for x in 560..800 {
            let color = if light_box && x >= 680 {
                [255, 255, 255]
            } else {
                [40, 90, 200]
            };
            picture.paint(x, y, color);
        }
    }
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = directory.path().join("hidden.pdf");
    std::fs::write(&path, pdf_of_pictures(&picture, 1)).expect("write the PDF");

    let text = ocr_text(&path);

    // OCR can misread a letter of the fainter word. On grey it reads "FESULT", and it is less sure of the
    // "RESULT" on white, so the text with a light box keeps the misread.
    let strong = if light_box { "PRINT" } else { "RESULT" };
    for label in [strong, "SIG"] {
        assert!(text.contains(label), "{label} is missing from:\n{text}");
    }
    for hidden in ["HIDDEN", "UNSEEN"] {
        assert!(!text.contains(hidden), "{hidden} is printed:\n{text}");
    }
}

#[test]
fn text_under_transparent_pixels_is_not_printed_from_a_picture_with_dark_ink() {
    assert_only_visible_text_is_printed(false);
}

#[test]
fn text_under_transparent_pixels_is_not_printed_from_a_picture_with_dark_and_light_ink() {
    assert_only_visible_text_is_printed(true);
}
