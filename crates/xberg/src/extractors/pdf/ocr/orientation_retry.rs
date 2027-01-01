//! Bounded orientation recovery for low-confidence whole-page PDF OCR.

mod prose;
mod recognition;
#[cfg(auto_rotate)]
mod two_tables;

use crate::extractors::image::{OcrPage, optional_read_failed};
use std::sync::Arc;

use crate::cancellation::{CancellationToken, check_cancelled};
use crate::core::config::{ExtractionConfig, OcrConfig, OcrQualityThresholds};
#[cfg(auto_rotate)]
use crate::doc_orientation::detector::tesseract_detector;
use crate::ocr_metadata_keys::{OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY, OCR_RECOGNITION_PAGE_TURNED_METADATA_KEY};
use crate::ocr_receipt::selected_word_count;
use crate::plugins::{ConfidenceSemantics, OcrBackend};
use crate::security::SecurityBudget;
#[cfg(any(auto_rotate, test))]
use crate::security::SecurityLimits;
use crate::table_core::{HocrWord, detect_rows, find_row_index};
use crate::types::{BoundingBox, ExtractedDocument, OcrElement, OcrElementConfig, OcrElementLevel, Table};

#[cfg(auto_rotate)]
use super::document::page_read_dimensions;
use super::document::processed_ocr_layout_dimensions;
#[cfg(auto_rotate)]
use super::document::resolved_ocr_correction_degrees;
use super::scoring::{OcrRecognitionNoiseDecision, mean_text_conf_of, ocr_recognition_noise_decision};

pub(crate) fn recognition_retry_eligible(plugins: &crate::plugins::set::PluginSet, config: &OcrConfig) -> bool {
    recognition::eligible(plugins, config)
}

#[derive(Clone, Copy)]
pub(crate) enum RecognitionRecovery {
    Table,
    #[cfg(feature = "layout-detection")]
    LayoutTable,
    TableOrProse,
    MixedPage {
        allow_prose: bool,
    },
    #[cfg(auto_rotate)]
    ProseOnly,
}

impl RecognitionRecovery {
    fn allows_prose(self) -> bool {
        match self {
            #[cfg(feature = "layout-detection")]
            Self::LayoutTable => false,
            Self::Table | Self::MixedPage { allow_prose: false } => false,
            _ => true,
        }
    }

    fn prose_only(self) -> bool {
        match self {
            #[cfg(auto_rotate)]
            Self::ProseOnly => true,
            _ => false,
        }
    }
}

pub(super) struct OrientationRetry {
    plugins: Arc<crate::plugins::set::PluginSet>,
    thresholds: OcrQualityThresholds,
    attempts: parking_lot::Mutex<SecurityBudget>,
    #[cfg(auto_rotate)]
    cached_model_ready: tokio::sync::OnceCell<bool>,
    /// The acceleration the classifier's reads run with, so readiness is checked on that session.
    #[cfg(auto_rotate)]
    acceleration: Option<crate::core::config::AccelerationConfig>,
    recognition_config: Option<OcrConfig>,
}

impl OrientationRetry {
    pub(super) fn new(config: &ExtractionConfig, thresholds: OcrQualityThresholds) -> Self {
        Self {
            plugins: Arc::clone(config.plugins()),
            thresholds,
            attempts: parking_lot::Mutex::new(SecurityBudget::from_config(config)),
            #[cfg(auto_rotate)]
            cached_model_ready: tokio::sync::OnceCell::new(),
            #[cfg(auto_rotate)]
            acceleration: config.acceleration.clone(),
            recognition_config: config
                .ocr
                .as_ref()
                .filter(|ocr| recognition_retry_eligible(config.plugins(), ocr))
                .cloned(),
        }
    }

    pub(super) fn allows(config: &ExtractionConfig) -> bool {
        config.ocr.as_ref().map_or(cfg!(auto_rotate), |ocr| {
            recognition_retry_eligible(config.plugins(), ocr)
        })
    }

    pub(super) fn primary_config(&self, config: &OcrConfig) -> Option<OcrConfig> {
        self.recognition_config
            .as_ref()
            .map(|_| recognition::capture_words(config))
    }

    /// Marks the configs of the first read of a page that [`Self::after_ocr`] then checks. The read
    /// keeps the copy that the check needs, which `after_ocr` drops, and the word evidence the
    /// implicit retry judges it by.
    pub(super) fn capture_primary(&self, config: &OcrConfig, reads: [&mut OcrConfig; 2]) {
        #[cfg(auto_rotate)]
        {
            use crate::ocr::tesseract_backend::orientation_evidence::Capture;
            let capture = self.recognition_config.is_none() && config.element_config.is_none();
            for read in reads {
                read.read_runtime.keep_first_read = true;
                if capture {
                    read.read_runtime.orientation_capture = Some(Capture::Primary);
                }
            }
        }
        #[cfg(not(auto_rotate))]
        let _ = (config, reads);
    }

    fn noise(&self, result: &ExtractedDocument, confidence: ConfidenceSemantics) -> OcrRecognitionNoiseDecision {
        ocr_recognition_noise_decision(
            &result.content,
            &self.thresholds,
            confidence,
            mean_text_conf_of(&result.metadata.additional),
        )
    }

    #[cfg(auto_rotate)]
    async fn classifier_ready(&self) -> bool {
        *self
            .cached_model_ready
            .get_or_init(|| async {
                let acceleration = self.acceleration.clone();
                tokio::task::spawn_blocking(move || tesseract_detector(acceleration.as_ref()).prepare_fetching())
                    .await
                    .unwrap_or(false)
            })
            .await
    }

    /// Whether the next `prepare_retry` step would pass, without spending it: an exhausted budget must
    /// not download the classifier for a read that cannot run. ~keep
    #[cfg(auto_rotate)]
    fn can_attempt(&self) -> bool {
        self.attempts.lock().clone().step().is_ok()
    }

    #[cfg(auto_rotate)]
    async fn prepare_retry(
        &self,
        cancel: Option<&CancellationToken>,
        probe: impl std::future::Future<Output = bool>,
    ) -> crate::Result<bool> {
        check_cancelled(cancel)?;
        if self.attempts.lock().step().is_err() {
            return Ok(false);
        }
        // The probe runs first: a page with no text evidence never starts a model download. ~keep
        let has_evidence = probe.await;
        check_cancelled(cancel)?;
        if !has_evidence {
            return Ok(false);
        }
        let ready = self.classifier_ready().await;
        check_cancelled(cancel)?;
        Ok(ready)
    }

    /// `configs` are the caller's OCR config and the one the primary read used.
    pub(super) async fn after_ocr(
        &self,
        backend: &Arc<dyn OcrBackend>,
        raster: OcrPage,
        configs: (&OcrConfig, &OcrConfig),
        original: crate::Result<ExtractedDocument>,
        cancel: Option<&CancellationToken>,
        recovery: RecognitionRecovery,
    ) -> crate::Result<ExtractedDocument> {
        let mut result =
            Box::pin(self.after_ocr_unscrubbed(backend, raster, configs, original, cancel, recovery)).await?;
        result
            .metadata
            .additional
            .remove(OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY);
        result
            .metadata
            .additional
            .remove(OCR_RECOGNITION_PAGE_TURNED_METADATA_KEY);
        result.ocr_first_read = None;
        Ok(result)
    }

    async fn after_ocr_unscrubbed(
        &self,
        backend: &Arc<dyn OcrBackend>,
        raster: OcrPage,
        configs: (&OcrConfig, &OcrConfig),
        original: crate::Result<ExtractedDocument>,
        cancel: Option<&CancellationToken>,
        recovery: RecognitionRecovery,
    ) -> crate::Result<ExtractedDocument> {
        let config = configs.1;
        let original = original?;
        check_cancelled(cancel)?;
        if self.recognition_config.is_some() {
            let result = Box::pin(self.after_recognition(backend, raster, configs, original, cancel, recovery)).await?;
            check_cancelled(cancel)?;
            // ~keep The words captured for recognition give way to this read's own element
            // policy, as a read without the recognition retry would have returned them: page
            // stages after it (column order, symbol-noise pruning, a TATR pass) asked for words
            // through `config`. The PDF pipeline applies the caller's public OCR-element policy
            // when it emits the page.
            return Ok(recognition::restore_elements(result, config));
        }
        #[cfg(auto_rotate)]
        {
            let mut result = self
                .after_implicit(backend, raster, configs, original, cancel, false)
                .await?;
            check_cancelled(cancel)?;
            if config.element_config.is_none() {
                result.ocr_elements = Vec::new();
            }
            Ok(result)
        }
        #[cfg(not(auto_rotate))]
        {
            Ok(original)
        }
    }

    #[cfg(auto_rotate)]
    pub(super) async fn after_mixed_prose(
        &self,
        backend: &Arc<dyn OcrBackend>,
        raster: OcrPage,
        config: &OcrConfig,
        original: crate::Result<ExtractedDocument>,
        cancel: Option<&CancellationToken>,
    ) -> crate::Result<ExtractedDocument> {
        check_cancelled(cancel)?;
        // The mixed route's read config already names its segmentation, so no implicit-read retry
        // is attributed to it. ~keep
        let result = self
            .after_recognition(
                backend,
                raster,
                (config, config),
                original?,
                cancel,
                RecognitionRecovery::ProseOnly,
            )
            .await?;
        check_cancelled(cancel)?;
        Ok(result)
    }

    #[cfg(auto_rotate)]
    async fn after_implicit(
        &self,
        backend: &Arc<dyn OcrBackend>,
        raster: OcrPage,
        (caller_config, config): (&OcrConfig, &OcrConfig),
        original: ExtractedDocument,
        cancel: Option<&CancellationToken>,
        tables_only: bool,
    ) -> crate::Result<ExtractedDocument> {
        let confidence = backend.capabilities().confidence_semantics;
        let empty = original.content.trim().is_empty();
        if !original.formulas.is_empty() || (!empty && !self.noise(&original, confidence).low_confidence) {
            return Ok(original);
        }
        let probe = async {
            if !empty {
                return true;
            }
            let raster = raster.clone();
            let limits = config.security_limits.clone().unwrap_or_default();
            tokio::task::spawn_blocking(move || {
                raster
                    .encoded()
                    .is_ok_and(|encoded| raster_has_glyphs(&encoded, &limits))
            })
            .await
            .unwrap_or(false)
        };
        if !self.prepare_retry(cancel, probe).await? || !config.admit_optional_read() {
            return Ok(original);
        }

        let (mut rotated_config, row_threshold) = implicit_config(config);
        {
            use crate::ocr::tesseract_backend::orientation_evidence::Capture;
            rotated_config.read_runtime.orientation_capture = Some(Capture::TwoTableCandidate);
        }
        // The turned page is read as an upright primary read is: a sparse read that cut its lines
        // apart is read again as one column. ~keep
        let retry = async {
            match raster.read(backend.as_ref(), &rotated_config).await {
                Ok(read) => {
                    crate::extractors::image::retry_split_sparse_lines(
                        &self.plugins,
                        backend,
                        raster,
                        (caller_config, &rotated_config),
                        cancel,
                        read,
                    )
                    .await
                }
                failed => failed,
            }
        }
        .await;
        check_cancelled(cancel)?;
        // A mixed page needs OSD for prose, but still uses the existing classifier table proof. ~keep
        if tables_only && retry.as_ref().is_ok_and(|candidate| candidate.tables.is_empty()) {
            return Ok(original);
        }
        self.select_implicit(retry, original, config, confidence, row_threshold)
    }

    #[cfg(auto_rotate)]
    fn select_implicit(
        &self,
        retry: crate::Result<ExtractedDocument>,
        mut original: ExtractedDocument,
        config: &OcrConfig,
        confidence: ConfidenceSemantics,
        row_threshold: f64,
    ) -> crate::Result<ExtractedDocument> {
        match retry {
            Ok(mut candidate) if self.accepts_implicit(&candidate, &original, config, confidence, row_threshold) => {
                two_tables::keep_unread_words(&mut candidate, &original, &self.thresholds);
                let evidence = std::mem::take(&mut candidate.ocr_elements);
                candidate.ocr_elements = config
                    .element_config
                    .as_ref()
                    .map_or_else(Vec::new, |options| options.select_elements(&evidence));
                crate::core::diagnostics::dedup_extend_warnings(
                    &mut candidate.processing_warnings,
                    std::mem::take(&mut original.processing_warnings),
                );
                Ok(candidate)
            }
            Err(crate::XbergError::Cancelled) => Err(crate::XbergError::Cancelled),
            // An upright page is an answer, not a failed read, so the result stays cacheable. ~keep
            Err(error) if error.to_string().ends_with(crate::ocr::processor::UPRIGHT_PAGE_REFUSAL) => Ok(original),
            Err(error) => {
                optional_read_failed(&mut original.processing_warnings, "table orientation", &error);
                Ok(original)
            }
            Ok(_) => Ok(original),
        }
    }

    async fn prepare_recognition(
        &self,
        cancel: Option<&CancellationToken>,
        probe: impl std::future::Future<Output = crate::Result<Option<String>>>,
    ) -> crate::Result<Option<String>> {
        check_cancelled(cancel)?;
        if self.attempts.lock().step().is_err() {
            return Ok(None);
        }
        let directory = probe.await?;
        check_cancelled(cancel)?;
        Ok(directory)
    }

    async fn after_recognition(
        &self,
        backend: &Arc<dyn OcrBackend>,
        raster: OcrPage,
        configs: (&OcrConfig, &OcrConfig),
        mut original: ExtractedDocument,
        cancel: Option<&CancellationToken>,
        recovery: RecognitionRecovery,
    ) -> crate::Result<ExtractedDocument> {
        let config = configs.1;
        let confidence = backend.capabilities().confidence_semantics;
        let tables_allowed = !recovery.prose_only() && recognition::tabled_primary(&original);
        if !(tables_allowed || recognition::plain_primary(&original))
            || !self.noise(&original, confidence).low_confidence
        {
            return Ok(original);
        }
        let prose_only = recovery.prose_only();
        let tables_only = matches!(recovery, RecognitionRecovery::MixedPage { .. });
        if !recognition::within_certificate_limits(&original) {
            if prose_only {
                return Ok(original);
            }
            // No recognition read can prove itself against this primary, and a sideways page often reads as
            // more noise words than a certificate holds. The classifier route needs no such proof. ~keep
            return Box::pin(self.implicit_fallback(backend, raster, configs, original, cancel, tables_only)).await;
        }
        let probe = lookup_osd_directory(config.clone(), &mut original.processing_warnings);
        let directory = self.prepare_recognition(cancel, probe).await?;
        let Some(directory) = directory else {
            if prose_only {
                return Ok(original);
            }
            // Without a cached OSD model take the classifier route extraction without an `ocr` block uses. ~keep
            return Box::pin(self.implicit_fallback(backend, raster, configs, original, cancel, tables_only)).await;
        };
        check_cancelled(cancel)?;
        if !config.admit_optional_read() {
            return Ok(original);
        }
        let mut retry_config = recognition::capture_words(config);
        retry_config.tessdata_path = Some(directory.into());
        retry_config.tesseract_config.get_or_insert_default().psm = Some(1);
        retry_config.read_runtime.page_down = true;
        let builtin = self.plugins.ocr().read().builtin_tesseract_for(backend);
        let candidate = if let Some(builtin) = builtin {
            match &raster {
                OcrPage::Encoded(bytes) => builtin.process_page(bytes.clone(), &retry_config).await,
                OcrPage::Raster(pixels) => builtin.process_raster_read(Arc::clone(pixels), &retry_config).await,
            }
            .map(|read| (read.document, read.processed_size))
        } else {
            raster.read(backend.as_ref(), &retry_config).await.map(|document| {
                let processed_size = processed_ocr_layout_dimensions(&document.metadata);
                (document, processed_size)
            })
        };
        check_cancelled(cancel)?;
        match candidate {
            Ok((mut candidate, processed_size)) => {
                let (page_down, turned) = take_recognition_state(&mut candidate);
                if (!prose_only || candidate.tables.is_empty())
                    && recognition::accepts_candidate(
                        &original,
                        recognition::Candidate {
                            document: &candidate,
                            processed_size,
                        },
                        &self.thresholds,
                        confidence,
                        config,
                        recovery.allows_prose(),
                        turned,
                    )
                {
                    return Ok(recognition::adopt(original, candidate));
                }
                if page_down && !prose_only {
                    // Page-down reads can fail the ordinary word checks before a half-turn. ~keep
                    let witness = recognition::witness_tokens(&candidate);
                    if let Some(recovered) =
                        Box::pin(self.after_half_turn(backend, raster.clone(), config, &mut original, &witness, cancel))
                            .await?
                    {
                        return Ok(recovered);
                    }
                }
                if prose_only {
                    return Ok(original);
                }
                // A sparse 180-degree page can report upright blocks, and headings or ruled tables defeat
                // the recognition-frame table certificate; take the classifier route instead.
                Box::pin(self.implicit_fallback(backend, raster, configs, original, cancel, tables_only)).await
            }
            Err(crate::XbergError::Cancelled) => Err(crate::XbergError::Cancelled),
            Err(error) => {
                tracing::warn!(error = %error.pdf_ocr_trace_category(), "Optional recognition-orientation OCR failed; retaining primary OCR");
                optional_read_failed(&mut original.processing_warnings, "recognition orientation", &error);
                if prose_only {
                    return Ok(original);
                }
                Box::pin(self.implicit_fallback(backend, raster, configs, original, cancel, tables_only)).await
            }
        }
    }

    /// Take the classifier route that extraction without an `ocr` block uses. Only the built-in
    /// Tesseract route has the classifier model; scripted and custom backends keep their read.
    #[cfg(auto_rotate)]
    async fn implicit_fallback(
        &self,
        backend: &Arc<dyn OcrBackend>,
        raster: OcrPage,
        configs: (&OcrConfig, &OcrConfig),
        original: ExtractedDocument,
        cancel: Option<&CancellationToken>,
        tables_only: bool,
    ) -> crate::Result<ExtractedDocument> {
        if backend.backend_type() != crate::plugins::OcrBackendType::Tesseract {
            return Ok(original);
        }
        // A read kept because the classifier is not installed yet must not be served after it is:
        // the cache context tracks OSD readiness, not the classifier's. ~keep
        if !self.can_attempt() {
            return Ok(original);
        }
        let classifier_ready = self.classifier_ready().await;
        if std::env::var_os("XBERG_PROOF_5725_CACHE").is_some() {
            eprintln!("proof5725 orientation_ready={}", u8::from(classifier_ready));
        }
        if !classifier_ready {
            if std::env::var_os("XBERG_PROOF_5725_CACHE").is_some() {
                eprintln!("proof5725 event=orientation_invalidation");
            }
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            crate::core::extractor::cacheability::invalidate_current();
            return Ok(original);
        }
        Box::pin(self.after_implicit(backend, raster, configs, original, cancel, tables_only)).await
    }

    #[cfg(not(auto_rotate))]
    async fn implicit_fallback(
        &self,
        _backend: &Arc<dyn OcrBackend>,
        _raster: OcrPage,
        _configs: (&OcrConfig, &OcrConfig),
        original: ExtractedDocument,
        _cancel: Option<&CancellationToken>,
        _tables_only: bool,
    ) -> crate::Result<ExtractedDocument> {
        Ok(original)
    }

    async fn after_half_turn(
        &self,
        backend: &Arc<dyn OcrBackend>,
        raster: OcrPage,
        config: &OcrConfig,
        original: &mut ExtractedDocument,
        witness: &[String],
        cancel: Option<&CancellationToken>,
    ) -> crate::Result<Option<ExtractedDocument>> {
        check_cancelled(cancel)?;
        if self.attempts.lock().step().is_err() || !config.admit_optional_read() {
            return Ok(None);
        }
        let limits = config.security_limits.clone().unwrap_or_default();
        let permit = tokio::select! {
            permit = HALF_TURN_PREPARE.acquire() => permit.expect("half-turn semaphore never closes"),
            () = wait_for_cancel(cancel) => return Err(crate::XbergError::Cancelled),
        };
        let half_turned = match tokio::task::spawn_blocking(move || {
            raster.encoded().ok().and_then(|encoded| half_turn(&encoded, &limits))
        })
        .await
        {
            Ok(half_turned) => half_turned,
            Err(error) if error.is_cancelled() => return Err(crate::XbergError::Cancelled),
            Err(error) => {
                tracing::warn!(%error, "Optional half-turn raster preparation failed; retaining primary OCR");
                let error = crate::XbergError::Other(error.to_string());
                optional_read_failed(&mut original.processing_warnings, "half turn", &error);
                None
            }
        };
        drop(permit);
        check_cancelled(cancel)?;
        let Some(half_turned) = half_turned else {
            return Ok(None);
        };
        // The half-turned page is upright, so it is read the way the primary was: the caller's page
        // segmentation and tessdata, not the recognition read's forced PSM 1 and OSD directory (PSM 1
        // would run orientation detection again). Eligible configs never set a PSM. ~keep
        let bytes = bytes::Bytes::from(half_turned);
        let read_config = recognition::capture_words(config);
        let builtin = self.plugins.ocr().read().is_builtin_tesseract(backend);
        let candidate = if builtin {
            backend
                .process_page(bytes, &read_config)
                .await
                .map(|read| (read.document, read.processed_size))
        } else {
            backend
                .process_image_owned(bytes, &read_config)
                .await
                .map(|document| (document, None))
        };
        check_cancelled(cancel)?;
        match candidate {
            Ok((candidate, processed_size)) => Ok(recognition::select_half_turned_optional(
                original,
                candidate,
                processed_size,
                &self.thresholds,
                backend.capabilities().confidence_semantics,
                config,
                witness,
            )),
            Err(crate::XbergError::Cancelled) => Err(crate::XbergError::Cancelled),
            Err(error) => {
                tracing::warn!(error = %error.pdf_ocr_trace_category(), "Optional half-turn OCR failed; retaining primary OCR");
                optional_read_failed(&mut original.processing_warnings, "half turn", &error);
                Ok(None)
            }
        }
    }

    #[cfg(auto_rotate)]
    fn accepts_implicit(
        &self,
        result: &ExtractedDocument,
        original: &ExtractedDocument,
        config: &OcrConfig,
        confidence: ConfidenceSemantics,
        row_threshold: f64,
    ) -> bool {
        if result.tables.len() != 2 {
            return self.accepts(result, confidence, row_threshold);
        }
        // The second read of a turned page adds words that the turned read does not owe. The sure ones print
        // beside its tables, see `keep_unread_words`. ~keep
        let first_read = original.ocr_first_read.as_deref().unwrap_or(original);
        self.accepts_two_tables(result, first_read, config, confidence, row_threshold)
    }

    /// Whether the two-table read `result` accounts for every word that `read` owes.
    #[cfg(auto_rotate)]
    fn accepts_two_tables(
        &self,
        result: &ExtractedDocument,
        read: &ExtractedDocument,
        config: &OcrConfig,
        confidence: ConfidenceSemantics,
        row_threshold: f64,
    ) -> bool {
        let default_limits = SecurityLimits::default();
        let limits = config.security_limits.as_ref().unwrap_or(&default_limits);
        two_tables::complete_text(result, read, &self.thresholds, limits, row_threshold)
            .is_some_and(|text| self.recovered_text_passes(result, &text, confidence))
    }

    #[cfg(auto_rotate)]
    fn accepts(&self, result: &ExtractedDocument, confidence: ConfidenceSemantics, row_threshold: f64) -> bool {
        if result.content.trim().is_empty()
            || !result.formulas.is_empty()
            || !resolved_ocr_correction_degrees(&result.metadata).is_some_and(|angle| angle != 0)
        {
            return false;
        }
        let table_text;
        let text = if result.tables.is_empty() {
            &result.content
        } else {
            let Some(text) = processed_ocr_layout_dimensions(&result.metadata)
                .and_then(|frame| complete_table_text(result, frame, row_threshold, table_matches_iterator_rows))
                .or_else(|| prose::complete_text(result, row_threshold).map(|(text, _)| text))
            else {
                return false;
            };
            table_text = text;
            &table_text
        };
        self.recovered_text_passes(result, text, confidence)
    }

    #[cfg(auto_rotate)]
    fn recovered_text_passes(&self, result: &ExtractedDocument, text: &str, confidence: ConfidenceSemantics) -> bool {
        let mean_confidence = mean_text_conf_of(&result.metadata.additional);
        let noise = ocr_recognition_noise_decision(text, &self.thresholds, confidence, mean_confidence);
        !noise.low_confidence && !noise.fragmented_noise && mean_confidence.is_some()
    }
}

fn take_recognition_state(candidate: &mut ExtractedDocument) -> (bool, bool) {
    let page_down = candidate
        .metadata
        .additional
        .remove(OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY)
        .is_some();
    let turned = candidate
        .metadata
        .additional
        .remove(OCR_RECOGNITION_PAGE_TURNED_METADATA_KEY)
        .is_some();
    (page_down, turned)
}

async fn lookup_osd_directory(
    config: OcrConfig,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> crate::Result<Option<String>> {
    match tokio::task::spawn_blocking(move || recognition::existing_osd_directory(&config)).await {
        Ok(directory) => Ok(directory),
        Err(error) if error.is_cancelled() => Err(crate::XbergError::Cancelled),
        Err(error) => {
            tracing::warn!(%error, "Optional recognition-orientation model lookup failed; retaining primary OCR");
            optional_read_failed(
                warnings,
                "recognition orientation",
                &crate::XbergError::Other(error.to_string()),
            );
            Ok(None)
        }
    }
}

#[cfg(auto_rotate)]
fn implicit_config(config: &OcrConfig) -> (OcrConfig, f64) {
    let mut rotated_config = config.clone();
    rotated_config.auto_rotate = Some(true);
    rotated_config.element_config = Some(OcrElementConfig {
        include_elements: true,
        min_level: OcrElementLevel::Word,
        ..Default::default()
    });
    let row_threshold = rotated_config.tesseract_config.as_ref().map_or_else(
        || crate::types::TesseractConfig::default().table_row_threshold_ratio,
        |config| config.table_row_threshold_ratio,
    );
    (rotated_config, row_threshold)
}

/// The half-turn raster exists only while this step runs; one page at a time process-wide keeps the
/// decoded and re-encoded copies inside a single `max_content_size` budget. ~keep
static HALF_TURN_PREPARE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// Return once `cancel` is cancelled, and never without a token.
pub(super) async fn wait_for_cancel(cancel: Option<&CancellationToken>) {
    let Some(cancel) = cancel else {
        return std::future::pending().await;
    };
    while !cancel.is_cancelled() {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

fn half_turn(raster: &[u8], limits: &crate::security::SecurityLimits) -> Option<Vec<u8>> {
    let live_bytes = u64::try_from(raster.len()).ok()?;
    let mut rgb = crate::extraction::image_decode::decode_standard_rgb8_with_additional_live_bytes_and_security_limits(
        raster, limits, live_bytes,
    )
    .ok()?;
    image::imageops::rotate180_in_place(&mut rgb);
    encode_png_within(&rgb, limits.max_content_size)
}

fn encode_png_within(rgb: &image::RgbImage, max_bytes: usize) -> Option<Vec<u8>> {
    let mut encoded = Vec::new();
    rgb.write_to(&mut std::io::Cursor::new(&mut encoded), image::ImageFormat::Png)
        .ok()?;
    (encoded.len() <= max_bytes).then_some(encoded)
}

#[cfg(auto_rotate)]
const GLYPH_SAMPLE_EDGE: u32 = 512;
// RGB thumbnail, luminance and foreground masks, and spare capacity for the glyph estimator's
// flood-fill stack, component heights and letter bodies. At most 20% of pixels are visited
// by the flood fill, so six usize slots per sample cover all three vectors and reallocations. ~keep
#[cfg(auto_rotate)]
const GLYPH_PROBE_WORKSPACE: usize =
    GLYPH_SAMPLE_EDGE as usize * GLYPH_SAMPLE_EDGE as usize * (5 + 6 * size_of::<usize>());

#[cfg(auto_rotate)]
fn raster_has_glyphs(raster: &[u8], limits: &SecurityLimits) -> bool {
    let Ok(rgb) = crate::extraction::image_decode::decode_standard_rgb8_with_additional_live_bytes_and_security_limits(
        raster,
        limits,
        GLYPH_PROBE_WORKSPACE as u64,
    ) else {
        return false;
    };
    let (width, height) = rgb.dimensions();
    let longest = width.max(height);
    let sample = if longest > GLYPH_SAMPLE_EDGE {
        let shrink = |length| ((u64::from(length) * u64::from(GLYPH_SAMPLE_EDGE)) / u64::from(longest)).max(1) as u32;
        image::imageops::thumbnail(&rgb, shrink(width), shrink(height))
    } else {
        rgb
    };
    crate::image::text_height::median_glyph_height(sample.as_raw(), sample.width() as usize, sample.height() as usize)
        .is_some()
}

fn single_table(result: &ExtractedDocument, (width, height): (u32, u32)) -> Option<(&Table, BoundingBox)> {
    const MIN_ROWS: usize = 3;
    const MIN_COLUMNS: usize = 2;
    let [table] = result.tables.as_slice() else {
        return None;
    };
    let first = table.cells.first()?;
    let bbox = table.bounding_box?;
    if !(0.0 <= bbox.x0
        && bbox.x0 < bbox.x1
        && bbox.x1 <= f64::from(width)
        && 0.0 <= bbox.y0
        && bbox.y0 < bbox.y1
        && bbox.y1 <= f64::from(height))
        || table.cells.len() < MIN_ROWS
        || first.len() < MIN_COLUMNS
        || !table
            .cells
            .iter()
            .all(|row| row.len() == first.len() && row.iter().all(|cell| !cell.trim().is_empty()))
    {
        return None;
    }
    Some((table, bbox))
}

fn complete_table_text(
    result: &ExtractedDocument,
    dimensions: (u32, u32),
    row_threshold: f64,
    matches: impl Fn(&[Vec<String>], &[OcrElement], BoundingBox, f64) -> bool,
) -> Option<String> {
    let (table, bbox) = single_table(result, dimensions)?;
    let markdown = crate::table_to_markdown(table);
    let words = table.cells.iter().flatten().flat_map(|cell| cell.split_whitespace());
    if usize::try_from(selected_word_count(result)?).ok()? != words.clone().count()
        || (markdown.trim() != result.content.trim() && !words.clone().eq(result.content.split_whitespace()))
    {
        return None;
    }
    let evidence = Some(result.ocr_elements.as_slice()).filter(|items| !items.is_empty())?;
    if !matches(&table.cells, evidence, bbox, row_threshold) {
        return None;
    }
    Some(words.collect::<Vec<_>>().join(" "))
}

fn iterator_word(element: &OcrElement, bbox: BoundingBox) -> Option<HocrWord> {
    if element.backend_metadata.get("backend")?.as_str()? != "tesseract-iterator" {
        return None;
    }
    let (left, top, width, height) = element.geometry.to_aabb();
    let center_x = f64::from(left) + f64::from(width) / 2.0;
    let center_y = f64::from(top) + f64::from(height) / 2.0;
    (width > 0 && height > 0 && (bbox.x0..=bbox.x1).contains(&center_x) && (bbox.y0..=bbox.y1).contains(&center_y))
        .then(|| HocrWord {
            text: element.text.clone(),
            left,
            top,
            width,
            height,
            confidence: element.confidence.recognition,
        })
}

fn table_matches_iterator_rows(
    cells: &[Vec<String>],
    elements: &[OcrElement],
    bbox: BoundingBox,
    row_threshold: f64,
) -> bool {
    // Independently order the raw words by geometry. Tesseract's iterator may emit entire columns first. ~keep
    let Some(words) = elements
        .iter()
        .filter(|element| element.level == OcrElementLevel::Word)
        .map(|element| iterator_word(element, bbox))
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    table_matches_words(cells, &words, row_threshold)
}

fn table_matches_words(cells: &[Vec<String>], words: &[HocrWord], row_threshold: f64) -> bool {
    let row_positions = detect_rows(words, row_threshold);
    if row_positions.len() != cells.len() {
        return false;
    }
    let mut rows = vec![Vec::new(); row_positions.len()];
    for word in words {
        let Some(row) = find_row_index(&row_positions, word) else {
            return false;
        };
        rows[row].push(word);
    }
    rows.into_iter().zip(cells).all(|(mut raw, cells)| {
        raw.sort_unstable_by_key(|word| word.left);
        raw.windows(2).all(|pair| pair[0].left < pair[1].left)
            && raw
                .iter()
                .flat_map(|word| word.text.split_whitespace())
                .eq(cells.iter().flat_map(|cell| cell.split_whitespace()))
    })
}

/// Returns whether the tables were moved into `raster`; a result outside the recovery shape
/// keeps its recognition frame.
#[cfg(auto_rotate)]
pub(super) fn scale_recovered_table_to_raster(result: &mut ExtractedDocument, raster: (u32, u32)) -> bool {
    let Some((width, height)) = page_read_dimensions(result) else {
        return false;
    };
    if !matches!(result.tables.len(), 1 | 2) {
        return false;
    }
    let scale_x = f64::from(raster.0) / f64::from(width);
    let scale_y = f64::from(raster.1) / f64::from(height);
    for bbox in result
        .tables
        .iter_mut()
        .filter_map(|table| std::sync::Arc::make_mut(table).bounding_box.as_mut())
    {
        bbox.x0 *= scale_x;
        bbox.x1 *= scale_x;
        bbox.y0 *= scale_y;
        bbox.y1 *= scale_y;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr_metadata_keys::{OCR_AUTO_ROTATED_METADATA_KEY, OCR_ORIENTATION_DEGREES_METADATA_KEY};

    mod half_turn;

    #[test]
    #[cfg(auto_rotate)]
    fn only_an_otherwise_wordless_primary_read_is_asked_for_orientation_evidence() {
        use crate::ocr::tesseract_backend::orientation_evidence::Capture;

        let captures = |extraction: &ExtractionConfig, config: &OcrConfig| {
            let retry = OrientationRetry::new(extraction, OcrQualityThresholds::default());
            let mut reads = (config.clone(), config.clone());
            retry.capture_primary(config, [&mut reads.0, &mut reads.1]);
            [
                reads.0.read_runtime.orientation_capture,
                reads.1.read_runtime.orientation_capture,
            ]
        };
        let plain = OcrConfig::default();
        assert!(matches!(
            captures(&ExtractionConfig::default(), &plain),
            [Some(Capture::Primary), Some(Capture::Primary)]
        ));

        let with_elements = OcrConfig {
            element_config: Some(OcrElementConfig::default()),
            ..Default::default()
        };
        assert!(matches!(
            captures(&ExtractionConfig::default(), &with_elements),
            [None, None]
        ));

        let recognition_eligible = ExtractionConfig {
            ocr: Some(OcrConfig::default()),
            ..Default::default()
        };
        assert!(matches!(captures(&recognition_eligible, &plain), [None, None]));
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn cancelled_retry_does_not_probe() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            retry
                .prepare_retry(Some(&cancel), async { panic!("cancelled retry probed") })
                .await,
            Err(crate::XbergError::Cancelled)
        ));
        assert!(retry.cached_model_ready.get().is_none());
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn exhausted_retry_does_not_probe() {
        let limits = SecurityLimits {
            max_iterations: 0,
            ..Default::default()
        };
        let exhausted = OrientationRetry::new(
            &ExtractionConfig {
                security_limits: Some(limits),
                ..Default::default()
            },
            OcrQualityThresholds::default(),
        );
        assert!(
            !exhausted
                .prepare_retry(None, async { panic!("exhausted retry probed") })
                .await
                .unwrap()
        );
        assert!(exhausted.cached_model_ready.get().is_none());
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn cold_retry_probes_first_and_then_declines() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        retry
            .cached_model_ready
            .set(false)
            .expect("model cache starts uninitialized");
        let probed = std::sync::atomic::AtomicBool::new(false);
        let ready = retry
            .prepare_retry(None, async {
                probed.store(true, std::sync::atomic::Ordering::SeqCst);
                true
            })
            .await
            .unwrap();
        assert!(
            probed.load(std::sync::atomic::Ordering::SeqCst),
            "the glyph probe runs first"
        );
        assert!(!ready, "a page whose model is not available is read as it is");
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn a_page_without_evidence_never_looks_the_model_up() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        assert!(!retry.prepare_retry(None, async { false }).await.unwrap());
        assert!(
            retry.cached_model_ready.get().is_none(),
            "a page with no text evidence must not start a model lookup or download"
        );
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn cancellation_during_the_probe_prevents_retry() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        retry
            .cached_model_ready
            .set(true)
            .expect("model cache starts uninitialized");
        let cancel = CancellationToken::new();
        let result = retry
            .prepare_retry(Some(&cancel), async {
                cancel.cancel();
                true
            })
            .await;
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    }

    #[cfg(all(auto_rotate, feature = "ocr", not(target_arch = "wasm32")))]
    mod first_use {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        use tracing_subscriber::layer::{Context, SubscriberExt as _};
        use tracing_subscriber::{Layer, Registry};

        use super::*;

        const CACHE_ROOT: &str = "XBERG_ORIENTATION_FIRST_USE_ROOT";
        const MODEL_FILE: &str = "PP-LCNet_x1_0_doc_ori.onnx";

        /// A local Hub that answers every request with 404 and records each request line. With a hold
        /// directory it writes `requested` there on the first model request and answers only once
        /// `release` exists. ~keep
        struct LocalHub {
            endpoint: String,
            requests: Arc<Mutex<Vec<String>>>,
            stop: Arc<AtomicBool>,
            thread: Option<std::thread::JoinHandle<()>>,
        }

        impl LocalHub {
            fn start(hold: Option<std::path::PathBuf>) -> Self {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind the local hub");
                listener.set_nonblocking(true).expect("non-blocking listener");
                let endpoint = format!("http://{}", listener.local_addr().expect("local address"));
                let requests = Arc::new(Mutex::new(Vec::new()));
                let stop = Arc::new(AtomicBool::new(false));
                let (seen, done) = (Arc::clone(&requests), Arc::clone(&stop));
                let thread = std::thread::spawn(move || {
                    while !done.load(Ordering::SeqCst) {
                        let Ok((mut stream, _)) = listener.accept() else {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                            continue;
                        };
                        stream.set_nonblocking(false).expect("blocking stream");
                        stream
                            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                            .expect("read timeout");
                        let mut head = Vec::new();
                        let mut byte = [0_u8; 1];
                        while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|n| n == 1) {
                            head.push(byte[0]);
                        }
                        let line = String::from_utf8_lossy(&head)
                            .lines()
                            .next()
                            .unwrap_or_default()
                            .to_string();
                        let held = hold.clone().filter(|_| line.contains(MODEL_FILE));
                        seen.lock().unwrap().push(line);
                        if let Some(dir) = held {
                            let _ = std::fs::write(dir.join("requested"), b"");
                            let deadline = web_time::Instant::now() + std::time::Duration::from_secs(30);
                            while !dir.join("release").exists() && web_time::Instant::now() < deadline {
                                std::thread::sleep(std::time::Duration::from_millis(5));
                            }
                        }
                        let _ = stream
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                });
                Self {
                    endpoint,
                    requests,
                    stop,
                    thread: Some(thread),
                }
            }

            fn model_requests(&self) -> usize {
                self.requests
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|line| line.contains(MODEL_FILE))
                    .count()
            }
        }

        impl Drop for LocalHub {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::SeqCst);
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
            }
        }

        #[derive(Default)]
        struct Message(String);

        impl tracing::field::Visit for Message {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }

        #[derive(Clone, Default)]
        struct Warnings(Arc<Mutex<Vec<String>>>);

        impl<S: tracing::Subscriber> Layer<S> for Warnings {
            fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
                if *event.metadata().level() == tracing::Level::WARN {
                    let mut message = Message::default();
                    event.record(&mut message);
                    self.0.lock().unwrap().push(message.0);
                }
            }
        }

        fn run_first_use_child(name: &str, offline: bool, hold: bool) -> LocalHub {
            let cache = tempfile::TempDir::new().unwrap();
            run_child_in_cache(name, cache.path(), offline, hold)
        }

        fn run_child_in_cache(name: &str, cache: &std::path::Path, offline: bool, hold: bool) -> LocalHub {
            let hub = LocalHub::start(hold.then(|| cache.to_path_buf()));
            crate::utils::test_support::run_child_test(
                &format!("extractors::pdf::ocr::orientation_retry::tests::first_use::{name}"),
                CACHE_ROOT,
                cache,
                |command| {
                    command
                        .env("HF_HOME", cache)
                        .env("HF_ENDPOINT", &hub.endpoint)
                        .env_remove("HF_HUB_CACHE")
                        .env_remove("HUGGINGFACE_HUB_CACHE")
                        .env_remove("HUGGINGFACE_HUB_OFFLINE");
                    if offline {
                        command.env("HF_HUB_OFFLINE", "1");
                    } else {
                        command.env_remove("HF_HUB_OFFLINE");
                    }
                },
            );
            hub
        }

        /// With the model missing, one document warns once and a second document warns again. ~keep
        async fn missing_model_warns_once_per_document(expected_warnings_per_document: usize) {
            let warnings = Warnings::default();
            tracing::subscriber::set_global_default(Registry::default().with(warnings.clone()))
                .expect("the child process has no subscriber yet");
            let count = || {
                warnings
                    .0
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|message| message.contains(MODEL_FILE))
                    .count()
            };

            let first = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
            assert!(!first.classifier_ready().await);
            assert!(!first.classifier_ready().await);
            assert_eq!(count(), expected_warnings_per_document, "one warning for one document");

            let second = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
            assert!(!second.classifier_ready().await);
            assert_eq!(count(), 2 * expected_warnings_per_document, "each document warns once");
        }

        #[test]
        fn a_missing_model_is_requested_from_the_hub_on_first_use() {
            let hub = run_first_use_child(
                "a_missing_model_is_requested_from_the_hub_on_first_use_child",
                false,
                false,
            );
            assert!(
                hub.model_requests() >= 2,
                "each document asks the hub for the model: {:?}",
                hub.requests.lock().unwrap()
            );
        }

        #[test]
        #[ignore = "run in an isolated subprocess by a_missing_model_is_requested_from_the_hub_on_first_use"]
        fn a_missing_model_is_requested_from_the_hub_on_first_use_child() {
            if crate::utils::test_support::child_test_root(CACHE_ROOT).is_none() {
                return;
            }
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(missing_model_warns_once_per_document(1));
        }

        #[test]
        fn an_offline_host_never_asks_the_hub_and_says_so_once_per_document() {
            let hub = run_first_use_child(
                "an_offline_host_never_asks_the_hub_and_says_so_once_per_document_child",
                true,
                false,
            );
            assert_eq!(
                hub.requests.lock().unwrap().len(),
                0,
                "HF_HUB_OFFLINE stops the request"
            );
        }

        #[test]
        #[ignore = "run in an isolated subprocess by an_offline_host_never_asks_the_hub_and_says_so_once_per_document"]
        fn an_offline_host_never_asks_the_hub_and_says_so_once_per_document_child() {
            if crate::utils::test_support::child_test_root(CACHE_ROOT).is_none() {
                return;
            }
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(missing_model_warns_once_per_document(1));
        }

        /// Runs `child` with the pinned model in its cache. The callers are ignored by default; without
        /// the model they return early unless `XBERG_REQUIRE_MODELS=1`. ~keep
        fn run_with_the_cached_model(child: &str) -> Option<LocalHub> {
            let Some(model) = std::env::var_os("XBERG_ORIENTATION_TEST_MODEL") else {
                assert_ne!(
                    std::env::var("XBERG_REQUIRE_MODELS").as_deref(),
                    Ok("1"),
                    "provide the pinned orientation model"
                );
                return None;
            };
            let cache = tempfile::TempDir::new().unwrap();
            let cached = cache.path().join(
                "hub/models--xberg-io--paddleocr-onnx-models/snapshots/bc5ec866cf0e798e667808dfa51b0ba8ad0dafc8/v2/classifiers",
            );
            std::fs::create_dir_all(&cached).unwrap();
            std::fs::copy(model, cached.join(MODEL_FILE)).unwrap();
            Some(run_child_in_cache(child, cache.path(), false, false))
        }

        /// The pinned model is already in the cache, as on a machine that ran an explicit rotation
        /// before. The retry finds it ready and sends the hub no request. ~keep
        #[test]
        #[ignore = "needs the orientation model"]
        fn a_cached_model_is_ready_with_no_hub_request() {
            let Some(hub) = run_with_the_cached_model("a_cached_model_is_ready_with_no_hub_request_child") else {
                return;
            };
            assert_eq!(
                hub.requests.lock().unwrap().len(),
                0,
                "a cached model needs no request: {:?}",
                hub.requests.lock().unwrap()
            );
        }

        #[test]
        #[ignore = "run in an isolated subprocess by a_cached_model_is_ready_with_no_hub_request"]
        fn a_cached_model_is_ready_with_no_hub_request_child() {
            if crate::utils::test_support::child_test_root(CACHE_ROOT).is_none() {
                return;
            }
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
                    assert!(retry.classifier_ready().await, "a cached model is ready");
                });
        }

        #[cfg(all(feature = "tokio-runtime", feature = "bundle-tessdata-eng"))]
        #[test]
        #[ignore = "needs the orientation model"]
        fn only_a_turned_page_is_recognized_a_second_time() {
            run_with_the_cached_model("only_a_turned_page_is_recognized_a_second_time_child");
        }

        /// The first read is made to look poor and longer than a certificate holds, so each page takes the
        /// classifier route. The upright page is recognized once and keeps its first read. ~keep
        #[cfg(all(feature = "tokio-runtime", feature = "bundle-tessdata-eng"))]
        #[test]
        #[ignore = "run in an isolated subprocess by only_a_turned_page_is_recognized_a_second_time"]
        fn only_a_turned_page_is_recognized_a_second_time_child() {
            use crate::ocr::tesseract_backend::read_counter;

            const UPRIGHT: usize = 48_530_001;
            const SIDEWAYS: usize = 48_530_002;
            if crate::utils::test_support::child_test_root(CACHE_ROOT).is_none() {
                return;
            }
            let upright = image::load_from_memory(include_bytes!(
                "../../../../tests/fixtures/ocr/monospace_rent_roll_page.png"
            ))
            .unwrap();
            let sideways = upright.rotate90();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            for (page, key) in [(upright, UPRIGHT), (sideways, SIDEWAYS)] {
                let mut png = std::io::Cursor::new(Vec::new());
                page.write_to(&mut png, image::ImageFormat::Png).unwrap();
                let ocr = OcrConfig {
                    language: vec!["eng".into()],
                    security_limits: Some(SecurityLimits {
                        max_archive_size: key,
                        ..Default::default()
                    }),
                    backend_options: Some(serde_json::json!({ "use_cache": false })),
                    ..Default::default()
                };
                let config = ExtractionConfig {
                    ocr: Some(ocr.clone()),
                    ..Default::default()
                };
                let result = runtime.block_on(async {
                    let backend: Arc<dyn OcrBackend> = Arc::new(crate::ocr::tesseract_backend::TesseractBackend::new());
                    let raster = Arc::new(png.into_inner());
                    let mut primary = backend.process_image(&raster, &ocr).await.unwrap();
                    assert_eq!(read_counter::recognitions(key), 1, "the first read");
                    primary.tables.clear();
                    primary.content = "zzq ".repeat(1025);
                    primary.metadata.additional.insert("mean_text_conf".into(), 10.into());
                    OrientationRetry::new(&config, OcrQualityThresholds::default())
                        .after_ocr(
                            &backend,
                            raster.into(),
                            (&ocr, &ocr),
                            Ok(primary),
                            None,
                            RecognitionRecovery::TableOrProse,
                        )
                        .await
                        .unwrap()
                });
                assert_eq!(read_counter::reads(key), 2, "both pages ask for the classifier read");
                if key == UPRIGHT {
                    assert_eq!(read_counter::recognitions(key), 1, "an upright page is recognized once");
                    assert_eq!(result.content, "zzq ".repeat(1025));
                } else {
                    assert_eq!(read_counter::recognitions(key), 2, "a turned page is recognized again");
                }
            }
        }

        #[test]
        fn a_busy_initializer_makes_the_retry_wait_and_then_read_the_page_as_it_is() {
            let hub = run_first_use_child("a_busy_initializer_makes_the_retry_wait_child", false, true);
            assert!(
                hub.model_requests() >= 2,
                "the explicit loader and the retry each ask the hub: {:?}",
                hub.requests.lock().unwrap()
            );
        }

        /// An explicit run holds the model download open. The retry waits for it, and when the model
        /// is still missing afterwards it reads the page as it is. A retry that gave up at once would
        /// finish inside the first 600 ms. ~keep
        #[test]
        #[ignore = "run in an isolated subprocess by a_busy_initializer_makes_the_retry_wait_and_then_read_the_page_as_it_is"]
        fn a_busy_initializer_makes_the_retry_wait_child() {
            let Some(root) = crate::utils::test_support::child_test_root(CACHE_ROOT) else {
                return;
            };
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    let explicit = std::thread::spawn(|| tesseract_detector(None).prepare_fetching());
                    let release = root.join("release");
                    let deadline = web_time::Instant::now() + std::time::Duration::from_secs(20);
                    while !root.join("requested").exists() && web_time::Instant::now() < deadline {
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                    if !root.join("requested").exists() {
                        std::fs::write(&release, b"").unwrap();
                        panic!("the explicit loader never asked the hub for the model");
                    }

                    let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
                    let mut waiting = tokio::spawn(async move { retry.classifier_ready().await });
                    let early = tokio::time::timeout(std::time::Duration::from_millis(600), &mut waiting).await;
                    std::fs::write(&release, b"").unwrap();

                    assert!(early.is_err(), "the retry waits for the busy initializer");
                    assert!(
                        !waiting.await.unwrap(),
                        "a model that stays missing reads the page as it is"
                    );
                    assert!(!explicit.join().unwrap());
                });
        }
    }

    #[tokio::test]
    async fn recognition_cancellation_and_exhaustion_precede_the_cache_probe() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            retry
                .prepare_recognition(Some(&cancel), async { panic!("cancelled OSD probe") })
                .await,
            Err(crate::XbergError::Cancelled)
        ));
        let exhausted = OrientationRetry::new(
            &ExtractionConfig {
                security_limits: Some(SecurityLimits {
                    max_iterations: 0,
                    ..Default::default()
                }),
                ..Default::default()
            },
            OcrQualityThresholds::default(),
        );
        assert!(
            exhausted
                .prepare_recognition(None, async { panic!("exhausted OSD probe") })
                .await
                .unwrap()
                .is_none()
        );
    }

    #[cfg(auto_rotate)]
    #[tokio::test]
    async fn an_exhausted_budget_never_fetches_the_classifier_for_a_primary_without_osd() {
        let models = tempfile::tempdir().unwrap();
        std::fs::write(models.path().join("eng.traineddata"), b"fixture").unwrap();
        let ocr = OcrConfig {
            tessdata_path: Some(models.path().into()),
            ..Default::default()
        };
        let config = ExtractionConfig {
            ocr: Some(ocr.clone()),
            security_limits: Some(SecurityLimits {
                max_iterations: 0,
                ..Default::default()
            }),
            ..Default::default()
        };
        let retry = OrientationRetry::new(&config, OcrQualityThresholds::default());
        let scripted = Arc::new(ScriptedBackend {
            kind: crate::plugins::OcrBackendType::Custom,
            replies: parking_lot::Mutex::new(Default::default()),
            rasters: Default::default(),
            configs: Default::default(),
        });
        let backend: Arc<dyn OcrBackend> = scripted.clone();
        let result = retry
            .after_recognition(
                &backend,
                Arc::new(png_with_one_red_corner()).into(),
                (&ocr, &ocr),
                inverted_primary(),
                None,
                RecognitionRecovery::Table,
            )
            .await
            .unwrap();
        assert_eq!(result.content, "zzq xkv");
        assert!(scripted.rasters.lock().is_empty());
        assert_eq!(
            retry.cached_model_ready.get(),
            None,
            "the classifier is not looked up or downloaded once no attempt is left"
        );
    }

    #[tokio::test]
    async fn missing_osd_and_cancellation_after_cache_lookup_prevent_recognition() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        assert!(
            retry
                .prepare_recognition(None, async { Ok(None) })
                .await
                .unwrap()
                .is_none()
        );
        let cancel = CancellationToken::new();
        assert!(matches!(
            retry
                .prepare_recognition(Some(&cancel), async {
                    cancel.cancel();
                    Ok(Some("existing models".into()))
                })
                .await,
            Err(crate::XbergError::Cancelled)
        ));
    }

    #[test]
    #[cfg(auto_rotate)]
    fn empty_read_requires_glyphs_not_blank_or_ruled_paper() {
        let limits = SecurityLimits::default();
        let mut raster = image::RgbImage::from_pixel(120, 120, image::Rgb([255; 3]));
        let has_glyphs = |raster: &image::RgbImage| {
            let mut bytes = std::io::Cursor::new(Vec::new());
            raster
                .write_to(&mut bytes, image::ImageFormat::Png)
                .expect("PNG encodes");
            raster_has_glyphs(bytes.get_ref(), &limits)
        };
        assert!(!has_glyphs(&raster));

        for line in (12..120).step_by(12) {
            for x in 8..112 {
                raster.put_pixel(x, line, image::Rgb([0; 3]));
                raster.put_pixel(x, line + 1, image::Rgb([0; 3]));
            }
        }
        assert!(!has_glyphs(&raster));
        assert!(!has_glyphs(&image::imageops::rotate90(&raster)));

        for left in (12..100).step_by(12) {
            for y in 5..10 {
                for x in left..left + 3 {
                    raster.put_pixel(x, y, image::Rgb([0; 3]));
                }
            }
        }
        assert!(has_glyphs(&raster));
    }

    #[test]
    #[cfg(auto_rotate)]
    fn empty_raster_probe_accounts_for_workspace_beyond_decoded_rgb() {
        let mut raster = image::RgbImage::from_pixel(120, 120, image::Rgb([255; 3]));
        for left in (12..100).step_by(12) {
            for y in 5..10 {
                for x in left..left + 3 {
                    raster.put_pixel(x, y, image::Rgb([0; 3]));
                }
            }
        }
        let mut encoded = std::io::Cursor::new(Vec::new());
        raster
            .write_to(&mut encoded, image::ImageFormat::Png)
            .expect("PNG encodes");
        let bytes = encoded.into_inner();
        let required = bytes.len() + raster.as_raw().len() + GLYPH_PROBE_WORKSPACE;
        let mut limits = SecurityLimits {
            max_content_size: required,
            ..Default::default()
        };
        assert!(raster_has_glyphs(&bytes, &limits));
        limits.max_content_size -= 1;
        assert!(!raster_has_glyphs(&bytes, &limits));
    }

    #[test]
    #[cfg(auto_rotate)]
    fn recovery_requires_proved_rotation_and_rejects_unverified_tables() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        let confidence = ConfidenceSemantics::Legibility { scale_max: 100.0 };
        let mut candidate = ExtractedDocument {
            content: "A recovered page of ordinary text".to_string(),
            ..Default::default()
        };
        let metadata = &mut candidate.metadata.additional;
        metadata.insert("mean_text_conf".into(), 94.into());
        metadata.insert(OCR_AUTO_ROTATED_METADATA_KEY.into(), true.into());
        metadata.insert(OCR_ORIENTATION_DEGREES_METADATA_KEY.into(), 0.into());
        assert!(!retry.accepts(&candidate, confidence, 0.5));

        candidate
            .metadata
            .additional
            .insert(OCR_ORIENTATION_DEGREES_METADATA_KEY.into(), 270.into());
        assert!(retry.accepts(&candidate, confidence, 0.5));

        candidate.metadata.additional.insert("mean_text_conf".into(), 67.into());
        assert!(!retry.accepts(&candidate, confidence, 0.5));
        candidate.metadata.additional.insert("mean_text_conf".into(), 94.into());
        candidate.tables.push(Arc::new(crate::types::Table::default()));
        assert!(!retry.accepts(&candidate, confidence, 0.5));
    }

    fn table_iterator_evidence() -> Vec<OcrElement> {
        let mut evidence = Vec::new();
        for (row, text) in [
            ["Cash", "100", "31,290"],
            ["Rent", "107", "77,078"],
            ["Fuel", "114", "71,433"],
        ]
        .into_iter()
        .enumerate()
        {
            for (column, token) in text.into_iter().enumerate() {
                evidence.push(OcrElement {
                    text: token.into(),
                    level: OcrElementLevel::Word,
                    geometry: crate::types::OcrBoundingGeometry::Rectangle {
                        left: 30 + 25 * column as u32,
                        top: 50 + 30 * row as u32,
                        width: 10,
                        height: 10,
                    },
                    backend_metadata: std::collections::HashMap::from([(
                        "backend".into(),
                        "tesseract-iterator".into(),
                    )]),
                    ..Default::default()
                });
            }
        }
        evidence.reverse();
        evidence
    }

    pub(super) fn table_candidate() -> ExtractedDocument {
        let mut candidate = ExtractedDocument {
            content: "Cash 100 31,290 Rent 107 77,078 Fuel 114 71,433".into(),
            tables: vec![std::sync::Arc::new(crate::types::Table {
                cells: vec![
                    vec!["Cash 100".into(), "31,290".into()],
                    vec!["Rent 107".into(), "77,078".into()],
                    vec!["Fuel 114".into(), "71,433".into()],
                ],
                bounding_box: Some(crate::types::BoundingBox {
                    x0: 20.0,
                    y0: 40.0,
                    x1: 180.0,
                    y1: 160.0,
                }),
                ..Default::default()
            })],
            ..Default::default()
        };
        candidate.ocr_elements = table_iterator_evidence();
        let metadata = &mut candidate.metadata.additional;
        metadata.insert(
            crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(),
            200.into(),
        );
        metadata.insert(
            crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(),
            200.into(),
        );
        metadata.insert("word_count".into(), 9.into());
        metadata.insert("mean_text_conf".into(), 94.into());
        metadata.insert(OCR_AUTO_ROTATED_METADATA_KEY.into(), true.into());
        metadata.insert(OCR_ORIENTATION_DEGREES_METADATA_KEY.into(), 270.into());
        candidate
    }

    #[test]
    #[cfg(auto_rotate)]
    fn recovery_requires_exact_ordered_iterator_tokens_for_flat_or_markdown_tables() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        let confidence = ConfidenceSemantics::Legibility { scale_max: 100.0 };
        let candidate = table_candidate();
        assert!(retry.accepts(&candidate, confidence, 0.5));

        let mut markdown_table = candidate.clone();
        markdown_table.content = crate::table_to_markdown(&markdown_table.tables[0]);
        assert!(retry.accepts(&markdown_table, confidence, 0.5));

        let mut substituted = markdown_table.clone();
        std::sync::Arc::make_mut(&mut substituted.tables[0]).cells[0][1] = "31,299".into();
        substituted.content = crate::table_to_markdown(&substituted.tables[0]);
        assert!(
            !retry.accepts(&substituted, confidence, 0.5),
            "rendered markup cannot vouch for its own cells"
        );

        markdown_table.content.push_str("\nUnclaimed words");
        assert!(!retry.accepts(&markdown_table, confidence, 0.5));

        let mut mismatched_text = candidate.clone();
        mismatched_text.content = "Rent 107 77,078 Cash 100 31,290 Fuel 114 71,433".into();
        assert!(!retry.accepts(&mismatched_text, confidence, 0.5));
    }

    #[test]
    #[cfg(auto_rotate)]
    fn recovery_rejects_sparse_duplicate_and_off_page_tables() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        let confidence = ConfidenceSemantics::Legibility { scale_max: 100.0 };
        let mut candidate = table_candidate();
        let mut sparse_table = candidate.clone();
        std::sync::Arc::make_mut(&mut sparse_table.tables[0]).cells[1][1].clear();
        sparse_table.content = "Cash 100 31,290 Rent 107 Fuel 114 71,433".into();
        assert!(!retry.accepts(&sparse_table, confidence, 0.5));

        let mut duplicate = candidate.clone();
        duplicate.tables.push(candidate.tables[0].clone());
        assert!(!retry.accepts(&duplicate, confidence, 0.5));

        let mut off_page = candidate.clone();
        std::sync::Arc::make_mut(&mut off_page.tables[0])
            .bounding_box
            .as_mut()
            .unwrap()
            .y1 = 201.0;
        assert!(!retry.accepts(&off_page, confidence, 0.5));

        let mut three_tables = candidate.clone();
        three_tables
            .tables
            .extend([candidate.tables[0].clone(), candidate.tables[0].clone()]);
        let unscaled = three_tables.tables[0].bounding_box;
        assert!(!scale_recovered_table_to_raster(&mut three_tables, (100, 50)));
        assert_eq!(three_tables.tables[0].bounding_box, unscaled);

        assert!(scale_recovered_table_to_raster(&mut candidate, (100, 50)));
        let bbox = candidate.tables[0].bounding_box.unwrap();
        assert_eq!((bbox.x0, bbox.y0, bbox.x1, bbox.y1), (10.0, 10.0, 90.0, 40.0));
    }

    #[test]
    #[cfg(auto_rotate)]
    fn a_result_without_both_processed_dimensions_keeps_its_recognition_frame() {
        use crate::ocr_metadata_keys::{
            OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
        };

        for missing in [
            vec![OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY],
            vec![OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY],
            vec![
                OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
                OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY,
            ],
        ] {
            let mut candidate = table_candidate();
            for key in &missing {
                candidate.metadata.additional.remove(*key);
            }
            let unscaled = candidate.tables[0].bounding_box;
            assert!(
                !scale_recovered_table_to_raster(&mut candidate, (100, 50)),
                "{missing:?}"
            );
            assert_eq!(candidate.tables[0].bounding_box, unscaled, "{missing:?}");
        }
    }

    #[test]
    #[cfg(auto_rotate)]
    fn table_retry_keeps_the_original_when_reported_word_count_disagrees() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        let confidence = ConfidenceSemantics::Legibility { scale_max: 100.0 };
        let mut candidate = table_candidate();
        assert!(retry.accepts(&candidate, confidence, 0.5));
        candidate.metadata.additional.insert("word_count".into(), 8.into());
        let original = ExtractedDocument {
            content: "primary OCR text".into(),
            ..Default::default()
        };
        let selected = retry
            .select_implicit(Ok(candidate), original, &OcrConfig::default(), confidence, 0.5)
            .unwrap();
        assert_eq!(selected.content, "primary OCR text");
        assert!(selected.tables.is_empty());
    }

    #[test]
    #[cfg(auto_rotate)]
    fn table_retry_uses_the_retained_native_count_even_if_metadata_disagrees() {
        use crate::ocr_receipt::{OcrReadReceipt, RetainedWordCount};

        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        let confidence = ConfidenceSemantics::Legibility { scale_max: 100.0 };
        let mut candidate = table_candidate();
        candidate.metadata.additional.insert("word_count".into(), 8.into());
        assert!(!retry.accepts(&candidate, confidence, 0.5));

        let mut receipt = OcrReadReceipt::from_metadata(&candidate.metadata);
        receipt.retained_word_count = RetainedWordCount::Recorded(Some(9));
        candidate.ocr_read_receipt = Some(receipt);
        assert!(retry.accepts(&candidate, confidence, 0.5));

        candidate.metadata.additional.insert("word_count".into(), 9.into());
        receipt.retained_word_count = RetainedWordCount::Recorded(None);
        candidate.ocr_read_receipt = Some(receipt);
        assert!(!retry.accepts(&candidate, confidence, 0.5));
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn an_upright_page_is_not_a_failed_retry_and_stays_cacheable() {
        use crate::core::extractor::cacheability::{is_cacheable, scope};
        let refused = |reason: &str| {
            let reason = format!("OCR processing failed: {reason}");
            scope(async move {
                let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
                let kept = retry
                    .select_implicit(
                        Err(crate::XbergError::ocr(reason)),
                        ExtractedDocument::default(),
                        &OcrConfig::default(),
                        ConfidenceSemantics::Legibility { scale_max: 100.0 },
                        0.5,
                    )
                    .unwrap();
                (kept.processing_warnings.len(), is_cacheable())
            })
        };
        assert_eq!(refused(crate::ocr::processor::UPRIGHT_PAGE_REFUSAL).await, (0, true));
        assert_eq!(refused("engine stopped").await, (1, false));
    }

    #[test]
    #[cfg(auto_rotate)]
    fn an_accepted_table_retry_keeps_the_warning_of_a_failed_optional_retry() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        let confidence = ConfidenceSemantics::Legibility { scale_max: 100.0 };
        let mut original = ExtractedDocument::default();
        optional_read_failed(
            &mut original.processing_warnings,
            "recognition orientation",
            &crate::XbergError::Ocr {
                message: "recognition read failed".into(),
                source: None,
            },
        );

        let selected = retry
            .select_implicit(Ok(table_candidate()), original, &OcrConfig::default(), confidence, 0.5)
            .unwrap();

        assert_eq!(selected.tables.len(), 1);
        let messages: Vec<&str> = selected
            .processing_warnings
            .iter()
            .map(|warning| warning.message.as_ref())
            .collect();
        assert_eq!(
            messages,
            ["Optional OCR retry (recognition orientation) failed (ocr); kept the first read."]
        );
    }

    #[test]
    #[cfg(auto_rotate)]
    fn accepted_table_retry_exposes_only_requested_confident_elements() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        let confidence = ConfidenceSemantics::Legibility { scale_max: 100.0 };
        let mut candidate = table_candidate();
        let elements = &mut candidate.ocr_elements;
        assert_eq!(elements.len(), 9);
        elements[0].confidence.recognition = 0.95;
        let expected = elements[0].text.clone();
        let config = OcrConfig {
            element_config: Some(OcrElementConfig {
                include_elements: true,
                min_level: OcrElementLevel::Word,
                min_confidence: 0.9,
                ..Default::default()
            }),
            ..Default::default()
        };
        let selected = retry
            .select_implicit(Ok(candidate), ExtractedDocument::default(), &config, confidence, 0.5)
            .unwrap();
        assert_eq!(selected.tables.len(), 1);
        let elements = selected.ocr_elements;
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].level, OcrElementLevel::Word);
        assert_eq!(elements[0].text, expected);
    }

    struct ScriptedBackend {
        kind: crate::plugins::OcrBackendType,
        replies: parking_lot::Mutex<std::collections::VecDeque<ExtractedDocument>>,
        rasters: parking_lot::Mutex<Vec<Vec<u8>>>,
        configs: parking_lot::Mutex<Vec<OcrConfig>>,
    }

    impl crate::plugins::Plugin for ScriptedBackend {
        fn name(&self) -> &str {
            "scripted"
        }

        fn version(&self) -> String {
            "1.0.0".into()
        }

        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl OcrBackend for ScriptedBackend {
        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            self.kind
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                confidence_semantics: ConfidenceSemantics::Legibility { scale_max: 100.0 },
                ..Default::default()
            }
        }

        async fn process_page(&self, _: bytes::Bytes, _: &OcrConfig) -> crate::Result<crate::plugins::OcrPageRead> {
            panic!("orientation retries must keep the legacy method for custom backends");
        }

        async fn process_image(&self, image_bytes: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            self.rasters.lock().push(image_bytes.to_vec());
            self.configs.lock().push(config.clone());
            Ok(self.replies.lock().pop_front().expect("scripted reply"))
        }
    }

    fn marked_recognition_read() -> ExtractedDocument {
        let mut read = table_candidate();
        read.tables.clear();
        read.content = "Cash 100 31,290 Rent 107 77,078 Fuel 114 71,433".into();
        read.metadata
            .additional
            .insert(OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY.into(), true.into());
        read
    }

    fn inverted_primary() -> ExtractedDocument {
        let mut primary = table_candidate();
        primary.tables.clear();
        primary.content = "zzq xkv".into();
        primary.metadata.additional.insert("mean_text_conf".into(), 10.into());
        primary
    }

    #[tokio::test]
    async fn cancellation_ends_the_wait_for_the_half_turn_permit() {
        let _held = HALF_TURN_PREPARE.acquire().await.unwrap();
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        let backend: Arc<dyn OcrBackend> = Arc::new(ScriptedBackend {
            kind: crate::plugins::OcrBackendType::Tesseract,
            replies: Default::default(),
            rasters: Default::default(),
            configs: Default::default(),
        });
        let cancel = CancellationToken::new();
        let canceller = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            canceller.cancel();
        });

        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            retry.after_half_turn(
                &backend,
                OcrPage::from(bytes::Bytes::from(png_with_one_red_corner())),
                &OcrConfig::default(),
                &mut ExtractedDocument::default(),
                &[],
                Some(&cancel),
            ),
        )
        .await
        .expect("a cancelled wait must end while the permit is held");

        assert!(matches!(result, Err(crate::XbergError::Cancelled)), "{result:?}");
    }

    struct FailingBackend;

    impl crate::plugins::Plugin for FailingBackend {
        fn name(&self) -> &str {
            "failing"
        }

        fn version(&self) -> String {
            "1.0.0".into()
        }

        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl OcrBackend for FailingBackend {
        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Err(crate::XbergError::ocr("engine stopped at /private/model"))
        }
    }

    #[tokio::test]
    async fn optional_retry_failure_of_the_half_turn_read_is_reported() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        let backend: Arc<dyn OcrBackend> = Arc::new(FailingBackend);
        let mut original = inverted_primary();

        let recovered = retry
            .after_half_turn(
                &backend,
                OcrPage::from(bytes::Bytes::from(png_with_one_red_corner())),
                &OcrConfig::default(),
                &mut original,
                &[],
                None,
            )
            .await
            .unwrap();

        assert!(recovered.is_none());
        assert_eq!(original.content, "zzq xkv");
        assert_eq!(original.processing_warnings.len(), 1);
        assert_eq!(
            original.processing_warnings[0].message,
            "Optional OCR retry (half turn) failed (ocr); kept the first read."
        );
    }

    fn png_with_one_red_corner() -> Vec<u8> {
        let mut image = image::RgbImage::new(8, 6);
        image.put_pixel(0, 0, image::Rgb([255, 0, 0]));
        let mut encoded = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut encoded), image::ImageFormat::Png)
            .unwrap();
        encoded
    }

    /// Runs the retry against a backend that returns `replies` in order; reports the result and every raster the
    /// backend was given.
    async fn run_recognition_retry(
        replies: Vec<ExtractedDocument>,
        max_iterations: Option<usize>,
    ) -> (ExtractedDocument, Vec<Vec<u8>>) {
        let (result, rasters, _) = run_recognition_retry_with(inverted_primary(), replies, max_iterations).await;
        (result, rasters)
    }

    async fn run_recognition_retry_with(
        primary: ExtractedDocument,
        replies: Vec<ExtractedDocument>,
        max_iterations: Option<usize>,
    ) -> (ExtractedDocument, Vec<Vec<u8>>, Vec<OcrConfig>) {
        let models = tempfile::tempdir().unwrap();
        for language in ["eng", "osd"] {
            std::fs::write(models.path().join(format!("{language}.traineddata")), b"fixture").unwrap();
        }
        let ocr = OcrConfig {
            tessdata_path: Some(models.path().into()),
            ..Default::default()
        };
        let config = ExtractionConfig {
            ocr: Some(ocr.clone()),
            security_limits: max_iterations.map(|max_iterations| SecurityLimits {
                max_iterations,
                ..Default::default()
            }),
            ..Default::default()
        };
        let retry = OrientationRetry::new(&config, OcrQualityThresholds::default());
        let scripted = Arc::new(ScriptedBackend {
            kind: crate::plugins::OcrBackendType::Custom,
            replies: parking_lot::Mutex::new(replies.into()),
            rasters: Default::default(),
            configs: Default::default(),
        });
        let backend: Arc<dyn OcrBackend> = scripted.clone();
        let result = retry
            .after_ocr(
                &backend,
                Arc::new(png_with_one_red_corner()).into(),
                (&ocr, &ocr),
                Ok(primary),
                None,
                RecognitionRecovery::Table,
            )
            .await
            .unwrap();
        let rasters = scripted.rasters.lock().clone();
        let configs = scripted.configs.lock().clone();
        (result, rasters, configs)
    }

    #[cfg(not(auto_rotate))]
    async fn retry_without_osd() -> (ExtractedDocument, Vec<Vec<u8>>) {
        let models = tempfile::tempdir().unwrap();
        std::fs::write(models.path().join("eng.traineddata"), b"fixture").unwrap();
        let ocr = OcrConfig {
            tessdata_path: Some(models.path().into()),
            ..Default::default()
        };
        let config = ExtractionConfig {
            ocr: Some(ocr.clone()),
            ..Default::default()
        };
        let retry = OrientationRetry::new(&config, OcrQualityThresholds::default());
        let scripted = Arc::new(ScriptedBackend {
            kind: crate::plugins::OcrBackendType::Custom,
            replies: parking_lot::Mutex::new(vec![table_candidate()].into()),
            rasters: Default::default(),
            configs: Default::default(),
        });
        let backend: Arc<dyn OcrBackend> = scripted.clone();
        let result = retry
            .after_ocr(
                &backend,
                Arc::new(png_with_one_red_corner()).into(),
                (&ocr, &ocr),
                Ok(inverted_primary()),
                None,
                RecognitionRecovery::Table,
            )
            .await
            .unwrap();
        let rasters = scripted.rasters.lock().clone();
        (result, rasters)
    }

    #[cfg(not(auto_rotate))]
    #[tokio::test]
    async fn an_unset_policy_without_osd_keeps_the_primary_when_no_classifier_is_compiled() {
        let (result, rasters) = retry_without_osd().await;
        assert!(rasters.is_empty(), "no retry read may run without OSD or a classifier");
        assert_eq!(result.content, "zzq xkv");
        assert!(result.tables.is_empty());
    }

    #[test]
    fn an_explicit_policy_never_constructs_a_retry_for_an_ocr_block() {
        for (policy, allowed) in [(None, true), (Some(true), false), (Some(false), false)] {
            let config = ExtractionConfig {
                ocr: Some(OcrConfig {
                    auto_rotate: policy,
                    ..Default::default()
                }),
                ..Default::default()
            };
            assert_eq!(OrientationRetry::allows(&config), allowed, "{policy:?}");
        }
    }

    #[test]
    fn only_an_unset_policy_is_eligible_for_the_recognition_retry() {
        for (policy, eligible) in [(None, true), (Some(true), false), (Some(false), false)] {
            let config = OcrConfig {
                auto_rotate: policy,
                ..Default::default()
            };
            assert_eq!(
                recognition_retry_eligible(crate::plugins::set::default_plugin_set(), &config),
                eligible,
                "{policy:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_recognition_retry_keeps_the_words_the_read_itself_requested() {
        let models = tempfile::tempdir().unwrap();
        for language in ["eng", "osd"] {
            std::fs::write(models.path().join(format!("{language}.traineddata")), b"fixture").unwrap();
        }
        let requested = OcrConfig {
            tessdata_path: Some(models.path().into()),
            ..Default::default()
        };
        let config = ExtractionConfig {
            ocr: Some(requested.clone()),
            ..Default::default()
        };
        let read_with_words = OcrConfig {
            element_config: Some(OcrElementConfig {
                include_elements: true,
                min_level: OcrElementLevel::Word,
                ..Default::default()
            }),
            ..requested.clone()
        };
        for (read_config, keeps_words) in [(&requested, false), (&read_with_words, true)] {
            let retry = OrientationRetry::new(&config, OcrQualityThresholds::default());
            let backend: Arc<dyn OcrBackend> = Arc::new(ScriptedBackend {
                kind: crate::plugins::OcrBackendType::Custom,
                replies: parking_lot::Mutex::new(vec![marked_recognition_read(), table_candidate()].into()),
                rasters: Default::default(),
                configs: Default::default(),
            });
            let result = retry
                .after_ocr(
                    &backend,
                    Arc::new(png_with_one_red_corner()).into(),
                    (read_config, read_config),
                    Ok(inverted_primary()),
                    None,
                    RecognitionRecovery::Table,
                )
                .await
                .unwrap();
            assert_eq!(result.tables.len(), 1, "the recognition retry ran");
            assert_eq!(
                !result.ocr_elements.is_empty(),
                keeps_words,
                "the read's own element policy decides which words survive"
            );
        }
    }

    #[tokio::test]
    async fn page_down_evidence_rereads_the_half_turned_raster_and_returns_only_the_table() {
        let (result, rasters) = run_recognition_retry(vec![marked_recognition_read(), table_candidate()], None).await;
        assert_eq!(rasters.len(), 2, "one recognition-orientation read, one half-turn read");
        let decoded = |bytes: &[u8]| image::load_from_memory(bytes).unwrap().to_rgb8();
        assert_eq!(decoded(&rasters[0]).get_pixel(0, 0).0, [255, 0, 0]);
        let half_turned = decoded(&rasters[1]);
        assert_eq!(half_turned.get_pixel(7, 5).0, [255, 0, 0]);
        assert_eq!(half_turned.get_pixel(0, 0).0, [0, 0, 0]);
        assert_eq!(result.tables.len(), 1);
        assert!(
            !result
                .metadata
                .additional
                .contains_key(OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY)
        );
    }

    #[tokio::test]
    async fn without_page_down_evidence_the_half_turn_is_never_read() {
        let mut unmarked = marked_recognition_read();
        unmarked
            .metadata
            .additional
            .remove(OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY);
        let (result, rasters) = run_recognition_retry(vec![unmarked, table_candidate()], None).await;
        assert_eq!(rasters.len(), 1);
        assert!(result.tables.is_empty());
        assert_eq!(result.content, "zzq xkv");
    }

    #[cfg(auto_rotate)]
    #[test]
    fn the_first_read_of_a_page_to_check_keeps_its_copy_with_and_without_an_ocr_block() {
        let explicit = ExtractionConfig {
            ocr: Some(OcrConfig::default()),
            ..Default::default()
        };
        for config in [ExtractionConfig::default(), explicit] {
            let retry = OrientationRetry::new(&config, OcrQualityThresholds::default());
            let mut reads = (OcrConfig::default(), OcrConfig::default());
            retry.capture_primary(&OcrConfig::default(), [&mut reads.0, &mut reads.1]);
            assert!(
                reads.0.read_runtime.keep_first_read && reads.1.read_runtime.keep_first_read,
                "ocr block: {}",
                config.ocr.is_some()
            );
        }
        assert!(!OcrConfig::default().read_runtime.keep_first_read);
    }

    #[tokio::test]
    async fn a_page_that_keeps_its_own_read_returns_without_the_copy_of_its_first_read() {
        let mut primary = inverted_primary();
        primary.ocr_first_read = Some(Box::new(inverted_primary()));
        let replies = vec![marked_recognition_read(), table_candidate()];
        let (result, _, _) = run_recognition_retry_with(primary, replies, Some(1)).await;
        assert_eq!(result.content, "zzq xkv", "the page keeps its own read");
        assert!(result.ocr_first_read.is_none());
    }

    #[tokio::test]
    async fn an_exhausted_attempt_budget_keeps_the_primary_without_a_half_turn_read() {
        let (result, rasters) =
            run_recognition_retry(vec![marked_recognition_read(), table_candidate()], Some(1)).await;
        assert_eq!(rasters.len(), 1);
        assert_eq!(result.content, "zzq xkv");
        assert!(
            !result
                .metadata
                .additional
                .contains_key(OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY)
        );
    }

    #[tokio::test]
    async fn a_rejected_half_turn_keeps_the_primary_and_no_marker() {
        let mut broken = table_candidate();
        std::sync::Arc::make_mut(&mut broken.tables[0]).cells[0][1] = "31,299".into();
        let (result, rasters) = run_recognition_retry(vec![marked_recognition_read(), broken], None).await;
        assert_eq!(rasters.len(), 2);
        assert_eq!(result.content, "zzq xkv");
        assert!(
            !result
                .metadata
                .additional
                .contains_key(OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY)
        );
    }

    #[tokio::test]
    async fn the_half_turn_read_uses_the_callers_segmentation_not_the_recognition_reads_psm() {
        let (result, rasters, configs) = run_recognition_retry_with(
            inverted_primary(),
            vec![marked_recognition_read(), table_candidate()],
            None,
        )
        .await;
        assert_eq!(rasters.len(), 2);
        assert_eq!(result.tables.len(), 1);
        assert_eq!(configs[0].tesseract_config.as_ref().and_then(|tess| tess.psm), Some(1));
        assert!(configs[0].read_runtime.page_down);
        assert!(!configs[1].read_runtime.page_down);
        assert_eq!(
            configs[1].tesseract_config.as_ref().and_then(|tess| tess.psm),
            None,
            "an upright page is read with the caller's PSM, not PSM 1 orientation detection"
        );
    }

    #[tokio::test]
    async fn a_primary_that_fails_the_word_checks_is_replaced_only_on_page_down_evidence() {
        let unchecked = || {
            let mut primary = inverted_primary();
            primary.metadata.additional.remove("word_count");
            primary
        };
        let (result, rasters, _) =
            run_recognition_retry_with(unchecked(), vec![marked_recognition_read(), table_candidate()], None).await;
        assert_eq!(rasters.len(), 2);
        assert_eq!(result.tables.len(), 1);
        let mut unmarked = marked_recognition_read();
        unmarked
            .metadata
            .additional
            .remove(OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY);
        let (result, rasters, _) =
            run_recognition_retry_with(unchecked(), vec![unmarked, table_candidate()], None).await;
        assert_eq!(rasters.len(), 1);
        assert_eq!(result.content, "zzq xkv");
    }

    #[tokio::test]
    async fn a_markdown_recognition_read_still_corroborates_the_half_turned_table() {
        let mut read = marked_recognition_read();
        read.content = "| Cash 100 | 31,290 |\n| --- | --- |\n| Rent 107 | 77,078 |\n| Fuel 114 | 71,433 |".into();
        let (result, _, _) = run_recognition_retry_with(inverted_primary(), vec![read, table_candidate()], None).await;
        assert_eq!(result.tables.len(), 1);
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn a_table_bearing_low_confidence_primary_takes_the_classifier_route() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        retry
            .cached_model_ready
            .set(true)
            .expect("model cache starts uninitialized");
        let mut primary = table_candidate();
        std::sync::Arc::make_mut(&mut primary.tables[0]).cells[0][0] = "garbled".into();
        primary.content = crate::table_to_markdown(&primary.tables[0]);
        primary.metadata.additional.insert("mean_text_conf".into(), 10.into());
        let candidate = table_candidate();
        let scripted = Arc::new(ScriptedBackend {
            kind: crate::plugins::OcrBackendType::Custom,
            replies: parking_lot::Mutex::new(vec![candidate.clone()].into()),
            rasters: Default::default(),
            configs: Default::default(),
        });
        let backend: Arc<dyn OcrBackend> = scripted.clone();
        let config = OcrConfig::default();
        let result = retry
            .after_implicit(
                &backend,
                Arc::new(png_with_one_red_corner()).into(),
                (&config, &config),
                primary,
                None,
                false,
            )
            .await
            .unwrap();
        assert_eq!(
            scripted.rasters.lock().len(),
            1,
            "the classifier read ran for the table primary"
        );
        assert!(matches!(
            scripted.configs.lock()[0].read_runtime.orientation_capture,
            Some(crate::ocr::tesseract_backend::orientation_evidence::Capture::TwoTableCandidate)
        ));
        assert_eq!(result.tables[0].cells, candidate.tables[0].cells);
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn a_table_bearing_confident_primary_is_not_reread() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), OcrQualityThresholds::default());
        retry.cached_model_ready.set(true).unwrap();
        let primary = table_candidate();
        let scripted = Arc::new(ScriptedBackend {
            kind: crate::plugins::OcrBackendType::Custom,
            replies: Default::default(),
            rasters: Default::default(),
            configs: Default::default(),
        });
        let backend: Arc<dyn OcrBackend> = scripted.clone();
        let config = OcrConfig::default();
        let result = retry
            .after_implicit(
                &backend,
                Arc::new(png_with_one_red_corner()).into(),
                (&config, &config),
                primary.clone(),
                None,
                false,
            )
            .await
            .unwrap();
        assert!(scripted.rasters.lock().is_empty());
        assert_eq!(result.content, primary.content);
    }

    /// Runs the retry of an extraction with an `ocr` block and a cached OSD model; reports the result and how many
    /// reads ran.
    #[cfg(auto_rotate)]
    async fn run_block_retry(primary: ExtractedDocument, recovery: RecognitionRecovery) -> (ExtractedDocument, usize) {
        let (result, configs) = run_block_retry_with(primary, recovery, vec![table_candidate()]).await;
        (result, configs.len())
    }

    /// As `run_block_retry`, with these replies; reports the configuration of each read that ran.
    #[cfg(auto_rotate)]
    async fn run_block_retry_with(
        primary: ExtractedDocument,
        recovery: RecognitionRecovery,
        replies: Vec<ExtractedDocument>,
    ) -> (ExtractedDocument, Vec<OcrConfig>) {
        let models = tempfile::tempdir().unwrap();
        for language in ["eng", "osd"] {
            std::fs::write(models.path().join(format!("{language}.traineddata")), b"fixture").unwrap();
        }
        let ocr = OcrConfig {
            tessdata_path: Some(models.path().into()),
            ..Default::default()
        };
        let config = ExtractionConfig {
            ocr: Some(ocr.clone()),
            ..Default::default()
        };
        let retry = OrientationRetry::new(&config, OcrQualityThresholds::default());
        retry.cached_model_ready.set(true).unwrap();
        let scripted = Arc::new(ScriptedBackend {
            kind: crate::plugins::OcrBackendType::Tesseract,
            replies: parking_lot::Mutex::new(replies.into()),
            rasters: Default::default(),
            configs: Default::default(),
        });
        let backend: Arc<dyn OcrBackend> = scripted.clone();
        let result = retry
            .after_ocr(
                &backend,
                Arc::new(png_with_one_red_corner()).into(),
                (&ocr, &ocr),
                Ok(primary),
                None,
                recovery,
            )
            .await
            .unwrap();
        let configs = std::mem::take(&mut *scripted.configs.lock());
        (result, configs)
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn a_poor_read_with_more_words_than_a_certificate_holds_takes_the_classifier_route() {
        let mut primary = inverted_primary();
        primary.content = "zzq ".repeat(1025);
        let (result, reads) = run_block_retry(primary, RecognitionRecovery::TableOrProse).await;
        assert_eq!(reads, 1, "the classifier read is the only read that can replace it");
        assert_eq!(
            result.tables.first().map(|table| table.cells.clone()),
            Some(table_candidate().tables[0].cells.clone())
        );
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn a_confident_read_with_more_words_than_a_certificate_holds_is_not_read_again() {
        let mut primary = inverted_primary();
        primary.content = "total ".repeat(1025);
        primary.metadata.additional.insert("mean_text_conf".into(), 95.into());
        let content = primary.content.clone();
        let (result, reads) = run_block_retry(primary, RecognitionRecovery::TableOrProse).await;
        assert_eq!(reads, 0);
        assert_eq!(result.content, content);
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn a_long_poor_read_of_a_prose_only_caller_is_not_read_again() {
        let mut primary = inverted_primary();
        primary.content = "zzq ".repeat(1025);
        let content = primary.content.clone();
        let (result, reads) = run_block_retry(primary, RecognitionRecovery::ProseOnly).await;
        assert_eq!(reads, 0, "a caller that wants prose only keeps its first read");
        assert_eq!(result.content, content);
        assert!(result.tables.is_empty());
    }

    /// Only a read at or under both limits gets the recognition read, which asks for `psm` 1. ~keep
    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn the_recognition_read_stops_right_above_the_word_and_the_byte_limit() {
        const WORDS: usize = 1024;
        const BYTES: usize = 512 * 1024;
        for (content, recognition_read) in [
            ("zzq ".repeat(WORDS), true),
            ("zzq ".repeat(WORDS + 1), false),
            ("z".repeat(BYTES), true),
            ("z".repeat(BYTES + 1), false),
        ] {
            let mut primary = inverted_primary();
            primary.content = content;
            let size = (primary.content.split_whitespace().count(), primary.content.len());
            let mut unproved = inverted_primary();
            unproved.content = "qzx zzq".into();
            let replies = vec![unproved, table_candidate()];
            let (_, configs) = run_block_retry_with(primary, RecognitionRecovery::TableOrProse, replies).await;
            let recognition_reads = configs
                .iter()
                .filter(|config| {
                    config
                        .tesseract_config
                        .as_ref()
                        .is_some_and(|tesseract| tesseract.psm == Some(1))
                })
                .count();
            assert_eq!(
                recognition_reads,
                usize::from(recognition_read),
                "words and bytes {size:?}"
            );
            assert_eq!(
                configs.len(),
                1 + recognition_reads,
                "the classifier read always runs: {size:?}"
            );
        }
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn a_long_poor_read_of_a_mixed_page_is_replaced_by_a_table_only() {
        let prose = || {
            let mut read = table_candidate();
            read.tables.clear();
            read.content = "The office pays the rent and the fuel for each month of the year".into();
            read
        };
        let poor = || {
            let mut primary = inverted_primary();
            primary.content = "zzq ".repeat(1025);
            primary
        };
        let mixed = RecognitionRecovery::MixedPage { allow_prose: true };
        let (result, configs) = run_block_retry_with(poor(), mixed, vec![prose()]).await;
        assert_eq!(configs.len(), 1);
        assert_eq!(
            result.content,
            poor().content,
            "a turned read with no table does not replace a mixed page"
        );
        let (result, _) = run_block_retry_with(poor(), mixed, vec![table_candidate()]).await;
        assert_eq!(result.tables.len(), 1);
        let (result, _) = run_block_retry_with(poor(), RecognitionRecovery::TableOrProse, vec![prose()]).await;
        assert_eq!(
            result.content,
            prose().content,
            "the same read replaces a whole scanned page"
        );
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn a_long_poor_read_that_holds_a_link_is_not_read_again() {
        let mut primary = inverted_primary();
        primary.content = "zzq ".repeat(1025);
        primary.uris = vec![crate::types::ExtractedUri {
            url: "https://example.com".into(),
            label: None,
            page: None,
            kind: crate::types::uri::UriKind::Hyperlink,
        }];
        let content = primary.content.clone();
        let (result, reads) = run_block_retry(primary, RecognitionRecovery::TableOrProse).await;
        assert_eq!(reads, 0, "a text-only read would drop the link");
        assert_eq!(result.content, content);
        assert!(!result.uris.is_empty());
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn an_unproved_osd_read_falls_back_to_the_classifier_route() {
        let models = tempfile::tempdir().unwrap();
        for language in ["eng", "osd"] {
            std::fs::write(models.path().join(format!("{language}.traineddata")), b"fixture").unwrap();
        }
        let ocr = OcrConfig {
            tessdata_path: Some(models.path().into()),
            ..Default::default()
        };
        let config = ExtractionConfig {
            ocr: Some(ocr.clone()),
            ..Default::default()
        };
        let retry = OrientationRetry::new(&config, OcrQualityThresholds::default());
        retry.cached_model_ready.set(true).unwrap();
        let mut unproved = inverted_primary();
        unproved.content = "qzx zzq".into();
        let candidate = table_candidate();
        let scripted = Arc::new(ScriptedBackend {
            kind: crate::plugins::OcrBackendType::Tesseract,
            replies: parking_lot::Mutex::new(vec![unproved, candidate.clone()].into()),
            rasters: Default::default(),
            configs: Default::default(),
        });
        let backend: Arc<dyn OcrBackend> = scripted.clone();
        let result = retry
            .after_ocr(
                &backend,
                Arc::new(png_with_one_red_corner()).into(),
                (&ocr, &ocr),
                Ok(inverted_primary()),
                None,
                RecognitionRecovery::TableOrProse,
            )
            .await
            .unwrap();
        assert_eq!(
            scripted.rasters.lock().len(),
            2,
            "the OSD read and the classifier read both ran"
        );
        assert_eq!(result.tables[0].cells, candidate.tables[0].cells);
    }

    #[tokio::test]
    #[cfg(auto_rotate)]
    async fn a_table_bearing_primary_without_osd_takes_the_classifier_route() {
        let models = tempfile::tempdir().unwrap();
        std::fs::write(models.path().join("eng.traineddata"), b"fixture").unwrap();
        let ocr = OcrConfig {
            tessdata_path: Some(models.path().into()),
            ..Default::default()
        };
        let config = ExtractionConfig {
            ocr: Some(ocr.clone()),
            ..Default::default()
        };
        let retry = OrientationRetry::new(&config, OcrQualityThresholds::default());
        retry.cached_model_ready.set(true).unwrap();
        let mut primary = table_candidate();
        std::sync::Arc::make_mut(&mut primary.tables[0]).cells[0][0] = "garbled".into();
        primary.content = crate::table_to_markdown(&primary.tables[0]);
        primary.metadata.additional.insert("mean_text_conf".into(), 10.into());
        let candidate = table_candidate();
        let scripted = Arc::new(ScriptedBackend {
            kind: crate::plugins::OcrBackendType::Tesseract,
            replies: parking_lot::Mutex::new(vec![candidate.clone()].into()),
            rasters: Default::default(),
            configs: Default::default(),
        });
        let backend: Arc<dyn OcrBackend> = scripted.clone();
        let result = retry
            .after_ocr(
                &backend,
                Arc::new(png_with_one_red_corner()).into(),
                (&ocr, &ocr),
                Ok(primary),
                None,
                RecognitionRecovery::TableOrProse,
            )
            .await
            .unwrap();
        assert_eq!(scripted.rasters.lock().len(), 1);
        assert_eq!(result.tables[0].cells, candidate.tables[0].cells);
    }

    #[test]
    fn half_turn_budgets_the_encoded_input_and_the_png_it_writes() {
        let mut noise = image::RgbImage::new(64, 64);
        for (index, pixel) in noise.pixels_mut().enumerate() {
            let value = u8::try_from(index.wrapping_mul(2_654_435_761) >> 24 & 0xff).unwrap();
            *pixel = image::Rgb([value, value.wrapping_mul(7), value.wrapping_mul(13)]);
        }
        let mut raster = Vec::new();
        noise
            .write_to(&mut std::io::Cursor::new(&mut raster), image::ImageFormat::Png)
            .unwrap();
        let limits_at = |max_content_size| SecurityLimits {
            max_content_size,
            ..Default::default()
        };
        let decode_only = |size: usize| {
            crate::extraction::image_decode::decode_standard_rgb8_with_security_limits(&raster, &limits_at(size))
                .is_ok()
        };
        let (mut low, mut high) = (1usize, 10 * raster.len());
        while low < high {
            let middle = (low + high) / 2;
            if decode_only(middle) {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        assert!(half_turn(&raster, &limits_at(low + raster.len())).is_some());
        assert!(
            half_turn(&raster, &limits_at(low)).is_none(),
            "the held input raster counts against the budget"
        );
        assert!(encode_png_within(&noise, usize::MAX).is_some());
        assert!(
            encode_png_within(&noise, 16).is_none(),
            "an encode above the limit is refused"
        );
    }
}
