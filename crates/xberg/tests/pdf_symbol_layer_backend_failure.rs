//! A scanned page whose hidden layer holds only symbols is read by OCR under a default config. If the
//! OCR backend fails, the extraction still succeeds, keeps the native text and reports the failure
//! (see <https://github.com/xberg-io/xberg/issues/4720>).

#![cfg(all(feature = "pdf", feature = "ocr"))]

mod helpers;

use async_trait::async_trait;
use helpers::extract_bytes_document_blocking;
use lopdf::{Dictionary, Document, Object, Stream, dictionary};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use xberg::ExtractedDocument;
use xberg::core::config::{ExtractionConfig, OcrConfig, PageConfig};
use xberg::plugins::{
    OcrBackend, OcrBackendType, Plugin, clear_ocr_backends, register_ocr_backend, unregister_ocr_backend,
};

const FAILURE: &str = "stub backend failure";

struct FailingBackend;

impl Plugin for FailingBackend {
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
impl OcrBackend for FailingBackend {
    async fn process_image(&self, _image_bytes: &[u8], _config: &OcrConfig) -> xberg::Result<ExtractedDocument> {
        Err(xberg::XbergError::Ocr {
            message: FAILURE.to_string(),
            source: None,
        })
    }
    fn supports_language(&self, _language: &str) -> bool {
        true
    }
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
}

/// One page: a full-page grey raster under an invisible layer of symbols.
fn symbol_layer_scan() -> Vec<u8> {
    symbol_layer_page(8, &[])
}

/// The page of [`symbol_layer_scan`] with `lines` of symbols and one push button for each caption.
fn symbol_layer_page(lines: i32, captions: &[&str]) -> Vec<u8> {
    let mut document = Document::with_version("1.4");
    let pages = document.new_object_id();
    let font = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
    });
    let raster = document.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8,
            "Width" => 612, "Height" => 792,
        },
        vec![0xA0; 612 * 792],
    ));
    let mut operators = "q 612 0 0 792 0 0 cm /Scan Do Q\nBT /F1 11 Tf 3 Tr\n".to_owned();
    for line in 0..lines {
        let y = 740 - 16 * line;
        operators.push_str(&format!(
            "1 0 0 1 36 {y} Tm (? ?? ??? ???? ????? ?????? ??????? ???????? ?????????) Tj\n"
        ));
    }
    operators.push_str("ET\n");
    let content = document.add_object(Stream::new(Dictionary::new(), operators.into_bytes()));
    let page = document.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! {
            "Font" => dictionary! { "F1" => font },
            "XObject" => dictionary! { "Scan" => raster },
        },
        "Contents" => content,
    });
    let annotations: Vec<Object> = captions
        .iter()
        .zip(0_i64..)
        .map(|(caption, index)| {
            let appearance = document.add_object(Stream::new(
                dictionary! {
                    "Type" => "XObject", "Subtype" => "Form",
                    "BBox" => vec![0.into(), 0.into(), 200.into(), 24.into()],
                    "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
                },
                format!("BT /F1 10 Tf 8 8 Td ({caption}) Tj ET").into_bytes(),
            ));
            let bottom = 200 - 40 * index;
            Object::Reference(document.add_object(dictionary! {
                "Type" => "Annot", "Subtype" => "Widget", "FT" => "Btn", "Ff" => 65_536, "F" => 4,
                "T" => Object::string_literal(format!("button{index}")),
                "Rect" => vec![60.into(), bottom.into(), 260.into(), (bottom + 24).into()],
                "AP" => dictionary! { "N" => appearance },
            }))
        })
        .collect();
    if let Ok(Object::Dictionary(page_dictionary)) = document.get_object_mut(page) {
        page_dictionary.set("Annots", annotations);
    }
    document.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1 }),
    );
    let form = dictionary! { "Fields" => Vec::<Object>::new() };
    let root = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages, "AcroForm" => form });
    document.trailer.set("Root", root);
    document.compress();
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("serialize synthetic PDF");
    bytes
}

/// The tests replace the process-wide OCR backends, so one runs at a time.
static REGISTRY: Mutex<()> = Mutex::new(());

fn default_config() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

struct HangingBackend;

static HANGING_CALLS: AtomicUsize = AtomicUsize::new(0);

impl Plugin for HangingBackend {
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
impl OcrBackend for HangingBackend {
    async fn process_image(&self, _image_bytes: &[u8], _config: &OcrConfig) -> xberg::Result<ExtractedDocument> {
        HANGING_CALLS.fetch_add(1, Ordering::SeqCst);
        std::future::pending().await
    }
    fn supports_language(&self, _language: &str) -> bool {
        true
    }
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
}

#[test]
fn a_read_that_does_not_come_back_returns_the_symbol_layer_at_the_time_limit() {
    let _registry = REGISTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _ = unregister_ocr_backend("tesseract");
    register_ocr_backend(Arc::new(HangingBackend)).expect("the stub backend registers");
    // The limit leaves time for a debug build to render the page, so that the read starts.
    let config = ExtractionConfig {
        extraction_timeout_secs: Some(30),
        ..default_config()
    };
    let result = extract_bytes_document_blocking(&symbol_layer_scan(), "application/pdf", &config);
    unregister_ocr_backend("tesseract").expect("the stub backend unregisters");
    let document = result.expect("the time limit must not fail a read the caller did not ask for");
    assert_eq!(HANGING_CALLS.load(Ordering::SeqCst), 1, "the backend was not reached");

    assert!(document.content.contains("??? ????"), "{:?}", document.content);
    assert!(
        document
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "timeout"),
        "{:?}",
        document.processing_warnings
    );
}

#[test]
fn without_an_ocr_backend_the_symbol_layer_is_not_read() {
    let _registry = REGISTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    clear_ocr_backends().expect("the backends unregister");
    let document = extract_bytes_document_blocking(&symbol_layer_scan(), "application/pdf", &default_config())
        .expect("a symbol layer without a backend is native text");

    assert!(document.content.contains("??? ????"), "{:?}", document.content);
    assert!(
        document.ocr_page_failures.iter().flatten().next().is_none(),
        "a read was tried: {:?}",
        document.ocr_page_failures
    );
    assert!(
        !document
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "ocr"),
        "{:?}",
        document.processing_warnings
    );
}

#[test]
fn a_failing_backend_keeps_the_symbol_layer_and_reports_the_failure() {
    let _registry = REGISTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _ = unregister_ocr_backend("tesseract");
    register_ocr_backend(Arc::new(FailingBackend)).expect("the stub backend registers");
    let config = default_config();
    let result = extract_bytes_document_blocking(&symbol_layer_scan(), "application/pdf", &config);
    unregister_ocr_backend("tesseract").expect("the stub backend unregisters");
    let document = result.expect("a failed read of a symbol layer must not fail the extraction");

    assert!(
        document.content.contains("??? ????"),
        "the native text was lost: {:?}",
        document.content
    );
    assert!(
        document
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains(FAILURE)),
        "the failure must be reported: {:?}",
        document.processing_warnings
    );
    assert_eq!(
        document
            .ocr_page_failures
            .iter()
            .flatten()
            .map(|failure| (failure.page, failure.recovered))
            .collect::<Vec<_>>(),
        vec![(1, true)]
    );
}

const READ: &str = "The scanned timetable lists the winter crossings of the ferry.";

struct ReadingBackend;

impl Plugin for ReadingBackend {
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
impl OcrBackend for ReadingBackend {
    async fn process_image(&self, _image_bytes: &[u8], _config: &OcrConfig) -> xberg::Result<ExtractedDocument> {
        let mut document = ExtractedDocument::default();
        document.content = READ.to_string();
        Ok(document)
    }
    fn supports_language(&self, _language: &str) -> bool {
        true
    }
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
}

#[test]
fn a_button_caption_does_not_keep_a_symbol_layer_from_ocr() {
    let _registry = REGISTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _ = unregister_ocr_backend("tesseract");
    register_ocr_backend(Arc::new(ReadingBackend)).expect("the stub backend registers");
    // Few and short words: a tenth of the characters, and nothing else that judges a page sees them.
    let read: Vec<String> = [&[][..], &["Print page", "Go to top of it"]]
        .into_iter()
        .map(|captions| {
            extract_bytes_document_blocking(&symbol_layer_page(3, captions), "application/pdf", &default_config())
                .expect("the PDF extracts")
                .content
        })
        .collect();
    unregister_ocr_backend("tesseract").expect("the stub backend unregisters");

    for content in read {
        assert!(content.contains(READ), "{content:?}");
    }
}
