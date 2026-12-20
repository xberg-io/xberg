//! Each OCR route reopens the source bytes itself; a reopen that drops `pdf_options.passwords`
//! leaves a user-password PDF unreadable on that route only (#3807).

use super::{mixed_route_config, one_page, readable_page_with_lost_glyphs};
use crate::core::config::{ExtractionConfig, PdfConfig};
use crate::extractors::pdf::ocr::pipeline::extract_mixed_ocr_native;

const READ: &str = "two stray words only";
const PASSWORD: &str = "secret";

/// `source` encrypted with the user password [`PASSWORD`] (RC4-128).
fn encrypted(source: &[u8]) -> bytes::Bytes {
    let mut document = lopdf::Document::load_mem(source).expect("the source PDF loads");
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

/// A blank one-page PDF encrypted with the user password.
fn password_pdf() -> bytes::Bytes {
    encrypted(&crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0))
}

/// A one-page scan (a full-page image XObject) on a 612x792 pt page, encrypted with the user password.
fn password_scan_pdf() -> bytes::Bytes {
    encrypted(&crate::pdf::render::build_full_page_raster_pdf(
        (612.0, 792.0),
        (64, 64),
        1.0,
        0,
    ))
}

fn with_passwords(mut config: ExtractionConfig, passwords: Option<&str>) -> ExtractionConfig {
    config.pdf_options = Some(PdfConfig {
        passwords: passwords.map(|password| vec![password.to_string()]),
        ..PdfConfig::default()
    });
    config
}

/// The mixed route (single backend, configured pipeline, forced page) reads a user-password PDF
/// with the configured password and fails to open it without one.
#[tokio::test]
#[serial_test::serial]
async fn the_mixed_route_reads_a_user_password_pdf_only_with_the_configured_password() {
    const BACKEND: &str = "reopen-password-mixed-backend";
    crate::plugins::register_ocr_backend(std::sync::Arc::new(super::super::StageBackend {
        name: BACKEND,
        text: READ,
        noisy: false,
    }))
    .unwrap();
    let pdf = password_pdf();
    let page = readable_page_with_lost_glyphs();
    let mut outcomes = Vec::new();
    for (name, pipeline, forced) in [
        ("single", false, false),
        ("pipeline", true, false),
        ("forced", false, true),
    ] {
        for passwords in [Some(PASSWORD), None] {
            let mut config = mixed_route_config(BACKEND, pipeline);
            if forced {
                config.ocr_mode = crate::OcrMode::ForcePages { pages: vec![1] };
            }
            let config = with_passwords(config, passwords);
            let run = extract_mixed_ocr_native(&page, &one_page(&page), &[1], &pdf, &config, None).await;
            outcomes.push((name, passwords, run));
        }
    }
    crate::plugins::unregister_ocr_backend(BACKEND).unwrap();
    assert_eq!(outcomes.len(), 6);
    for (name, passwords, run) in outcomes {
        match passwords {
            Some(_) => {
                let (_, replaced, ..) = run.unwrap_or_else(|error| panic!("{name} with the password: {error:?}"));
                assert!(
                    replaced.get(&1).is_some_and(|text| text.contains(READ)),
                    "{name}: the password-protected page is read: {replaced:?}"
                );
            }
            None => assert!(
                run.as_ref()
                    .map_or(true, |(_, replaced, ..)| !replaced.contains_key(&1)),
                "{name}: without the password nothing is read"
            ),
        }
    }
}

/// Reads whatever it is handed and records the `OcrConfig` of every call. The first read is blank
/// when `blank_first` is set, so the embedded-image retry has to run to produce text.
struct CapturingBackend {
    name: &'static str,
    blank_first: bool,
    calls: std::sync::atomic::AtomicUsize,
    configs: std::sync::Mutex<Vec<crate::core::config::OcrConfig>>,
}

impl CapturingBackend {
    fn new(name: &'static str, blank_first: bool) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            name,
            blank_first,
            calls: std::sync::atomic::AtomicUsize::new(0),
            configs: std::sync::Mutex::new(Vec::new()),
        })
    }
}

impl crate::plugins::Plugin for CapturingBackend {
    fn name(&self) -> &str {
        self.name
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
impl crate::plugins::OcrBackend for CapturingBackend {
    fn backend_type(&self) -> crate::plugins::OcrBackendType {
        crate::plugins::OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(
        &self,
        _: &[u8],
        config: &crate::core::config::OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.configs.lock().unwrap().push(config.clone());
        let content = if self.blank_first && call == 0 { "" } else { READ };
        Ok(crate::types::ExtractedDocument {
            content: content.to_string(),
            ..Default::default()
        })
    }
}

fn whole_document_config(backend: &str, passwords: Option<&str>) -> ExtractionConfig {
    with_passwords(
        ExtractionConfig {
            use_cache: false,
            ocr: Some(crate::core::config::OcrConfig {
                backend: backend.to_string(),
                ..Default::default()
            }),
            ..Default::default()
        },
        passwords,
    )
}

async fn read_whole_document(
    content: &bytes::Bytes,
    images: Option<&[image::DynamicImage]>,
    config: &ExtractionConfig,
) -> crate::Result<String> {
    crate::extractors::pdf::ocr::pipeline::extract_with_ocr(
        Some(content),
        images,
        #[cfg(feature = "layout-detection")]
        None,
        config,
        None,
    )
    .await
    .map(|output| output.0)
}

/// The whole-document route opens the PDF itself to render pages.
#[tokio::test]
#[serial_test::serial]
async fn the_whole_document_route_renders_a_user_password_pdf_only_with_the_configured_password() {
    const BACKEND: &str = "reopen-password-whole-backend";
    let backend = CapturingBackend::new(BACKEND, false);
    crate::plugins::register_ocr_backend(backend.clone()).unwrap();
    let pdf = password_pdf();
    let with = read_whole_document(&pdf, None, &whole_document_config(BACKEND, Some(PASSWORD))).await;
    let without = read_whole_document(&pdf, None, &whole_document_config(BACKEND, None)).await;
    crate::plugins::unregister_ocr_backend(BACKEND).unwrap();
    assert!(with.as_deref().is_ok_and(|text| text.contains(READ)), "{with:?}");
    assert!(without.is_err(), "{without:?}");
}

/// Pre-rendered pages take their resolution hint from the source document's MediaBox, which is
/// only readable once the source is opened with the password.
#[tokio::test]
#[serial_test::serial]
async fn pre_rendered_pages_get_their_resolution_hint_only_when_the_password_opens_the_source() {
    const BACKEND: &str = "reopen-password-geometry-backend";
    let pdf = password_pdf();
    let raster = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(1275, 1650, image::Rgb([255; 3])));
    let mut hints = Vec::new();
    for passwords in [Some(PASSWORD), None] {
        let backend = CapturingBackend::new(BACKEND, false);
        crate::plugins::register_ocr_backend(backend.clone()).unwrap();
        let run = read_whole_document(
            &pdf,
            Some(std::slice::from_ref(&raster)),
            &whole_document_config(BACKEND, passwords),
        )
        .await;
        crate::plugins::unregister_ocr_backend(BACKEND).unwrap();
        assert!(run.is_ok(), "{passwords:?}: {run:?}");
        let configs = backend.configs.lock().unwrap();
        assert_eq!(configs.len(), 1);
        hints.push(
            configs[0]
                .backend_options
                .as_ref()
                .and_then(|options| options.get(crate::core::config::ocr::SOURCE_DPI_BACKEND_OPTION))
                .and_then(serde_json::Value::as_f64),
        );
    }
    assert_eq!(hints, [Some(150.0), None]);
}

/// A page read as blank retries the images embedded in it; the retry opens the source itself on
/// the pre-rendered route.
#[tokio::test]
#[serial_test::serial]
async fn the_embedded_image_retry_on_pre_rendered_pages_opens_a_user_password_pdf_with_the_password() {
    const BACKEND: &str = "reopen-password-xobject-backend";
    let pdf = password_scan_pdf();
    let raster = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(1275, 1650, image::Rgb([255; 3])));
    let mut calls = Vec::new();
    for passwords in [Some(PASSWORD), None] {
        let backend = CapturingBackend::new(BACKEND, true);
        crate::plugins::register_ocr_backend(backend.clone()).unwrap();
        let run = read_whole_document(
            &pdf,
            Some(std::slice::from_ref(&raster)),
            &whole_document_config(BACKEND, passwords),
        )
        .await;
        crate::plugins::unregister_ocr_backend(BACKEND).unwrap();
        calls.push((
            backend.calls.load(std::sync::atomic::Ordering::SeqCst),
            run.is_ok_and(|text| text.contains(READ)),
        ));
    }
    assert_eq!(calls, [(2, true), (1, false)]);
}
