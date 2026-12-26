//! The optional-read allowance on the forced PDF and image OCR routes.

use crate::core::config::{ExtractionConfig, OcrConfig};
use crate::extractors::security::TEST_OPTIONAL_READS;
use serial_test::serial;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const BACKEND: &str = "ocr-call-budget-test";
const PAGES: usize = 2;
const IMAGES_PER_PAGE: usize = 3;
const IMAGE_SIDE: u32 = 64;

/// Reads nothing from a page, so every page is retried on each of its embedded images.
#[derive(Default)]
struct BlankBackend {
    calls: AtomicUsize,
    /// Whether an embedded image of [`scanned_pdf`] reads as text.
    reads_images: bool,
    /// Whether images are read with the built-in Tesseract's retries.
    stock_profile: bool,
}

impl crate::plugins::Plugin for BlankBackend {
    fn name(&self) -> &str {
        BACKEND
    }

    fn version(&self) -> String {
        "1.0.0".to_string()
    }

    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl crate::plugins::OcrBackend for BlankBackend {
    fn backend_type(&self) -> crate::plugins::OcrBackendType {
        crate::plugins::OcrBackendType::Custom
    }

    fn supports_language(&self, _lang: &str) -> bool {
        true
    }

    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            stock_tesseract_profile: self.stock_profile,
            ..Default::default()
        }
    }

    async fn process_image(
        &self,
        image_bytes: &[u8],
        _config: &OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let embedded =
            self.reads_images && image::load_from_memory(image_bytes).is_ok_and(|image| image.width() == IMAGE_SIDE);
        Ok(crate::types::ExtractedDocument {
            content: if embedded {
                format!("delivery note {call}")
            } else {
                String::new()
            },
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        })
    }
}

struct Cleanup;

impl Drop for Cleanup {
    fn drop(&mut self) {
        *TEST_OPTIONAL_READS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

/// Pages of embedded images; `white` images leave the page render blank.
fn scanned_pdf(white: bool) -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::with_version("1.7");
    let pages_id = document.new_object_id();
    let mut kids: Vec<Object> = Vec::new();
    for page in 0..PAGES {
        let mut images = lopdf::Dictionary::new();
        let mut content = String::new();
        for slot in 0..IMAGES_PER_PAGE {
            let shade = (40 * (page * IMAGES_PER_PAGE + slot)) as u8;
            let pixels = image::RgbImage::from_fn(IMAGE_SIDE, IMAGE_SIDE, |x, y| {
                image::Rgb(if white {
                    [u8::MAX; 3]
                } else {
                    [shade, x as u8 * 4, y as u8 * 4]
                })
            });
            let mut jpeg = std::io::Cursor::new(Vec::new());
            pixels.write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
            let id = document.add_object(Stream::new(
                dictionary! {
                    "Type" => "XObject", "Subtype" => "Image",
                    "Width" => i64::from(IMAGE_SIDE), "Height" => i64::from(IMAGE_SIDE),
                    "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "DCTDecode",
                },
                jpeg.into_inner(),
            ));
            images.set(format!("Im{slot}"), id);
            content.push_str(&format!("q 200 0 0 200 {} 300 cm /Im{slot} Do Q\n", slot * 200));
        }
        let contents = document.add_object(Stream::new(lopdf::Dictionary::new(), content.into_bytes()));
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => dictionary! { "XObject" => images },
            "Contents" => contents,
        });
        kids.push(page.into());
    }
    document.objects.insert(
        pages_id,
        dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => PAGES as i64 }.into(),
    );
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    document.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

/// The backend calls and the extracted document of one extraction with `limit` optional reads.
async fn extract(
    backend: BlankBackend,
    bytes: &[u8],
    mime_type: &str,
    limit: Option<u32>,
) -> (usize, crate::types::ExtractedDocument) {
    let _cleanup = Cleanup;
    let backend = Arc::new(backend);
    *TEST_OPTIONAL_READS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = limit.map(|limit| (BACKEND, limit));
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: BACKEND.to_string(),
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
    .with_plugin_set(crate::plugins::set::PluginSet::with_only_ocr_backend(backend.clone()));

    let document = Box::pin(crate::core::extractor::extract_bytes(bytes, mime_type, &config))
        .await
        .expect("the input is extracted");

    (backend.calls.load(Ordering::SeqCst), document)
}

fn warnings_containing(document: &crate::types::ExtractedDocument, part: &str) -> Vec<String> {
    document
        .processing_warnings
        .iter()
        .filter(|warning| warning.message.contains(part))
        .map(|warning| warning.message.to_string())
        .collect()
}

async fn read_scan(limit: Option<u32>) -> (usize, crate::types::ExtractedDocument) {
    extract(BlankBackend::default(), &scanned_pdf(false), "application/pdf", limit).await
}

#[tokio::test]
#[serial]
async fn ocr_call_budget_refuses_retries_past_the_page_limit_but_no_first_read() {
    let (calls, document) = read_scan(Some(1)).await;

    assert_eq!(calls, PAGES + PAGES, "one first read and one retry per page");
    assert_eq!(
        warnings_containing(&document, "Optional OCR retries"),
        ["Optional OCR retries were skipped on 2 page(s): the limit of 1 optional reads per page was reached."]
    );
}

#[tokio::test]
#[serial]
async fn ocr_call_budget_does_not_report_a_refused_image_as_retried() {
    let (calls, document) = read_scan(Some(0)).await;

    assert_eq!(calls, PAGES, "one first read per page");
    let image_warnings = warnings_containing(&document, "image XObject");
    assert!(image_warnings.is_empty(), "{image_warnings:?}");
}

#[tokio::test]
#[serial]
async fn ocr_call_budget_leaves_a_page_within_the_default_limit_alone() {
    let (calls, document) = read_scan(None).await;

    assert_eq!(calls, PAGES + PAGES * IMAGES_PER_PAGE);
    let warnings = warnings_containing(&document, "Optional OCR retries");
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[tokio::test]
#[serial]
async fn ocr_call_budget_does_not_count_the_images_of_a_blank_render() {
    let backend = BlankBackend {
        reads_images: true,
        ..Default::default()
    };

    let (calls, document) = extract(backend, &scanned_pdf(true), "application/pdf", Some(1)).await;

    assert_eq!(calls, PAGES + PAGES * IMAGES_PER_PAGE);
    assert_eq!(
        document.content.matches("delivery note").count(),
        PAGES * IMAGES_PER_PAGE,
        "{}",
        document.content
    );
    let warnings = warnings_containing(&document, "Optional OCR retries");
    assert!(warnings.is_empty(), "{warnings:?}");
}

fn image_backend() -> BlankBackend {
    BlankBackend {
        stock_profile: true,
        ..Default::default()
    }
}

fn striped(x: u32) -> u8 {
    if x % 20 < 10 { 0 } else { u8::MAX }
}

#[tokio::test]
#[serial]
async fn ocr_call_budget_covers_the_retries_of_an_image() {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_fn(200, 100, |x, _| image::Rgb([striped(x); 3]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();

    let (unlimited_calls, _) = extract(image_backend(), &png, "image/png", None).await;
    let (calls, document) = extract(image_backend(), &png, "image/png", Some(0)).await;

    assert_eq!(unlimited_calls, 2, "a read without words is retried");
    assert_eq!(calls, 1);
    assert_eq!(
        warnings_containing(&document, "Optional OCR retries"),
        ["Optional OCR retries were skipped on 1 page(s): the limit of 0 optional reads per page was reached."]
    );
}

#[tokio::test]
#[serial]
async fn ocr_call_budget_counts_each_tiff_frame_as_a_page() {
    let mut tiff = std::io::Cursor::new(Vec::new());
    {
        let mut encoder = tiff::encoder::TiffEncoder::new(&mut tiff).expect("tiff encoder");
        let pixels: Vec<u8> = (0..200 * 100).map(|index| striped(index % 200)).collect();
        for _ in 0..2 {
            encoder
                .write_image::<tiff::encoder::colortype::Gray8>(200, 100, &pixels)
                .expect("write frame");
        }
    }

    let (calls, document) = extract(image_backend(), &tiff.into_inner(), "image/tiff", Some(0)).await;

    assert_eq!(calls, 2, "one first read per frame");
    assert_eq!(
        warnings_containing(&document, "Optional OCR retries"),
        ["Optional OCR retries were skipped on 2 page(s): the limit of 0 optional reads per page was reached."]
    );
}
