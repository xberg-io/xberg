use super::{ExtractionConfig, FailedOcrRun, OcrRunResult, WholeDirectOcrOutput, WholeReadDiscard};
use crate::core::config::OcrConfig;
use crate::security::SecurityBudget;
use xberg_native_pdf::PdfDocument;

pub(super) async fn try_recovery(
    content: Option<&bytes::Bytes>,
    config: &ExtractionConfig,
    path: Option<&std::path::Path>,
    failed: &FailedOcrRun,
) -> OcrRunResult<Option<(WholeDirectOcrOutput, WholeReadDiscard)>> {
    let ocr = super::super::resolve_ocr_config(config);
    if super::budget_retry_backend(config, &ocr, failed).is_none() {
        return Ok(None);
    }
    let Some(content) = content else { return Ok(None) };
    let Ok((document, page_count, _)) = super::open_pdf_for_full_ocr_limited(content, &super::pdf_reopen(config))
    else {
        return Ok(None);
    };
    let recovery_ocr = super::pipeline_xobject_recovery_ocr_config(config, &ocr);
    if !certified_rgb_document(&document, page_count, config, &recovery_ocr)? {
        return Ok(None);
    }
    // The coordinator opens its own PDF; release the admission copy before OCR. ~keep
    drop(document);
    let mut retry_config = config.clone();
    retry_config.ocr = Some(recovery_ocr);
    let ((text, tables, elements, document, usage, pages, rasters, formulas, preprocessing, confidence), discard) =
        super::extract_pages_with_per_page_pipeline(
            content,
            &retry_config,
            path,
            None,
            #[cfg(feature = "layout-detection")]
            None,
        )
        .await?;
    if page_count > 1
        && document
            .as_ref()
            .is_some_and(|doc| doc.ocr_page_failures.iter().any(|failure| !failure.recovered))
    {
        return Ok(None);
    }
    let score = (page_count == 1)
        .then(|| confidence.get(&1).and_then(|summary| summary.score))
        .flatten();
    Ok(Some((
        (
            text,
            score,
            tables,
            elements,
            document,
            usage,
            pages,
            rasters,
            formulas,
            preprocessing,
            confidence,
        ),
        discard,
    )))
}

fn certified_rgb_document(
    document: &PdfDocument,
    page_count: usize,
    config: &ExtractionConfig,
    ocr: &OcrConfig,
) -> crate::Result<bool> {
    let limits = ocr.security_limits.clone().unwrap_or_default();
    let mut budget = SecurityBudget::from_config(config);
    let mut context =
        super::XObjectRecoveryContext::with_budget(config.plugins(), &mut budget, config.runtime.cancel_token.as_ref());
    for page in 0..page_count {
        context.check_cancelled()?;
        if !super::super::document::budget_recovery_preserves_native(config, (page + 1) as u32)
            || !certified_rgb_page(document, page, &limits, &mut context)?
        {
            return Ok(false);
        }
    }
    Ok(page_count != 0)
}

fn certified_rgb_page(
    document: &PdfDocument,
    page: usize,
    limits: &crate::security::SecurityLimits,
    context: &mut super::XObjectRecoveryContext<'_>,
) -> crate::Result<bool> {
    let Ok(handles) = document.page_image_handles(page) else {
        return Ok(false);
    };
    let [image] = handles.as_slice() else { return Ok(false) };
    if !matches!(
        image.color_space,
        xberg_native_pdf::extractors::images::ColorSpace::DeviceRGB
    ) {
        return Ok(false);
    }
    let Some((_, bytes)) = image.plain_stored_jpeg_for_ocr_recovery() else {
        return Ok(false);
    };
    if bytes.len() > limits.max_content_size {
        return Ok(false);
    }
    let placements = crate::pdf::native::proven_dpi::proven_source_dpis(document, page);
    if placements
        .get(&image.paint_order)
        .and_then(|placement| placement.confirmed_by("jpeg", &bytes, limits))
        .is_none()
    {
        return Ok(false);
    }
    super::super::rendering::can_project_stored_jpeg_page(document, page, limits, context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extractors::pdf::ocr::rendering::render_selected_pages_with_dpi;

    fn configuration() -> ExtractionConfig {
        crate::plugins::ensure_ocr_backends_initialized(crate::plugins::set::default_plugin_set());
        ExtractionConfig {
            use_cache: false,
            ocr: Some(OcrConfig::default()),
            ..Default::default()
        }
    }

    fn failed_image(budget: bool) -> FailedOcrRun {
        if budget {
            let (document, pages, rotations) =
                super::super::open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(PROGRESSIVE_SCAN)).unwrap();
            assert_eq!(pages, 1);
            let limits = crate::security::SecurityLimits {
                max_content_size: 80 * 1024 * 1024,
                ..Default::default()
            };
            let (_, mut failures, _) = render_selected_pages_with_dpi(&document, &rotations, &[0], &limits, None, None);
            assert_eq!(failures.len(), 1, "the actual RGB render must refuse the budget");
            return failures.pop().unwrap().1.into();
        }
        crate::XbergError::Parsing {
            message: "render failed".into(),
            source: Some(Box::new(xberg_native_pdf::Error::Image(
                "controlled decoder failure".into(),
            ))),
        }
        .into()
    }

    #[test]
    fn only_a_typed_source_budget_failure_is_eligible_for_the_direct_rgb_retry() {
        let config = configuration();
        let ocr = super::super::super::resolve_ocr_config(&config);
        assert!(
            super::super::budget_retry_backend(&config, &ocr, &failed_image(true)).is_some(),
            "the positive case checks all other gates"
        );
        assert!(
            super::super::budget_retry_backend(&config, &ocr, &failed_image(false)).is_none(),
            "an unrelated decoder failure is not a budget refusal"
        );
    }

    #[test]
    fn retry_admission_reads_an_english_alias_as_the_default_language() {
        let failed = failed_image(true);
        for (language, admitted) in [("eng", true), ("en", true), ("english", true), ("deu", false)] {
            let mut config = configuration();
            config.ocr.as_mut().expect("an OCR section").language = vec![language.to_string()];
            let ocr = super::super::super::resolve_ocr_config(&config);
            assert_eq!(
                super::super::budget_retry_backend(&config, &ocr, &failed).is_some(),
                admitted,
                "{language}"
            );
        }
    }

    #[test]
    fn retry_admission_rejects_each_nondefault_request() {
        let failed = failed_image(true);
        let base = serde_json::to_value(configuration()).unwrap();
        let changes = [
            (
                "/ocr_strategy",
                serde_json::json!({"mode": "scanned_pages", "min_confidence": 0.5}),
            ),
            ("/force_ocr", serde_json::json!(true)),
            ("/pages", serde_json::json!({"insert_page_markers": true})),
            ("/ocr/language", serde_json::json!(["deu"])),
            (
                "/ocr/pipeline",
                serde_json::json!({"stages": [{"backend": "tesseract"}]}),
            ),
            ("/ocr/vlm_fallback", serde_json::json!({"mode": "always"})),
            ("/ocr/backend", serde_json::json!("unregistered-2880")),
            #[cfg(feature = "layout-types")]
            ("/layout", serde_json::json!({})),
        ];
        let mut admitted = Vec::new();
        for (path, value) in changes {
            let mut request = base.clone();
            if matches!(path, "/ocr_strategy" | "/force_ocr") {
                // A serialized config carries `ocr_mode`; a 1.x switch cannot sit beside it.
                request.as_object_mut().unwrap().remove("ocr_mode");
            }
            let (parent, key) = path.rsplit_once('/').unwrap();
            request.pointer_mut(parent).unwrap()[key] = value;
            let config: ExtractionConfig = serde_json::from_value(request).unwrap_or_else(|error| {
                panic!("invalid control for {path}: {error}");
            });
            let ocr = super::super::super::resolve_ocr_config(&config);
            if path == "/force_ocr" {
                assert!(!super::super::super::document::native_preservation_is_automatic(
                    &config, 1
                ));
                assert!(super::super::super::tall_source::unsupported_reason(&config, &ocr).is_none());
            }
            if path == "/ocr/language" {
                assert!(super::super::super::document::native_preservation_is_automatic(
                    &config, 1
                ));
                // Languages are a property of the resolved backend, not of the config. ~keep
                assert_eq!(
                    super::super::super::tall_source::unsupported_reason(&config, &ocr),
                    None
                );
            }
            if super::super::budget_retry_backend(&config, &ocr, &failed).is_some() {
                admitted.push(path);
            }
        }
        assert!(admitted.is_empty(), "retry admitted {admitted:?}");
    }

    #[test]
    fn retry_admission_does_not_depend_on_the_output_format() {
        use crate::core::config::OutputFormat;
        let failed = failed_image(true);
        for format in [
            OutputFormat::Plain,
            OutputFormat::Markdown,
            OutputFormat::Djot,
            OutputFormat::Html,
            OutputFormat::Json,
            OutputFormat::DocTags,
            OutputFormat::Custom("latex".into()),
        ] {
            let config = ExtractionConfig {
                output_format: format,
                ..configuration()
            };
            let ocr = super::super::super::resolve_ocr_config(&config);
            assert!(
                super::super::budget_retry_backend(&config, &ocr, &failed).is_some(),
                "{}",
                config.output_format
            );
        }
    }

    #[test]
    fn retry_admission_requires_the_registered_builtin_tesseract() {
        let replacement = std::sync::Arc::new(crate::ocr::tesseract_backend::TesseractBackend::new());
        let plugins = crate::plugins::set::PluginSet::with_only_ocr_backend(replacement);
        let config = configuration().with_plugin_set(plugins.clone());
        let ocr = super::super::super::resolve_ocr_config(&config);
        let failed = failed_image(true);
        assert!(plugins.ocr().read().get(&ocr.backend).is_ok());
        assert!(super::super::budget_retry_backend(&config, &ocr, &failed).is_none());
    }

    const SCAN: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/repros/label-scan-over-image-budget/label-scan.pdf"
    ));
    /// The same scan as a progressive JPEG. The renderer decodes it only at full size, 92 857 078
    /// bytes at 80 MiB, so its page render is refused; the baseline scan now renders at that budget.
    const PROGRESSIVE_SCAN: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/repros/label-scan-over-image-budget/label-scan-progressive.pdf"
    ));

    #[test]
    fn rgb_certificate_accepts_both_pages_at_the_original_render_budget() {
        let mut config = configuration();
        config
            .security_limits
            .get_or_insert_with(Default::default)
            .max_content_size = 80 * 1024 * 1024;
        let scans = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/repros/label-scan-over-image-budget/label-scan-two-pages.pdf"
        ));
        let (document, page_count, _) =
            super::super::open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(scans)).unwrap();
        assert_eq!(page_count, 2);
        let ocr = super::super::pipeline_xobject_recovery_ocr_config(&config, config.ocr.as_ref().unwrap());
        assert!(certified_rgb_document(&document, page_count, &config, &ocr).unwrap());
    }

    #[test]
    fn rgb_certificate_rejects_a_source_one_byte_over_the_limit() {
        let config = configuration();
        let doc = PdfDocument::from_bytes(SCAN.to_vec()).unwrap();
        let images = doc.page_image_handles(0).unwrap();
        let [image] = images.as_slice() else {
            panic!("expected one source image")
        };
        let (_, bytes) = image.plain_stored_jpeg_for_ocr_recovery().unwrap();
        let mut ocr = config.ocr.clone().unwrap();
        assert!(certified_rgb_document(&doc, 1, &config, &ocr).unwrap());
        ocr.security_limits
            .get_or_insert_with(Default::default)
            .max_content_size = bytes.len() - 1;
        assert!(!certified_rgb_document(&doc, 1, &config, &ocr).unwrap());
    }

    #[test]
    fn rgb_certificate_requires_matching_encoded_and_placed_dimensions() {
        let config = configuration();
        let ocr = config.ocr.as_ref().unwrap();
        let mut pdf = lopdf::Document::load_mem(SCAN).unwrap();
        let image = pdf
            .objects
            .values_mut()
            .find_map(|object| {
                let stream = object.as_stream_mut().ok()?;
                (stream.dict.get(b"Subtype").ok()?.as_name().ok()? == b"Image").then_some(stream)
            })
            .unwrap();
        let width = image.dict.get(b"Width").unwrap().as_i64().unwrap();
        image.dict.set("Width", width - 1);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        let doc = PdfDocument::from_bytes(bytes).unwrap();
        let images = doc.page_image_handles(0).unwrap();
        assert_eq!(images.len(), 1);
        assert!(images[0].plain_stored_jpeg_for_ocr_recovery().is_some());
        assert!(!certified_rgb_document(&doc, 1, &config, ocr).unwrap());
    }

    #[tokio::test]
    async fn an_uncertified_second_page_disqualifies_the_document_retry() {
        let config = configuration();
        let mut pdf = lopdf::Document::load_mem(SCAN).unwrap();
        let first = pdf.get_pages()[&1];
        let mut page = pdf.get_dictionary(first).unwrap().clone();
        let parent = page.get(b"Parent").unwrap().as_reference().unwrap();
        assert!(page.remove(b"Contents").is_some());
        let second = pdf.add_object(page);
        let pages = pdf.get_object_mut(parent).unwrap().as_dict_mut().unwrap();
        pages
            .get_mut(b"Kids")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(second.into());
        pages.set("Count", 2);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        let (document, pages, _) = super::super::open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&bytes)).unwrap();
        assert_eq!(pages, 2);
        let ocr = config.ocr.as_ref().unwrap();
        assert!(certified_rgb_document(&document, 1, &config, ocr).unwrap());
        assert!(!certified_rgb_document(&document, pages, &config, ocr).unwrap());
        assert!(
            try_recovery(
                Some(&bytes::Bytes::copy_from_slice(&bytes)),
                &config,
                None,
                &failed_image(true)
            )
            .await
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn rgb_certificate_rejects_a_stored_gray_jpeg() {
        let config = configuration();
        let ocr = config.ocr.as_ref().unwrap();
        let bytes = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/repros/tall-scan-strips/jpeg-tall.pdf"
        ));
        let document = PdfDocument::from_bytes(bytes.to_vec()).unwrap();
        let images = document.page_image_handles(0).unwrap();
        let [image] = images.as_slice() else {
            panic!("expected one gray source image")
        };
        assert!(matches!(
            image.color_space,
            xberg_native_pdf::extractors::images::ColorSpace::DeviceGray
        ));
        assert!(image.plain_stored_jpeg_for_ocr_recovery().is_some());
        assert!(!certified_rgb_document(&document, 1, &config, ocr).unwrap());
    }

    #[test]
    fn rgb_certificate_rejects_a_second_painted_image() {
        let config = configuration();
        let mut pdf = lopdf::Document::load_mem(SCAN).unwrap();
        let page = pdf.get_pages()[&1];
        let content = pdf.get_page_content(page);
        let stream = pdf.add_object(lopdf::Stream::new(
            lopdf::Dictionary::new(),
            [content.as_slice(), b"\n", &content].concat(),
        ));
        pdf.get_object_mut(page)
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("Contents", stream);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        let document = PdfDocument::from_bytes(bytes).unwrap();
        assert_eq!(document.page_image_handles(0).unwrap().len(), 2);
        assert!(!certified_rgb_document(&document, 1, &config, config.ocr.as_ref().unwrap()).unwrap());
    }

    #[cfg(feature = "bundle-tessdata-eng")]
    #[tokio::test]
    async fn two_image_reads_do_not_report_one_page_segmentation_mode() {
        let config = configuration();
        let mut ocr = config.ocr.unwrap();
        ocr.tesseract_config = Some(serde_json::from_value(serde_json::json!({"psm": 11})).unwrap());
        let document = PdfDocument::from_bytes(SCAN.to_vec()).unwrap();
        let limits = Default::default();
        let mut images = crate::pdf::native::images::page_ocr_fallback_image_bytes_with_limits(&document, 0, &limits);
        let [first] = images.as_mut_slice() else {
            panic!("expected one source image")
        };
        first.source_dpi = crate::pdf::native::proven_dpi::proven_source_dpis(&document, 0)
            .get(&first.paint_order)
            .and_then(|placement| placement.confirmed_by(first.format, &first.bytes, &limits));
        assert_eq!(first.source_dpi, Some(300.0));
        let mut second = images[0].clone();
        second.paint_order += 1;
        images.push(second);
        let registry = crate::plugins::registry::get_ocr_backend_registry();
        let backend = registry.read().get(&ocr.backend).unwrap();
        let mut single_image_text = String::new();
        for (count, expected) in [(1, Some(11)), (2, None)] {
            let mut budget = SecurityBudget::from_limits(&limits);
            let context = super::super::XObjectRecoveryContext::with_budget(
                crate::plugins::set::default_plugin_set(),
                &mut budget,
                None,
            );
            let outcome =
                super::super::super::rendering::recover_image_xobjects(&backend, &images[..count], 0, 1, &ocr, context)
                    .await
                    .unwrap();
            assert!(outcome.failure_causes.is_empty(), "{:?}", outcome.failure_causes);
            assert!(outcome.text.contains("GENERAL"), "{}", outcome.text);
            if count == 1 {
                single_image_text = outcome.text;
            } else {
                assert_eq!(outcome.text, format!("{single_image_text}\n\n{single_image_text}"));
            }
            assert_eq!(outcome.attempted, count);
            assert_eq!(outcome.tesseract_psm, expected);
        }
    }

    #[tokio::test]
    async fn a_budget_failure_without_original_pdf_bytes_is_not_recovered() {
        let config = configuration();
        assert!(
            try_recovery(None, &config, None, &failed_image(true))
                .await
                .unwrap()
                .is_none()
        );
    }

    /// `source` encrypted with the user password `secret` (RC4-128).
    fn encrypted(source: &[u8]) -> bytes::Bytes {
        let mut document = lopdf::Document::load_mem(source).expect("the source loads");
        let id = lopdf::Object::String(vec![7; 16], lopdf::StringFormat::Hexadecimal);
        document.trailer.set("ID", vec![id.clone(), id]);
        let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V2 {
            document: &document,
            owner_password: "owner",
            user_password: "secret",
            key_length: 128,
            permissions: lopdf::Permissions::PRINTABLE,
        })
        .expect("encryption state");
        document.encrypt(&state).expect("encrypt");
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("save");
        bytes::Bytes::from(bytes)
    }

    /// A two-page copy of the progressive scan whose second page has no source image.
    fn uncertified_two_page_scan() -> Vec<u8> {
        use lopdf::Document;
        let mut pdf = Document::load_mem(PROGRESSIVE_SCAN).expect("the fixture loads");
        let first = pdf.get_pages()[&1];
        let mut page = pdf.get_dictionary(first).expect("one page").clone();
        let parent = page.get(b"Parent").and_then(|p| p.as_reference()).expect("page parent");
        assert!(page.remove(b"Contents").is_some());
        let second = pdf.add_object(page);
        let pages = pdf.get_object_mut(parent).unwrap().as_dict_mut().unwrap();
        pages
            .get_mut(b"Kids")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(second.into());
        pages.set("Count", 2);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).expect("save two-page fixture");
        bytes
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn the_direct_rgb_recovery_reopens_with_the_configured_page_limit_and_returns_nothing_for_a_user_password_pdf()
     {
        let failed = failed_image(true);
        let plain = bytes::Bytes::from_static(PROGRESSIVE_SCAN);
        let plain_text = try_recovery(Some(&plain), &configuration(), None, &failed)
            .await
            .expect("the direct recovery does not fail")
            .expect("the plain certified scan recovers")
            .0;
        assert!(!plain_text.trim().is_empty(), "the control reads text");

        let locked = encrypted(PROGRESSIVE_SCAN);
        let mut config = configuration();
        config.pdf_options = Some(crate::core::config::PdfConfig {
            passwords: Some(vec!["secret".to_string()]),
            ..Default::default()
        });
        assert!(
            try_recovery(Some(&locked), &config, None, &failed)
                .await
                .expect("the direct recovery does not fail")
                .is_none(),
            "the route's PDF-option policy rejects configured passwords, so an encrypted file recovers nothing"
        );
        assert!(
            try_recovery(Some(&locked), &configuration(), None, &failed)
                .await
                .expect("the direct recovery does not fail")
                .is_none(),
            "without the password the reopen fails"
        );

        let two_page = bytes::Bytes::from(uncertified_two_page_scan());
        let mut config = configuration();
        let mut token = crate::cancellation::CancellationToken::new();
        token.pdf_page_limit = Some(1);
        config.runtime.cancel_token = Some(token);
        let limited = try_recovery(Some(&two_page), &config, None, &failed)
            .await
            .expect("the direct recovery does not fail")
            .expect("the configured page limit drops the uncertified second page");
        assert_eq!(limited.0, plain_text, "the first page reads the same text");
        assert!(
            try_recovery(Some(&two_page), &configuration(), None, &failed)
                .await
                .expect("the direct recovery does not fail")
                .is_none(),
            "without the page limit the second uncertified page refuses the retry"
        );
    }
}
