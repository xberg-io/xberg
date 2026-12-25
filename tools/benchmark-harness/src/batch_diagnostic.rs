//! Fast in-process diagnostic for Xberg batch scheduling.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::Serialize;
use xberg::core::config::ConcurrencyConfig;
use xberg::{ExtractedDocument, ExtractionConfig};

use crate::{Error, Result, extract_xberg_file, extract_xberg_files};

/// Inputs and iteration controls for a batch diagnostic run.
#[derive(Debug, Clone)]
pub struct BatchDiagnosticConfig {
    pub inputs: Vec<PathBuf>,
    pub batch_size: usize,
    pub warmup_iterations: usize,
    pub iterations: usize,
    pub extraction_config_json: Option<String>,
    pub max_threads: Option<usize>,
    pub max_concurrent_extractions: Option<usize>,
}

/// Compact measurements suitable for terminal output or JSON automation.
#[derive(Debug, Clone, Serialize)]
pub struct BatchDiagnosticReport {
    pub batch_size: usize,
    pub iterations: usize,
    pub sequential_median_ms: f64,
    pub batch_median_ms: f64,
    pub speedup: f64,
    pub sequential_documents_per_second: f64,
    pub batch_documents_per_second: f64,
    pub outputs_match: bool,
    pub sequential_samples_ms: Vec<f64>,
    pub batch_samples_ms: Vec<f64>,
}

/// One extraction lane for isolated throughput and process-RSS measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchDiagnosticLane {
    Sequential,
    Batch,
}

/// Measurements from one isolated extraction lane.
#[derive(Debug, Clone, Serialize)]
pub struct BatchLaneDiagnosticReport {
    pub lane: &'static str,
    pub batch_size: usize,
    pub iterations: usize,
    pub median_ms: f64,
    pub documents_per_second: f64,
    pub samples_ms: Vec<f64>,
}

/// Compare warmed sequential extraction with the public native batch API. Sizes the process as
/// [`configure_process_runtime`] does.
pub async fn run_batch_diagnostic(config: &BatchDiagnosticConfig) -> Result<BatchDiagnosticReport> {
    validate_config(config)?;
    configure_process_runtime(config)?;
    let inputs = expanded_inputs(config);
    let (extraction_config, _) = resolve_extraction_config(config)?;

    for _ in 0..config.warmup_iterations {
        let sequential = extract_sequential(&inputs, &extraction_config).await?;
        let batch = extract_batch(&inputs, &extraction_config).await?;
        ensure_equivalent(&inputs, &sequential, &batch)?;
    }

    let mut sequential_samples = Vec::with_capacity(config.iterations);
    let mut batch_samples = Vec::with_capacity(config.iterations);
    for iteration in 0..config.iterations {
        let (sequential, sequential_elapsed, batch, batch_elapsed) = if iteration % 2 == 0 {
            precondition_sequential(&inputs, &extraction_config).await?;
            let (sequential, sequential_elapsed) = timed_sequential(&inputs, &extraction_config).await?;
            precondition_batch(&inputs, &extraction_config).await?;
            let (batch, batch_elapsed) = timed_batch(&inputs, &extraction_config).await?;
            (sequential, sequential_elapsed, batch, batch_elapsed)
        } else {
            precondition_batch(&inputs, &extraction_config).await?;
            let (batch, batch_elapsed) = timed_batch(&inputs, &extraction_config).await?;
            precondition_sequential(&inputs, &extraction_config).await?;
            let (sequential, sequential_elapsed) = timed_sequential(&inputs, &extraction_config).await?;
            (sequential, sequential_elapsed, batch, batch_elapsed)
        };
        ensure_equivalent(&inputs, &sequential, &batch)?;
        sequential_samples.push(duration_ms(sequential_elapsed));
        batch_samples.push(duration_ms(batch_elapsed));
    }

    let sequential_median_ms = median(&sequential_samples);
    let batch_median_ms = median(&batch_samples);
    let batch_size = inputs.len();
    Ok(BatchDiagnosticReport {
        batch_size,
        iterations: config.iterations,
        sequential_median_ms,
        batch_median_ms,
        speedup: sequential_median_ms / batch_median_ms,
        sequential_documents_per_second: documents_per_second(batch_size, sequential_median_ms),
        batch_documents_per_second: documents_per_second(batch_size, batch_median_ms),
        outputs_match: true,
        sequential_samples_ms: sequential_samples,
        batch_samples_ms: batch_samples,
    })
}

/// Measure one warmed lane without constructing or retaining the other lane's resources. Sizes the
/// process as [`configure_process_runtime`] does.
pub async fn run_batch_lane_diagnostic(
    config: &BatchDiagnosticConfig,
    lane: BatchDiagnosticLane,
) -> Result<BatchLaneDiagnosticReport> {
    validate_config(config)?;
    configure_process_runtime(config)?;
    let inputs = expanded_inputs(config);
    let (extraction_config, _) = resolve_extraction_config(config)?;

    for _ in 0..config.warmup_iterations {
        let documents = extract_lane(&inputs, &extraction_config, lane).await?;
        validate_lane_output(&inputs, &documents, lane)?;
    }

    let mut samples = Vec::with_capacity(config.iterations);
    for _ in 0..config.iterations {
        let preconditioned = extract_lane(&inputs, &extraction_config, lane).await?;
        validate_lane_output(&inputs, &preconditioned, lane)?;
        drop(preconditioned);
        let started = Instant::now();
        let documents = extract_lane(&inputs, &extraction_config, lane).await?;
        let elapsed = started.elapsed();
        validate_lane_output(&inputs, &documents, lane)?;
        samples.push(duration_ms(elapsed));
    }

    let median_ms = median(&samples);
    Ok(BatchLaneDiagnosticReport {
        lane: match lane {
            BatchDiagnosticLane::Sequential => "sequential",
            BatchDiagnosticLane::Batch => "batch",
        },
        batch_size: inputs.len(),
        iterations: config.iterations,
        median_ms,
        documents_per_second: documents_per_second(inputs.len(), median_ms),
        samples_ms: samples,
    })
}

pub(crate) fn validate_config(config: &BatchDiagnosticConfig) -> Result<()> {
    if config.inputs.is_empty() {
        return Err(Error::Config("at least one input is required".into()));
    }
    if config.batch_size == 0 || config.iterations == 0 {
        return Err(Error::Config(
            "batch size and iterations must be greater than zero".into(),
        ));
    }
    if config.max_threads == Some(0) || config.max_concurrent_extractions == Some(0) {
        return Err(Error::Config(
            "maximum threads and concurrent extractions must be greater than zero".into(),
        ));
    }
    if config.batch_size < config.inputs.len() {
        return Err(Error::Config(format!(
            "batch size {} is smaller than the {} explicit inputs",
            config.batch_size,
            config.inputs.len()
        )));
    }
    if let Some(path) = config.inputs.iter().find(|path| !path.is_file()) {
        return Err(Error::DocumentNotFound(path.clone()));
    }
    Ok(())
}

/// Size the process from `--max-threads` and the `concurrency` section of `--config-json`, as the
/// diagnostic binaries do before their first extraction. Nothing is configured when neither names
/// a limit.
pub fn configure_process_runtime(config: &BatchDiagnosticConfig) -> Result<()> {
    let (_, runtime) = resolve_extraction_config(config)?;
    if runtime != ConcurrencyConfig::default() {
        xberg::configure_runtime(&runtime).map_err(|error| Error::Config(error.to_string()))?;
    }
    Ok(())
}

pub(crate) fn resolve_extraction_config(
    config: &BatchDiagnosticConfig,
) -> Result<(ExtractionConfig, ConcurrencyConfig)> {
    let (mut extraction_config, mut runtime) = match config.extraction_config_json.as_deref() {
        Some(raw) => parse_extraction_config_json(raw)?,
        None => Default::default(),
    };

    extraction_config.use_cache = false;
    refresh_explicit_tesseract_caches(&mut extraction_config);
    if let Some(max_concurrent_extractions) = config.max_concurrent_extractions {
        extraction_config.max_concurrent_extractions = Some(max_concurrent_extractions);
    }
    if let Some(max_threads) = config.max_threads {
        runtime.max_threads = Some(max_threads);
    }
    if extraction_config.max_concurrent_extractions == Some(0) || runtime.max_threads == Some(0) {
        return Err(Error::Config(
            "configured maximum threads and concurrent extractions must be greater than zero".into(),
        ));
    }
    Ok((extraction_config, runtime))
}

/// Keeps an explicit `tesseract_config` (a preset the caller wrote) consistent with the disabled
/// cache. Nothing is materialized for implicit OCR: in xberg the mere presence of
/// `ocr.tesseract_config` or `ocr.backend_options` switches off default-route OCR stages, and the
/// request-level `use_cache: false` set above already disables the OCR result cache for the whole
/// request, implicit image, scanned-page and inline-image OCR included. ~keep
fn refresh_explicit_tesseract_caches(config: &mut ExtractionConfig) {
    let Some(ocr) = config.ocr.as_mut() else {
        return;
    };
    if let Some(tesseract) = ocr.tesseract_config.as_mut() {
        tesseract.use_cache = false;
    }
    if let Some(pipeline) = ocr.pipeline.as_mut() {
        for tesseract in pipeline
            .stages
            .iter_mut()
            .filter_map(|stage| stage.tesseract_config.as_mut())
        {
            tesseract.use_cache = false;
        }
    }
}

fn parse_extraction_config_json(raw: &str) -> Result<(ExtractionConfig, ConcurrencyConfig)> {
    let mut value: serde_json::Value =
        serde_json::from_str(raw).map_err(|error| Error::Config(format!("invalid --config-json JSON: {error}")))?;
    let Some(object) = value.as_object_mut() else {
        return Err(Error::Config(
            "invalid --config-json extraction configuration: expected a JSON object".into(),
        ));
    };
    let invalid =
        |error: serde_json::Error| Error::Config(format!("invalid --config-json extraction configuration: {error}"));
    let runtime: Option<ConcurrencyConfig> = match object.remove("concurrency") {
        Some(section) => serde_json::from_value(section).map_err(invalid)?,
        None => None,
    };
    let mut ignored = Vec::new();
    let extraction = serde_ignored::deserialize(value, |path| ignored.push(path.to_string())).map_err(invalid)?;
    if ignored.is_empty() {
        Ok((extraction, runtime.unwrap_or_default()))
    } else {
        Err(Error::Config(format!(
            "invalid --config-json extraction configuration: unknown field(s): {}",
            ignored.join(", ")
        )))
    }
}

pub(crate) fn expanded_inputs(config: &BatchDiagnosticConfig) -> Vec<PathBuf> {
    config.inputs.iter().cycle().take(config.batch_size).cloned().collect()
}

async fn precondition_sequential(inputs: &[PathBuf], config: &ExtractionConfig) -> Result<()> {
    extract_sequential(inputs, config).await.map(drop)
}

async fn precondition_batch(inputs: &[PathBuf], config: &ExtractionConfig) -> Result<()> {
    extract_batch(inputs, config).await.map(drop)
}

async fn extract_lane(
    inputs: &[PathBuf],
    config: &ExtractionConfig,
    lane: BatchDiagnosticLane,
) -> Result<Vec<ExtractedDocument>> {
    match lane {
        BatchDiagnosticLane::Sequential => extract_sequential(inputs, config).await,
        BatchDiagnosticLane::Batch => extract_batch(inputs, config).await,
    }
}

fn validate_lane_output(inputs: &[PathBuf], documents: &[ExtractedDocument], lane: BatchDiagnosticLane) -> Result<()> {
    if lane == BatchDiagnosticLane::Batch {
        return validate_batch_mapping(inputs, documents);
    }
    if inputs.len() != documents.len() {
        return Err(Error::Benchmark(format!(
            "sequential returned {} documents for {} inputs",
            documents.len(),
            inputs.len()
        )));
    }
    Ok(())
}

async fn timed_sequential(inputs: &[PathBuf], config: &ExtractionConfig) -> Result<(Vec<ExtractedDocument>, Duration)> {
    let started = Instant::now();
    let documents = extract_sequential(inputs, config).await?;
    Ok((documents, started.elapsed()))
}

async fn timed_batch(inputs: &[PathBuf], config: &ExtractionConfig) -> Result<(Vec<ExtractedDocument>, Duration)> {
    let started = Instant::now();
    let documents = extract_batch(inputs, config).await?;
    Ok((documents, started.elapsed()))
}

async fn extract_sequential(inputs: &[PathBuf], config: &ExtractionConfig) -> Result<Vec<ExtractedDocument>> {
    let mut documents = Vec::with_capacity(inputs.len());
    for path in inputs {
        documents.push(extract_xberg_file(path, config).await.map_err(extraction_error)?);
    }
    Ok(documents)
}

async fn extract_batch(inputs: &[PathBuf], config: &ExtractionConfig) -> Result<Vec<ExtractedDocument>> {
    extract_xberg_files(inputs, config).await.map_err(extraction_error)
}

fn extraction_error(error: xberg::XbergError) -> Error {
    Error::Benchmark(format!("Xberg extraction failed: {error}"))
}

fn ensure_equivalent(inputs: &[PathBuf], sequential: &[ExtractedDocument], batch: &[ExtractedDocument]) -> Result<()> {
    validate_batch_mapping(inputs, batch)?;
    if sequential.len() != batch.len() {
        return Err(Error::Benchmark(format!(
            "sequential returned {} documents but batch returned {}",
            sequential.len(),
            batch.len()
        )));
    }
    for (index, (sequential, batch)) in sequential.iter().zip(batch).enumerate() {
        if normalized_document(sequential)? != normalized_document(batch)? {
            return Err(Error::Benchmark(format!(
                "sequential and batch payloads differ at input index {index} ({})",
                inputs[index].display()
            )));
        }
    }
    Ok(())
}

pub(crate) fn validate_batch_mapping(inputs: &[PathBuf], batch: &[ExtractedDocument]) -> Result<()> {
    if inputs.len() != batch.len() {
        return Err(Error::Benchmark(format!(
            "batch returned {} documents for {} inputs",
            batch.len(),
            inputs.len()
        )));
    }
    for (expected_index, (input, document)) in inputs.iter().zip(batch).enumerate() {
        let actual_index = document.metadata.source.as_ref().map(|source| source.index);
        if actual_index != Some(expected_index as u64) {
            return Err(Error::Benchmark(format!(
                "batch result at position {expected_index} has source_index {actual_index:?}"
            )));
        }
        let expected_source = input.to_string_lossy();
        let actual_source = document.metadata.source.as_ref().map(|source| source.uri.as_str());
        if actual_source != Some(expected_source.as_ref()) {
            return Err(Error::Benchmark(format!(
                "batch result at position {expected_index} has source_uri {actual_source:?}, expected {expected_source}"
            )));
        }
    }
    Ok(())
}

fn normalized_document(document: &ExtractedDocument) -> Result<serde_json::Value> {
    let mut value = serde_json::to_value(document)?;
    let metadata = value
        .get_mut("metadata")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or_else(|| Error::Benchmark("serialized extraction result has no metadata object".into()))?;

    metadata.remove("extraction_duration_ms");
    if let Some(source) = metadata.get_mut("source").and_then(serde_json::Value::as_object_mut) {
        source.remove("index");
    }
    Ok(value)
}

fn duration_ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

fn documents_per_second(batch_size: usize, duration_ms: f64) -> f64 {
    batch_size as f64 * 1_000.0 / duration_ms
}

fn median(samples: &[f64]) -> f64 {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let middle = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        (sorted[middle - 1] + sorted[middle]) / 2.0
    } else {
        sorted[middle]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;

    const IN_PROCESS_EXTRACTION_TEST_STACK_BYTES: usize = 4 * 1024 * 1024;

    fn run_in_process_extraction_test(test: impl Future<Output = ()> + Send + 'static) {
        // Full extraction futures overflow libtest's 2 MiB worker stack in debug builds; the benchmark CLI runs on
        // the process main thread with a larger stack, so keep this accommodation at the test boundary. ~keep
        let handle = std::thread::Builder::new()
            .name("batch-diagnostic-extraction-test".to_string())
            .stack_size(IN_PROCESS_EXTRACTION_TEST_STACK_BYTES)
            .spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(test);
            })
            .unwrap();
        handle.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    }

    #[test]
    fn expanded_inputs_cycles_deterministically() {
        let config = BatchDiagnosticConfig {
            inputs: vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")],
            batch_size: 5,
            warmup_iterations: 0,
            iterations: 1,
            extraction_config_json: None,
            max_threads: None,
            max_concurrent_extractions: None,
        };
        assert_eq!(
            expanded_inputs(&config),
            ["a.txt", "b.txt", "a.txt", "b.txt", "a.txt"].map(PathBuf::from)
        );
    }

    #[test]
    fn median_handles_even_and_odd_samples() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&[4.0, 1.0, 3.0, 2.0]), 2.5);
    }

    #[test]
    fn validation_rejects_batch_size_smaller_than_explicit_inputs() {
        let config = BatchDiagnosticConfig {
            inputs: vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")],
            batch_size: 1,
            warmup_iterations: 0,
            iterations: 1,
            extraction_config_json: None,
            max_threads: None,
            max_concurrent_extractions: None,
        };
        assert!(matches!(
            validate_config(&config),
            Err(Error::Config(message)) if message.contains("explicit inputs")
        ));
    }

    fn annotated_document(content: &str, source_index: u64, source_uri: &str) -> ExtractedDocument {
        let mut document = ExtractedDocument::default();
        document.content = content.into();
        document.metadata.source = Some(xberg::SourceInfo {
            index: source_index,
            uri: source_uri.into(),
            ..Default::default()
        });
        document
    }

    #[test]
    fn batch_mapping_rejects_out_of_order_results() {
        let inputs = vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")];
        let batch = vec![annotated_document("b", 1, "b.txt"), annotated_document("a", 0, "a.txt")];
        assert!(matches!(
            validate_batch_mapping(&inputs, &batch),
            Err(Error::Benchmark(message)) if message.contains("position 0")
        ));
    }

    #[test]
    fn isolated_lane_validation_checks_count_and_batch_mapping() {
        let inputs = vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")];
        let reversed = vec![annotated_document("b", 1, "b.txt"), annotated_document("a", 0, "a.txt")];

        assert!(validate_lane_output(&inputs, &reversed, BatchDiagnosticLane::Batch).is_err());
        assert!(validate_lane_output(&inputs, &reversed[..1], BatchDiagnosticLane::Sequential).is_err());
    }

    #[test]
    fn measured_mismatch_is_an_error_even_without_warmup() {
        let inputs = vec![PathBuf::from("a.txt")];
        let sequential = vec![annotated_document("expected", 0, "a.txt")];
        let batch = vec![annotated_document("different", 0, "a.txt")];
        assert!(matches!(
            ensure_equivalent(&inputs, &sequential, &batch),
            Err(Error::Benchmark(message)) if message.contains("payloads differ")
        ));
    }

    fn diagnostic_config(extraction_config_json: Option<&str>) -> BatchDiagnosticConfig {
        BatchDiagnosticConfig {
            inputs: vec![fixture_path("pdf/tiny.pdf")],
            batch_size: 1,
            warmup_iterations: 0,
            iterations: 1,
            extraction_config_json: extraction_config_json.map(str::to_owned),
            max_threads: None,
            max_concurrent_extractions: None,
        }
    }

    fn fixture_path(relative: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../test_documents")
            .join(relative)
    }

    #[test]
    fn config_json_enables_heuristic_markdown() {
        let config = diagnostic_config(Some(r#"{"output_format":"markdown","disable_ocr":true}"#));
        let (extraction, _) = resolve_extraction_config(&config).unwrap();

        assert_eq!(extraction.output_format, xberg::OutputFormat::Markdown);
        assert!(extraction.ocr_mode.is_disabled());
        assert!(!extraction.use_cache);
    }

    #[test]
    fn default_diagnostic_preserves_absent_ocr_config() {
        let (extraction, _) = resolve_extraction_config(&diagnostic_config(None)).unwrap();

        assert!(extraction.ocr.is_none());
    }

    #[test]
    fn diagnostic_accepts_implicit_ocr_without_materializing_ocr_fields() {
        for raw in [
            None,
            Some(r#"{"ocr_strategy":{"mode":"scanned_pages","min_confidence":0.5}}"#),
            Some(r#"{"pdf_options":{"ocr_inline_images":true}}"#),
        ] {
            let mut config = diagnostic_config(raw);
            config.inputs = vec![fixture_path("images/ocr_image.jpg")];
            let (extraction, _) = resolve_extraction_config(&config).unwrap();

            assert!(
                !extraction.use_cache,
                "request-level use_cache=false keeps implicit OCR cold"
            );
            assert!(
                extraction.ocr.is_none(),
                "implicit OCR must stay on xberg's default route"
            );
        }
    }

    #[test]
    fn config_json_enables_layout_markdown() {
        let config = diagnostic_config(Some(
            r#"{"output_format":"markdown","disable_ocr":true,"layout":{},"use_layout_for_markdown":true}"#,
        ));
        let (extraction, _) = resolve_extraction_config(&config).unwrap();

        assert!(extraction.layout.is_some());
        assert!(extraction.use_layout_for_markdown);
    }

    #[test]
    fn config_json_enables_forced_tesseract_ocr_without_materializing_tesseract_config() {
        let config = diagnostic_config(Some(
            r#"{"output_format":"markdown","ocr":{"enabled":true,"backend":"tesseract","language":["eng"]},"force_ocr":true}"#,
        ));
        let (extraction, _) = resolve_extraction_config(&config).unwrap();

        assert!(extraction.ocr_mode.forces_all());
        assert!(!extraction.use_cache);
        let ocr = extraction.ocr.unwrap();
        assert_eq!(ocr.backend, "tesseract");
        assert!(
            ocr.tesseract_config.is_none() && ocr.backend_options.is_none(),
            "either field would switch xberg off its default OCR route"
        );
    }

    #[test]
    fn diagnostic_overrides_explicit_tesseract_cache() {
        let config = diagnostic_config(Some(
            r#"{"ocr":{"backend":"tesseract","tesseract_config":{"use_cache":true,"psm":6}},"force_ocr":true}"#,
        ));
        let (extraction, _) = resolve_extraction_config(&config).unwrap();

        let tesseract = extraction.ocr.unwrap().tesseract_config.unwrap();
        assert!(!tesseract.use_cache);
        assert_eq!(
            tesseract.psm,
            Some(6),
            "disabling the cache must not touch an explicit PSM"
        );
    }

    #[test]
    fn diagnostic_refreshes_explicit_stage_caches_and_leaves_implicit_stages_alone() {
        let config = diagnostic_config(Some(
            r#"{"ocr":{"pipeline":{"stages":[{"backend":"tesseract","priority":100,"language":["jpn_vert"]},{"backend":"tesseract","priority":50,"tesseract_config":{"use_cache":true,"psm":6}}]}}}"#,
        ));
        let (extraction, _) = resolve_extraction_config(&config).unwrap();
        assert!(!extraction.use_cache);
        let stages = extraction.ocr.unwrap().pipeline.unwrap().stages;

        assert!(
            stages[0].tesseract_config.is_none(),
            "an implicit stage keeps xberg's automatic PSM and default route"
        );
        let explicit = stages[1].tesseract_config.as_ref().unwrap();
        assert!(!explicit.use_cache);
        assert_eq!(
            explicit.psm,
            Some(6),
            "disabling the cache must not touch an explicit PSM"
        );
    }

    #[test]
    fn diagnostic_settings_override_json_cache_and_concurrency() {
        let mut config = diagnostic_config(Some(
            r#"{"use_cache":true,"max_concurrent_extractions":9,"concurrency":{"max_threads":7}}"#,
        ));
        config.max_threads = Some(2);
        config.max_concurrent_extractions = Some(3);
        let (extraction, runtime) = resolve_extraction_config(&config).unwrap();

        assert!(!extraction.use_cache);
        assert_eq!(extraction.max_concurrent_extractions, Some(3));
        assert_eq!(runtime.max_threads, Some(2));
    }

    #[test]
    fn config_json_rejects_non_objects_and_unknown_fields() {
        for raw in [
            "[]",
            r#"{"unknown_diagnostic_field":true}"#,
            r#"{"concurrency":{"max_thr\u0065ds":4}}"#,
            r#"{"ocr":{"backend":"tesseract","lang\u0061uge":["eng"]}}"#,
        ] {
            let error = resolve_extraction_config(&diagnostic_config(Some(raw))).unwrap_err();
            assert!(matches!(
                error,
                Error::Config(message) if message.contains("--config-json")
            ));
        }
    }

    #[test]
    fn config_json_rejects_zero_concurrency_limits() {
        for raw in [
            r#"{"max_concurrent_extractions":0}"#,
            r#"{"concurrency":{"max_threads":0}}"#,
        ] {
            assert!(matches!(
                resolve_extraction_config(&diagnostic_config(Some(raw))),
                Err(Error::Config(message)) if message.contains("greater than zero")
            ));
        }
    }

    #[test]
    fn diagnostic_uses_equivalent_public_extraction_paths() {
        run_in_process_extraction_test(async {
            let dir = tempfile::tempdir().unwrap();
            let input = dir.path().join("input.txt");
            std::fs::write(&input, "fast deterministic batch diagnostic").unwrap();
            let report = run_batch_diagnostic(&BatchDiagnosticConfig {
                inputs: vec![input],
                batch_size: 2,
                warmup_iterations: 1,
                iterations: 1,
                extraction_config_json: None,
                max_threads: None,
                max_concurrent_extractions: Some(2),
            })
            .await
            .unwrap();

            assert_eq!(report.batch_size, 2);
            assert!(report.outputs_match);
            assert!(report.sequential_median_ms > 0.0);
            assert!(report.batch_median_ms > 0.0);
        });
    }

    #[test]
    fn isolated_lane_reports_only_requested_path() {
        run_in_process_extraction_test(async {
            let dir = tempfile::tempdir().unwrap();
            let input = dir.path().join("input.txt");
            std::fs::write(&input, "isolated batch diagnostic").unwrap();
            let config = BatchDiagnosticConfig {
                inputs: vec![input],
                batch_size: 2,
                warmup_iterations: 0,
                iterations: 2,
                extraction_config_json: None,
                max_threads: None,
                max_concurrent_extractions: Some(2),
            };

            for (lane, expected_name) in [
                (BatchDiagnosticLane::Sequential, "sequential"),
                (BatchDiagnosticLane::Batch, "batch"),
            ] {
                let report = run_batch_lane_diagnostic(&config, lane).await.unwrap();
                assert_eq!(report.lane, expected_name);
                assert_eq!(report.batch_size, 2);
                assert_eq!(report.samples_ms.len(), 2);
                assert!(report.median_ms > 0.0);
                assert!(report.documents_per_second > 0.0);
            }
        });
    }
}
