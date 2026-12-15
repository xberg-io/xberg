//! End-to-end reads of a scanned page under a thin text layer, and the OCR registry the native phase sees.

use crate::core::config::{ExtractionConfig, OcrConfig, PdfConfig};
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const PROSE: &[u8] = include_bytes!("../../../tests/fixtures/ocr/raster_prose_stubs_2313.pdf");
const STAND_IN_TEXT: &str = "zebra quartz marmalade picture words";
const SCAN_HEADER: &str = "Minutes of the municipal library planning committee and public consultation working group";
const NATIVE_LINE: &str = "The committee met on Tuesday to discuss the budget for the coming year";

/// A stand-in OCR backend that counts the images it reads.
struct StandIn {
    name: String,
    reads: AtomicUsize,
}

impl StandIn {
    fn named(name: &str) -> Arc<Self> {
        Arc::new(Self {
            name: name.to_owned(),
            reads: AtomicUsize::new(0),
        })
    }
}

impl Plugin for StandIn {
    fn name(&self) -> &str {
        &self.name
    }
    fn version(&self) -> String {
        "1.0.0".to_owned()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for StandIn {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(crate::ExtractedDocument {
            // The read holds the native lines of the scan page, or the route keeps the native page. ~keep
            content: format!("{SCAN_HEADER}\n\n{STAND_IN_TEXT}\n\nPage 7"),
            ..Default::default()
        })
    }
}

/// Page 1 holds native prose, page 2 is the prose scan under a thin text layer.
fn native_page_then_scan() -> Vec<u8> {
    use lopdf::{Object, Stream, dictionary};
    let mut pdf = lopdf::Document::load_mem(PROSE).unwrap();
    let scan = pdf.get_pages()[&1];
    let pages_id = pdf
        .get_object(scan)
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Parent")
        .unwrap()
        .as_reference()
        .unwrap();
    let font = pdf.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let text: String = (0..30)
        .map(|row| {
            format!(
                "BT /F1 11 Tf 1 0 0 1 72 {} Tm ({NATIVE_LINE}, line {row}.) Tj ET\n",
                720 - 20 * row
            )
        })
        .collect();
    let content = pdf.add_object(Stream::new(dictionary! {}, text.into_bytes()));
    let native = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages_id, "Contents" => content,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    let pages = pdf.get_object_mut(pages_id).unwrap().as_dict_mut().unwrap();
    pages
        .get_mut(b"Kids")
        .unwrap()
        .as_array_mut()
        .unwrap()
        .insert(0, Object::Reference(native));
    pages.set("Count", 2);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    bytes
}

/// The native phase runs on the blocking pool. A test that scopes its own OCR registry must reach the
/// automatic-backend check made there, or that check reads the registry of the whole process.
#[tokio::test(flavor = "multi_thread")]
async fn the_native_pdf_phase_sees_the_ocr_registry_of_its_test_task() {
    crate::plugins::ensure_ocr_backends_initialized();
    assert!(
        crate::plugins::registry::automatic_ocr_backend_is_registered(),
        "the process registry holds the automatic backend"
    );
    let elsewhere = StandIn::named("not-the-automatic-backend");
    let (in_task, in_phase) = crate::plugins::registry::with_test_ocr_backend(elsewhere, async {
        let in_task = crate::plugins::registry::automatic_ocr_backend_is_registered();
        let in_phase =
            super::spawn_pdf_blocking(|| Ok(crate::plugins::registry::automatic_ocr_backend_is_registered()))
                .await
                .unwrap();
        (in_task, in_phase)
    })
    .await;
    assert!(!in_task, "the test task sees its own registry");
    assert!(
        !in_phase,
        "the native phase sees the registry of the task that started it"
    );
}

async fn read_mixed(extract_annotations: Option<bool>, extract_pages: bool) -> (crate::ExtractedDocument, usize) {
    let backend = StandIn::named(&OcrConfig::default().backend);
    let config = ExtractionConfig {
        use_cache: false,
        pdf_options: extract_annotations.map(|extract_annotations| PdfConfig {
            extract_annotations,
            ..Default::default()
        }),
        pages: extract_pages.then(|| crate::core::config::PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let pdf = native_page_then_scan();
    let result = crate::plugins::registry::with_test_ocr_backend(
        backend.clone(),
        crate::core::extractor::extract_bytes(&pdf, "application/pdf", &config),
    )
    .await
    .expect("the mixed PDF extracts");
    (result, backend.reads.load(Ordering::SeqCst))
}

fn assert_scan_page_read(label: &str, result: &crate::ExtractedDocument, reads: usize) {
    assert_eq!(reads, 1, "{label}: OCR reads the scan page only");
    assert!(
        result.content.contains(STAND_IN_TEXT),
        "{label}: the picture text is recovered: {:?}",
        result.content
    );
    assert!(result.content.contains(NATIVE_LINE), "{label}: page 1 keeps its text");
}

/// The default config reads the scan page of a mixed PDF and leaves the native page to its text layer,
/// whether or not annotations are asked for. No page content is returned unless it is asked for.
#[tokio::test(flavor = "multi_thread")]
async fn a_mixed_pdf_reads_its_scan_page_under_either_annotation_setting() {
    for annotations in [None, Some(false), Some(true)] {
        let (result, reads) = read_mixed(annotations, false).await;
        assert_scan_page_read(&format!("annotations {annotations:?}"), &result, reads);
        assert!(
            result.pages.is_none(),
            "annotations {annotations:?}: no page content was asked for"
        );
    }
    let (result, reads) = read_mixed(Some(true), true).await;
    assert_scan_page_read("annotations and page content", &result, reads);
    assert_eq!(result.pages.as_ref().map(Vec::len), Some(2));
}
