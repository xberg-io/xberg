use super::super::*;
use super::*;

impl PageOcrContext<'_> {
    /// Render and read each batch of pages, post-processing every page it read, then hand the
    /// accumulated state to the assembly phase.
    ///
    /// The extraction time limit ends the loop of a whole-document run: the pages read so far are
    /// kept and every other page is recorded as unread. A run that read no page at all fails with
    /// the time limit.
    pub(super) async fn run_batches(self) -> OcrRunResult<(Self, ahash::AHashMap<u32, ahash::AHashSet<String>>)> {
        let total_pages = self.total_pages;
        let batch_size = self.batch_size;
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let stop_token = document_page_loop_token(self.config, self.content, self.detached_page.is_some());
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let limit_reached = || stop_token.is_some_and(crate::cancellation::CancellationToken::time_limit_reached);
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let mut unread: Vec<usize> = Vec::new();
        let mut this = self;
        let mut band_redrawn_rows = ahash::AHashMap::new();
        for batch_start in (0..total_pages).step_by(batch_size) {
            #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            if limit_reached() {
                unread.extend(batch_start..total_pages);
                break;
            }
            let (next, rendered) = this.render_batch(batch_start).await?;
            // A render the time limit interrupted yields no page. ~keep
            #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            if rendered.encoded.is_empty() && limit_reached() {
                this = next;
                unread.extend(batch_start..total_pages);
                break;
            }
            let (next, mut reads) = next.read_batch(batch_start, &rendered).await?;
            #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            unread.extend(
                reads
                    .results
                    .iter()
                    .enumerate()
                    .filter(|(_, result)| result.is_none())
                    .map(|(offset, _)| batch_start + offset),
            );
            this = next.process_batch(batch_start, &rendered, &mut reads).await?;
            #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            unread.append(&mut reads.unrecovered_at_limit);
            band_redrawn_rows.extend(std::mem::take(&mut reads.band_redrawn_rows));
        }
        #[cfg(feature = "layout-detection")]
        if let Some(model) = this.tatr_model.take() {
            crate::layout::return_tatr(model);
        }
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if let Some(token) = stop_token
            && !unread.is_empty()
        {
            // The deadline can pass before the timeout wrapper has asked for the stop. ~keep
            token.request_stop();
            unread.sort_unstable();
            this.record_unread_pages(token, &unread);
            // No page was read when each one was cut off or failed and none left any text. ~keep
            if unread.len() + this.page_backend_errors.len() >= total_pages
                && this.page_texts.iter().all(|text| text.trim().is_empty())
                && this
                    .pages_with_recovered_xobject_payload
                    .iter()
                    .all(|recovered| !recovered)
            {
                return Err(FailedOcrRun {
                    error: crate::XbergError::Timeout {
                        elapsed_ms: 0,
                        limit_ms: 0,
                    },
                    page_failures: this.page_failures,
                    vlm_escalation_refusal: None,
                    unrecovered_glyphs_on_page_one: 0,
                });
            }
        }
        Ok((this, band_redrawn_rows))
    }

    /// Record the pages at these 0-based positions of the run as unread, and warn about them.
    #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    fn record_unread_pages(&mut self, token: &crate::cancellation::CancellationToken, unread: &[usize]) {
        let page_index_offset = self.page_index_offset;
        mark_pages_unread(
            Some(token),
            unread.iter().map(|page_idx| page_index_offset + page_idx),
            &mut self.page_failures,
            &mut ahash::AHashMap::new(),
            |_| false,
        );
        for page_idx in unread {
            self.raster_dpis.remove(page_idx);
        }
        // The warning also gives the run a document to carry the page records. The first unread
        // page is named by the warning of the timeout wrapper. ~keep
        crate::core::diagnostics::push_warning(
            &mut self.page_failure_warnings,
            "timeout",
            format!(
                "OCR stopped at the extraction time limit: {} of {} pages were not read.",
                unread.len(),
                self.total_pages
            ),
        );
    }
}

#[cfg(all(
    test,
    feature = "ocr",
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
mod tests {
    use crate::cancellation::CancellationToken;
    use crate::core::config::{ExtractionConfig, ExtractionRuntime, OcrConfig};
    use serial_test::serial;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    mod page_permit_tests;

    const BACKEND: &str = "force-ocr-time-limit-test";

    const FALLBACK: &str = "force-ocr-time-limit-fallback-test";

    /// Reads its first pages at once and never finishes the next one.
    struct StallingBackend {
        name: &'static str,
        calls: AtomicUsize,
        pages_before_stall: usize,
        first_call_fails: bool,
        /// A call that answers only after this long.
        slow_call: Option<(usize, std::time::Duration)>,
    }

    impl StallingBackend {
        fn new(name: &'static str, pages_before_stall: usize) -> Self {
            Self {
                name,
                calls: AtomicUsize::new(0),
                pages_before_stall,
                first_call_fails: false,
                slow_call: None,
            }
        }
    }

    impl crate::plugins::Plugin for StallingBackend {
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
    impl crate::plugins::OcrBackend for StallingBackend {
        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        async fn process_image(
            &self,
            _image_bytes: &[u8],
            _config: &OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.first_call_fails && call == 1 {
                return Err(crate::XbergError::Ocr {
                    message: "the first read fails".to_string(),
                    source: None,
                });
            }
            if call > self.pages_before_stall {
                tokio::time::sleep(std::time::Duration::from_secs(600)).await;
            }
            if let Some((slow_call, duration)) = self.slow_call
                && call == slow_call
            {
                tokio::time::sleep(duration).await;
            }
            Ok(crate::types::ExtractedDocument {
                content: format!("Sentence number {call} was read by {} before the limit.", self.name),
                mime_type: std::borrow::Cow::Borrowed("text/plain"),
                ..Default::default()
            })
        }
    }

    struct Registration(&'static str);

    impl Drop for Registration {
        fn drop(&mut self) {
            let _ = crate::plugins::unregister_ocr_backend(self.0);
        }
    }

    fn register(pages_before_stall: usize) -> (Arc<StallingBackend>, Registration) {
        register_backend(StallingBackend::new(BACKEND, pages_before_stall))
    }

    fn register_backend(backend: StallingBackend) -> (Arc<StallingBackend>, Registration) {
        let registration = Registration(backend.name);
        let backend = Arc::new(backend);
        crate::plugins::register_ocr_backend(backend.clone()).expect("register the test backend");
        (backend, registration)
    }

    /// The primary backend and then the fallback, with a threshold no read reaches.
    fn two_stages() -> crate::core::config::OcrPipelineConfig {
        let stage = |backend: &str, priority| crate::core::config::OcrPipelineStage {
            backend: backend.to_string(),
            priority,
            language: None,
            preprocessing: None,
            tesseract_config: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: None,
        };
        crate::core::config::OcrPipelineConfig {
            stages: vec![stage(BACKEND, 100), stage(FALLBACK, 50)],
            quality_thresholds: crate::core::config::OcrQualityThresholds {
                pipeline_min_quality: 1.0,
                min_meaningful_words: 10_000,
                ..Default::default()
            },
        }
    }

    async fn extract_within_five_seconds(
        page_count: usize,
        pipeline: Option<crate::core::config::OcrPipelineConfig>,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        let mut config = force_ocr_config(CancellationToken::new());
        config.extraction_timeout_secs = 5;
        if let Some(ocr) = config.ocr.as_mut() {
            ocr.pipeline = pipeline;
        }
        tokio::time::timeout(
            std::time::Duration::from_secs(60),
            crate::core::extractor::extract_bytes(&blank_pdf(page_count), "application/pdf", &config),
        )
        .await
        .expect("the stalled read must not hold the caller")
    }

    async fn run_two_stages(
        config: &ExtractionConfig,
        content: &bytes::Bytes,
    ) -> Result<(String, Option<crate::types::internal::InternalDocument>), crate::XbergError> {
        Box::pin(super::run_ocr_pipeline(
            Some(content),
            None,
            #[cfg(feature = "layout-detection")]
            None,
            config,
            &two_stages(),
            None,
            None,
        ))
        .await
        .map(|output| (output.0, output.3))
        .map_err(|failed| failed.error)
    }

    #[tokio::test]
    #[serial]
    async fn a_fallback_stage_cut_at_the_time_limit_keeps_the_complete_earlier_result() {
        let (primary, _primary) = register(usize::MAX);
        let (fallback, _fallback) = register_backend(StallingBackend::new(FALLBACK, 1));

        let document = extract_within_five_seconds(3, Some(two_stages()))
            .await
            .expect("the complete first stage is a result");

        assert_eq!(primary.calls.load(Ordering::SeqCst), 3);
        assert_eq!(fallback.calls.load(Ordering::SeqCst), 2);
        for page in 1..=3 {
            let read = format!("Sentence number {page} was read by {BACKEND}");
            assert!(document.content.contains(&read), "{:?}", document.content);
        }
        assert!(document.ocr_page_failures.iter().flatten().next().is_none());
        let timeouts: Vec<&str> = document
            .processing_warnings
            .iter()
            .filter(|warning| warning.source == "timeout")
            .map(|warning| warning.message.as_ref())
            .collect();
        assert_eq!(
            timeouts,
            [format!(
                "The extraction time limit cut the OCR fallback short: these stages gave no result, and an \
                 earlier stage's result was returned: {FALLBACK}."
            )]
        );
    }

    #[tokio::test]
    #[serial]
    async fn a_stop_during_the_first_stage_starts_no_fallback_stage() {
        let (_primary, _primary_registration) = register(2);
        let (fallback, _fallback) = register_backend(StallingBackend::new(FALLBACK, usize::MAX));

        let document = extract_within_five_seconds(3, Some(two_stages()))
            .await
            .expect("the finished pages are a result");

        assert_eq!(fallback.calls.load(Ordering::SeqCst), 0);
        for page in 1..=2 {
            let read = format!("Sentence number {page} was read by {BACKEND}");
            assert!(document.content.contains(&read), "{:?}", document.content);
        }
        assert!(
            document.processing_warnings.iter().any(|warning| {
                warning.source == "timeout" && warning.message.contains("page 3 is the first page that was not read")
            }),
            "{:?}",
            document.processing_warnings
        );
    }

    #[tokio::test]
    #[serial]
    async fn a_passed_deadline_without_a_stop_request_skips_the_fallback_stage() {
        let mut slow = StallingBackend::new(BACKEND, usize::MAX);
        slow.slow_call = Some((3, std::time::Duration::from_secs(6)));
        let (_primary, _primary_registration) = register_backend(slow);
        let (fallback, _fallback) = register_backend(StallingBackend::new(FALLBACK, usize::MAX));
        let token = CancellationToken::new();
        token.set_deadline(web_time::Instant::now() + std::time::Duration::from_secs(5));
        let config = force_ocr_config(token.clone());

        let (text, document) = run_two_stages(&config, &bytes::Bytes::from(blank_pdf(3)))
            .await
            .expect("the complete first stage is a result");

        assert_eq!(fallback.calls.load(Ordering::SeqCst), 0);
        assert!(text.contains("Sentence number 3 was read"), "{text:?}");
        assert_eq!(token.first_unread_page(), None);
        assert!(token.result_is_partial());
        let warnings = document
            .expect("a best-effort result has a document")
            .processing_warnings;
        assert!(
            warnings
                .iter()
                .any(|warning| warning.source == "timeout" && warning.message.contains(FALLBACK)),
            "{warnings:?}"
        );
    }

    #[tokio::test]
    #[serial]
    async fn a_pipeline_stopped_before_any_read_fails_with_the_time_limit() {
        let (primary, _primary) = register(usize::MAX);
        let (fallback, _fallback) = register_backend(StallingBackend::new(FALLBACK, usize::MAX));
        let token = CancellationToken::new();
        token.request_stop();
        let config = force_ocr_config(token);

        let error = run_two_stages(&config, &bytes::Bytes::from(blank_pdf(2)))
            .await
            .expect_err("a run without a read page must fail");

        assert!(matches!(error, crate::XbergError::Timeout { .. }), "{error:?}");
        assert_eq!(primary.calls.load(Ordering::SeqCst), 0);
        assert_eq!(fallback.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    #[serial]
    async fn a_failed_first_page_and_an_unread_rest_fail_with_the_time_limit() {
        let mut failing = StallingBackend::new(BACKEND, 1);
        failing.first_call_fails = true;
        let (_backend, _registration) = register_backend(failing);

        let outcome = extract_within_five_seconds(3, None).await;

        assert!(
            matches!(outcome, Err(crate::XbergError::Timeout { limit_ms: 5000, .. })),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    #[serial]
    async fn an_explicit_cancel_during_a_stalled_read_is_reported_as_cancelled() {
        let (backend, _registration) = register(1);
        let token = CancellationToken::new();
        let config = force_ocr_config(token.clone());
        let stalled = Arc::clone(&backend);
        tokio::spawn(async move {
            while stalled.calls.load(Ordering::SeqCst) < 2 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            token.cancel();
        });

        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            crate::core::extractor::extract_bytes(&blank_pdf(3), "application/pdf", &config),
        )
        .await
        .expect("the cancel must end the stalled read");

        assert!(matches!(outcome, Err(crate::XbergError::Cancelled)), "{outcome:?}");
    }

    #[test]
    fn an_optional_read_is_skipped_only_by_a_document_loop_past_its_limit() {
        let token = CancellationToken::new();
        let config = force_ocr_config(token.clone());
        let content = bytes::Bytes::from_static(b"%PDF");
        let mut warnings = Vec::new();
        let mut skip =
            |content, detached| super::skip_optional_read_at_limit(&config, content, detached, &mut warnings);
        assert!(!skip(Some(&content), false));
        token.request_stop();
        assert!(!skip(None, false));
        assert!(!skip(Some(&content), true));
        assert!(!token.result_is_partial());

        assert!(skip(Some(&content), false));
        assert!(skip(Some(&content), false));
        assert!(token.result_is_partial());
        assert_eq!(timeout_messages(&warnings), [SKIPPED_REREADS]);
    }

    const SKIPPED_REREADS: &str = "OCR reached the extraction time limit and skipped optional re-reads of pages, so \
                                   their text may be weaker or missing.";

    fn timeout_messages(warnings: &[crate::types::ProcessingWarning]) -> Vec<&str> {
        warnings
            .iter()
            .filter(|warning| warning.source == "timeout")
            .map(|warning| warning.message.as_ref())
            .collect()
    }

    fn unread_pages(document: &crate::types::ExtractedDocument) -> Vec<u32> {
        document
            .ocr_page_failures
            .iter()
            .flatten()
            .filter(|failure| failure.error == super::TIME_LIMIT_UNREAD_PAGE_ERROR)
            .map(|failure| failure.page)
            .collect()
    }

    /// Reads a square page at once, never finishes a 3:2 page, and finds no text in anything else,
    /// which includes the 4:1 picture embedded in each page of [`image_pdf`].
    struct ShapeBackend {
        calls: AtomicUsize,
    }

    impl crate::plugins::Plugin for ShapeBackend {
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
    impl crate::plugins::OcrBackend for ShapeBackend {
        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        async fn process_image(
            &self,
            image_bytes: &[u8],
            _config: &OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let image = image::load_from_memory(image_bytes).expect("decode the image to read");
            let shape = f64::from(image.width()) / f64::from(image.height());
            if (1.4..1.6).contains(&shape) {
                tokio::time::sleep(std::time::Duration::from_secs(600)).await;
            }
            let content = if shape < 1.2 {
                "The square page was read before the limit."
            } else {
                ""
            };
            Ok(crate::types::ExtractedDocument {
                content: content.to_string(),
                mime_type: std::borrow::Cow::Borrowed("text/plain"),
                ..Default::default()
            })
        }
    }

    /// One page per width, 200 points high, each painting one stored JPEG.
    fn image_pdf(page_widths: &[i64]) -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode_image(&image::GrayImage::from_pixel(400, 100, image::Luma([128])))
            .expect("encode the test picture");
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let picture_id = document.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 400,
                "Height" => 100,
                "ColorSpace" => "DeviceGray",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            jpeg,
        ));
        let kids: Vec<Object> = page_widths
            .iter()
            .map(|width| {
                let contents =
                    document.add_object(Stream::new(dictionary! {}, b"q 100 0 0 25 0 0 cm /Im0 Do Q".to_vec()));
                Object::Reference(document.add_object(dictionary! {
                    "Type" => "Page",
                    "Parent" => pages_id,
                    "MediaBox" => vec![0.into(), 0.into(), (*width).into(), 200.into()],
                    "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => picture_id } },
                    "Contents" => contents,
                }))
            })
            .collect();
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => page_widths.len() as i64,
            }),
        );
        let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("serialize the test PDF");
        bytes
    }

    struct PinnedMemory;

    impl Drop for PinnedMemory {
        fn drop(&mut self) {
            super::TEST_AVAILABLE_MEMORY.store(0, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    #[serial]
    async fn pictures_of_finished_pages_are_not_read_past_the_time_limit() {
        let _registration = Registration(BACKEND);
        let backend = Arc::new(ShapeBackend {
            calls: AtomicUsize::new(0),
        });
        crate::plugins::register_ocr_backend(backend.clone()).expect("register the test backend");
        // All four pages must share one batch, whatever memory the host has free. ~keep
        super::TEST_AVAILABLE_MEMORY.store(1 << 40, Ordering::SeqCst);
        let _memory = PinnedMemory;
        let mut config = force_ocr_config(CancellationToken::new());
        config.extraction_timeout_secs = 5;
        config.runtime.max_threads = Some(4);

        let document = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            crate::core::extractor::extract_bytes(&image_pdf(&[200, 400, 400, 300]), "application/pdf", &config),
        )
        .await
        .expect("the stalled read must not hold the caller")
        .expect("the finished pages are a result");

        assert_eq!(backend.calls.load(Ordering::SeqCst), 4, "one read per page");
        assert!(
            document.content.contains("The square page was read"),
            "{:?}",
            document.content
        );
        assert_eq!(unread_pages(&document), [2, 3, 4]);
        let timeouts = timeout_messages(&document.processing_warnings);
        assert_eq!(
            timeouts,
            [
                SKIPPED_REREADS,
                "OCR stopped at the extraction time limit: 3 of 4 pages were not read.",
                "Extraction reached extraction_timeout_secs (5s) and returned the pages it finished: page 2 is the \
                 first page that was not read.",
            ]
        );
    }

    struct SlowRender;

    impl Drop for SlowRender {
        fn drop(&mut self) {
            *super::super::raster::TEST_SLOW_RENDER
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
    }

    #[tokio::test]
    #[serial]
    async fn a_render_cut_at_the_time_limit_keeps_the_finished_pages() {
        let (backend, _registration) = register(usize::MAX);
        *super::super::raster::TEST_SLOW_RENDER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((BACKEND, 2, std::time::Duration::from_secs(8)));
        let _slow = SlowRender;
        let mut config = force_ocr_config(CancellationToken::new());
        config.extraction_timeout_secs = 5;

        let document = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            crate::core::extractor::extract_bytes(&blank_pdf(4), "application/pdf", &config),
        )
        .await
        .expect("the slow render must not hold the caller")
        .expect("the finished pages are a result");

        assert_eq!(backend.calls.load(Ordering::SeqCst), 2);
        for read in ["Sentence number 1 was read", "Sentence number 2 was read"] {
            assert!(document.content.contains(read), "{:?}", document.content);
        }
        assert_eq!(unread_pages(&document), [3, 4]);
    }

    fn blank_pdf(page_count: usize) -> Vec<u8> {
        use lopdf::{Document, Object, dictionary};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let kids: Vec<Object> = (0..page_count)
            .map(|_| {
                Object::Reference(document.add_object(dictionary! {
                    "Type" => "Page",
                    "Parent" => pages_id,
                    "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
                }))
            })
            .collect();
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => page_count as i64,
            }),
        );
        let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("serialize the test PDF");
        bytes
    }

    fn force_ocr_config(token: CancellationToken) -> ExtractionConfig {
        ExtractionConfig {
            ocr_mode: crate::OcrMode::Force,
            ocr: Some(OcrConfig {
                backend: BACKEND.to_string(),
                language: vec!["eng".to_string()],
                ..Default::default()
            }),
            use_cache: false,
            runtime: ExtractionRuntime {
                max_threads: Some(1),
                cancel_token: Some(token),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[tokio::test]
    #[serial]
    async fn force_ocr_returns_the_finished_pages_when_a_read_stalls_past_the_time_limit() {
        let (backend, _registration) = register(2);
        let mut config = force_ocr_config(CancellationToken::new());
        config.extraction_timeout_secs = 5;

        let document = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            crate::core::extractor::extract_bytes(&blank_pdf(4), "application/pdf", &config),
        )
        .await
        .expect("the stalled read must not hold the caller")
        .expect("the finished pages are a result");

        assert_eq!(
            backend.calls.load(Ordering::SeqCst),
            3,
            "no page is read after the stop"
        );
        for read in ["Sentence number 1 was read", "Sentence number 2 was read"] {
            assert!(document.content.contains(read), "{:?}", document.content);
        }
        let unread: Vec<u32> = document
            .ocr_page_failures
            .iter()
            .flatten()
            .filter(|failure| failure.error == super::TIME_LIMIT_UNREAD_PAGE_ERROR)
            .map(|failure| failure.page)
            .collect();
        assert_eq!(unread, [3, 4]);
        assert!(
            document.processing_warnings.iter().any(|warning| {
                warning.source == "timeout" && warning.message.contains("page 3 is the first page that was not read")
            }),
            "{:?}",
            document.processing_warnings
        );
    }

    #[tokio::test]
    #[serial]
    async fn a_run_stopped_before_its_first_page_fails_with_the_time_limit() {
        let (backend, _registration) = register(2);
        let token = CancellationToken::new();
        token.request_stop();
        let config = force_ocr_config(token.clone());
        let content = bytes::Bytes::from(blank_pdf(2));

        let failed = Box::pin(super::extract_with_ocr_for_page(
            Some(&content),
            None,
            #[cfg(feature = "layout-detection")]
            None,
            &config,
            None,
            0,
            false,
            None,
            None,
            0,
            None,
        ))
        .await
        .err()
        .expect("a run without a read page must fail");

        assert!(matches!(failed.error, crate::XbergError::Timeout { .. }), "{failed:?}");
        let pages: Vec<u32> = failed.page_failures.iter().map(|failure| failure.page).collect();
        assert_eq!(pages, [1, 2]);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        assert_eq!(token.first_unread_page(), Some(1));
    }
}
