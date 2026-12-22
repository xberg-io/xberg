//! The layout passes open the source bytes themselves; a reopen that drops `pdf_options.passwords`
//! fails the open of a user-password PDF on that pass only (#3807).

use super::native_routing::{MarkdownLayoutInputs, withhold_unreusable_layout};
use crate::core::config::{ExtractionConfig, PdfConfig};

const PASSWORD: &str = "secret";

/// A one-page 612x792 PDF whose page carries `/Rotate`, encrypted with the user password.
fn rotated_password_pdf(rotate: i64) -> bytes::Bytes {
    let mut document = lopdf::Document::load_mem(&crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0))
        .expect("the minimal PDF loads");
    let page = *document.get_pages().get(&1).expect("the PDF has a page");
    document
        .get_object_mut(page)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Rotate", rotate);
    let id = lopdf::Object::String(vec![7; 16], lopdf::StringFormat::Hexadecimal);
    document.trailer.set("ID", vec![id.clone(), id]);
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V2 {
        document: &document,
        owner_password: "owner",
        user_password: PASSWORD,
        key_length: 128,
        permissions: lopdf::Permissions::PRINTABLE,
    })
    .expect("the encryption state builds");
    document.encrypt(&state).expect("the document encrypts");
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("the document serializes");
    bytes::Bytes::from(bytes)
}

fn config(passwords: Option<&str>) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        use_layout_for_markdown: true,
        layout: Some(crate::core::config::layout::LayoutDetectionConfig::default()),
        pdf_options: Some(PdfConfig {
            passwords: passwords.map(|password| vec![password.to_string()]),
            ..PdfConfig::default()
        }),
        ..Default::default()
    }
}

/// A rotated page's markdown layout cannot feed OCR, which the reuse gate learns from the page
/// rotations read by reopening the source.
#[test]
fn the_layout_reuse_gate_reads_the_rotations_of_a_user_password_pdf_with_the_configured_password() {
    let pdf = rotated_password_pdf(90);
    let mut kept = Vec::new();
    for passwords in [Some(PASSWORD), None] {
        let mut images = Some(vec![std::sync::Arc::new(image::RgbImage::new(8, 8))]);
        let mut detections = Some(vec![crate::layout::DetectionResult::new(8, 8, Vec::new())]);
        let mut acceleration_override = None;
        let mut rendered_pages = vec![true];
        #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
        let mut native_only = None;
        withhold_unreusable_layout(
            &config(passwords),
            &pdf,
            None,
            None,
            MarkdownLayoutInputs {
                images: &mut images,
                detections: &mut detections,
                acceleration_override: &mut acceleration_override,
                rendered_pages: &mut rendered_pages,
                degraded_pages: &[],
                #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
                native_only: &mut native_only,
            },
        );
        kept.push((passwords, images.is_some(), detections.is_some()));
    }
    assert_eq!(kept, [(Some(PASSWORD), false, false), (None, true, true)]);
}

/// The markdown layout pass fails to open an encrypted PDF without the password; the failure is
/// the warning's text, so a pass that opened the document has none of it.
#[tokio::test]
async fn the_markdown_layout_pass_opens_a_user_password_pdf_with_the_configured_password() {
    let pdf = rotated_password_pdf(0);
    let mut open_failed = Vec::new();
    for passwords in [Some(PASSWORD), None] {
        let (.., warning, _, _, _, _) =
            super::layout_runner::maybe_run_layout_for_markdown_with_pages(pdf.clone(), &config(passwords), None).await;
        open_failed.push((
            passwords,
            warning.is_some_and(|warning| warning.message.contains("failed to open PDF")),
        ));
    }
    assert_eq!(open_failed, [(Some(PASSWORD), false), (None, true)]);
}

struct TextBackend;

impl crate::plugins::Plugin for TextBackend {
    fn name(&self) -> &str {
        "reopen-password-layout-backend"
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
impl crate::plugins::OcrBackend for TextBackend {
    fn backend_type(&self) -> crate::plugins::OcrBackendType {
        crate::plugins::OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(
        &self,
        _: &[u8],
        _: &crate::core::config::OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        Ok(crate::types::ExtractedDocument {
            content: "a stub read".to_string(),
            ..Default::default()
        })
    }
}

/// The OCR layout pass opens the source for its own page rasters; its failure to open is the
/// layout warning's text, so a pass that opened the document has none of it.
#[tokio::test]
#[serial_test::serial]
async fn the_ocr_layout_pass_opens_a_user_password_pdf_with_the_configured_password() {
    const BACKEND: &str = "reopen-password-layout-backend";
    crate::plugins::register_ocr_backend(std::sync::Arc::new(TextBackend)).unwrap();
    let pdf = rotated_password_pdf(0);
    let mut open_failed = Vec::new();
    for passwords in [Some(PASSWORD), None] {
        let mut config = config(passwords);
        config.ocr = Some(crate::core::config::OcrConfig {
            backend: BACKEND.to_string(),
            ..Default::default()
        });
        let run = super::run_ocr_with_layout_pages(
            &pdf,
            &config,
            None,
            super::PageOcrLayoutContext {
                pages: None,
                hints: None,
                rendered_layout_pages: Vec::new(),
            },
            None,
            None,
            None,
        )
        .await;
        let failed = match run {
            Ok((.., warning, _, _)) => warning.is_some_and(|warning| warning.message.contains("failed to open PDF")),
            Err(_) => true,
        };
        open_failed.push((passwords, failed));
    }
    crate::plugins::unregister_ocr_backend(BACKEND).unwrap();
    assert_eq!(open_failed, [(Some(PASSWORD), false), (None, true)]);
}

/// The mixed OCR route runs its own layout pass over the pages it reads; its failure to open the
/// source is a warning of the run, so a pass that opened the document has none of it.
#[cfg(feature = "ocr")]
#[tokio::test]
#[serial_test::serial]
async fn the_mixed_route_layout_pass_opens_a_user_password_pdf_with_the_configured_password() {
    const BACKEND: &str = "reopen-password-layout-backend";
    crate::plugins::register_ocr_backend(std::sync::Arc::new(TextBackend)).unwrap();
    let pdf = rotated_password_pdf(0);
    let page = "the committee reviewed the annual budget and approved the design of the new archive reader";
    let boundaries = vec![crate::types::PageBoundary {
        byte_start: 0,
        byte_end: page.len(),
        page_number: 1,
    }];
    let mut open_failed = Vec::new();
    for passwords in [Some(PASSWORD), None] {
        let mut config = config(passwords);
        config.ocr = Some(crate::core::config::OcrConfig {
            backend: BACKEND.to_string(),
            ..Default::default()
        });
        config.ocr_mode = crate::OcrMode::ForcePages { pages: vec![1] };
        let run = super::ocr::extract_mixed_ocr_native_with_single_block_pages(
            page,
            &boundaries,
            &[1],
            &[],
            &pdf,
            &config,
            None,
        )
        .await;
        let failed = match run {
            Ok(run) => run
                .output
                .8
                .iter()
                .any(|warning| warning.message.contains("failed to open PDF")),
            Err(_) => true,
        };
        open_failed.push((passwords, failed));
    }
    crate::plugins::unregister_ocr_backend(BACKEND).unwrap();
    assert_eq!(open_failed, [(Some(PASSWORD), false), (None, true)]);
}
