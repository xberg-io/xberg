//! Reproducibility metadata for benchmark runs.

use std::collections::{BTreeMap, HashMap};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::adapter::{ExecutableBuildIdentity, FrameworkAdapter, OcrLanguagePolicy};
use crate::config::{BenchmarkConfig, BenchmarkMode};
use crate::fixture::FixtureManager;
use crate::types::{BatchCapability, BatchEntryPoint, OutputFormat};
use crate::{CohortManifest, Error, Result};

mod tessdata;

pub use tessdata::{TessdataPackProvenance, TessdataProvenance, TessdataRequestProvenance};

const PROVENANCE_SCHEMA_VERSION: u32 = 3;

/// A path-free executable identity.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExecutableProvenance {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
    /// Digest of command arguments and any argument that resolves to a file.
    pub invocation_blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
}

impl ExecutableProvenance {
    pub fn from_command(command: &Path) -> Self {
        Self::from_invocation(command, &[])
    }

    pub fn from_invocation(command: &Path, args: &[String]) -> Self {
        let resolved_command = command
            .is_file()
            .then(|| command.to_path_buf())
            .or_else(|| which::which(command).ok());
        let mut invocation = blake3::Hasher::new();
        for arg in args {
            let argument_path = Path::new(arg);
            if argument_path.is_file() {
                invocation.update(b"file:");
                if let Some(name) = argument_path.file_name() {
                    invocation.update(name.to_string_lossy().as_bytes());
                }
                if let Ok(digest) = hash_file(argument_path) {
                    invocation.update(digest.as_bytes());
                }
            } else {
                invocation.update(&(arg.len() as u64).to_le_bytes());
                invocation.update(arg.as_bytes());
            }
        }
        Self {
            name: command
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("unknown")
                .to_string(),
            blake3: resolved_command.as_deref().map(hash_file).transpose().ok().flatten(),
            invocation_blake3: invocation.finalize().to_hex().to_string(),
            build_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelProvenance {
    pub framework: String,
    /// Stable model identifier, preferably `repository@revision#digest`.
    pub identifier: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepositoryProvenance {
    pub commit: Option<String>,
    pub dirty: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FixtureProvenance {
    pub fixture: String,
    pub fixture_blake3: String,
    pub document_blake3: String,
    pub document_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorpusProvenance {
    pub cohort: Option<String>,
    pub cohort_manifest_blake3: Option<String>,
    pub ordered_fixtures: Vec<FixtureProvenance>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameworkProvenance {
    pub name: String,
    /// Process lifecycle represented by this framework's measured invocations. ~keep
    #[serde(default = "crate::types::unknown_timing_regime")]
    pub timing_regime: crate::types::TimingRegime,
    /// Process boundary represented by resource measurements. ~keep
    #[serde(default = "crate::types::unknown_resource_measurement_scope")]
    pub resource_measurement_scope: crate::types::ResourceMeasurementScope,
    pub version: String,
    pub executable: Option<ExecutableProvenance>,
    pub models: Vec<String>,
    pub batch_capability: Option<BatchCapability>,
    pub requested_workers: Option<usize>,
    pub effective_workers: Option<usize>,
    /// Explicit or effective configured thread budget for Xberg runs.
    ///
    /// This is distinct from the document concurrency cap in
    /// [`Self::requested_workers`] and is unavailable for other frameworks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_thread_budget: Option<usize>,
    /// Non-default Tesseract model set of an Xberg run; absent for `fast` and other frameworks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tessdata_model: Option<xberg::TessdataModel>,
    /// Environment the harness injected into this framework's xberg processes to run them as
    /// xberg's shipped launchers do (`MallocMaxMagazines` on macOS). Absent when nothing was
    /// injected: other frameworks, Linux and Windows, a value the user already set, and
    /// in-process rows, which start no process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xberg_env: Option<BTreeMap<String, String>>,
    pub worker_semantics: String,
    pub effective_warmup_iterations: usize,
    /// Per-invocation deadline the harness applied to this framework. A comparison is only valid
    /// when it equals [`TimingProvenance::timeout_ms`] for every framework.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_timeout_ms: Option<u128>,
    pub eligible_documents: usize,
    pub batch_partitions: Option<usize>,
    #[serde(default)]
    pub ocr_language_policy: OcrLanguagePolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimingProvenance {
    pub mode: BenchmarkMode,
    pub warmup_iterations: usize,
    pub benchmark_iterations: usize,
    pub timeout_ms: u128,
    pub output_format: OutputFormat,
}

/// Per-framework success-rate accounting captured after benchmark execution.
///
/// Recorded for every framework that produced results, not only the ones that
/// fell below [`CoverageGateProvenance::min_success_rate`], so a reader can see
/// that a framework underperformed instead of inferring it from an absence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FrameworkCoverageProvenance {
    pub framework: String,
    pub successful: usize,
    pub framework_failures: usize,
    pub infrastructure_failures: usize,
    pub success_rate: f64,
}

/// Outcome of the post-run minimum-success-rate gate.
///
/// The gate itself still fails the run (non-zero exit) when a framework falls
/// below `min_success_rate`, but this record is written to disk alongside the
/// rest of the artifact regardless of the outcome, so a failing run leaves a
/// complete, inspectable result set instead of silently discarding it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CoverageGateProvenance {
    pub min_success_rate: f64,
    pub frameworks: Vec<FrameworkCoverageProvenance>,
    pub passed: bool,
    pub failing_frameworks: Vec<String>,
}

/// Sidecar metadata for a standard `run` invocation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunProvenance {
    pub schema_version: u32,
    pub harness_version: String,
    pub repository: RepositoryProvenance,
    pub corpus: CorpusProvenance,
    pub frameworks: Vec<FrameworkProvenance>,
    pub timing: TimingProvenance,
    pub fixed_batch_size: Option<usize>,
    /// Populated after execution, once results are available. `None` only for
    /// provenance captured before execution has run (see [`RunProvenance::capture`]).
    #[serde(default)]
    pub coverage: Option<CoverageGateProvenance>,
    /// The Tesseract packs the run's Xberg Tesseract rows resolve. Absent in sidecars written
    /// before the field existed and when the run has no such row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tessdata: Option<TessdataProvenance>,
}

/// Inputs used to capture a run's provenance before framework execution.
pub struct ProvenanceInputs<'a> {
    pub config: &'a BenchmarkConfig,
    pub output_format: OutputFormat,
    pub fixture_root: &'a Path,
    pub fixtures: &'a FixtureManager,
    pub frameworks: &'a [Arc<dyn FrameworkAdapter>],
    pub cohort: Option<&'a CohortManifest>,
    pub cohort_manifest_path: Option<&'a Path>,
    pub fixed_batch_size: Option<usize>,
    pub models: &'a [ModelProvenance],
}

fn model_identifiers_by_framework(models: &[ModelProvenance]) -> HashMap<&str, Vec<String>> {
    models
        .iter()
        .fold(HashMap::<&str, Vec<String>>::new(), |mut map, model| {
            map.entry(&model.framework).or_default().push(model.identifier.clone());
            map
        })
}

/// # Errors
///
/// Returns [`Error::Config`] if a model identity names a framework that is not in the run.
fn reject_models_for_unselected_frameworks(inputs: &ProvenanceInputs<'_>) -> Result<()> {
    for model in inputs.models {
        if !inputs
            .frameworks
            .iter()
            .any(|adapter| adapter.name() == model.framework)
        {
            return Err(Error::Config(format!(
                "model identity names unselected framework '{}'",
                model.framework
            )));
        }
    }
    Ok(())
}

fn capture_framework(
    adapter: &Arc<dyn FrameworkAdapter>,
    inputs: &ProvenanceInputs<'_>,
    models: &HashMap<&str, Vec<String>>,
) -> (FrameworkProvenance, Option<ExecutableBuildIdentity>) {
    let capability = matches!(inputs.config.benchmark_mode, BenchmarkMode::Batch)
        .then(|| adapter.batch_capability())
        .flatten();
    let eligible_languages: Vec<Option<String>> = inputs
        .fixtures
        .fixtures()
        .iter()
        .filter(|(_, fixture)| {
            adapter.supports_fixture(
                &fixture.file_type,
                fixture.document.file_name().and_then(|name| name.to_str()),
                fixture.ocr_language(),
            )
        })
        .map(|(_, fixture)| fixture.ocr_language().map(str::to_string))
        .collect();
    let eligible_documents = eligible_languages.len();
    // A framework only benchmarks the formats it declares support for, so its eligible-doc
    // count need not be a multiple of the cohort's fixed batch size. Partition into batches
    // of at most `size` with a smaller final batch when the count isn't an exact multiple
    // (0 eligible -> 0 partitions), mirroring `fixed_batch_ranges` in the runner. This
    // previously aborted the whole invocation, silently dropping e.g. docling batch on the
    // family cohorts where it supports only a subset of the member formats. ~keep
    let language_policy = adapter.ocr_language_policy();
    let batch_partitions = inputs
        .fixed_batch_size
        .filter(|_| capability.is_some())
        .map(|size| language_policy.batch_partition_count(&eligible_languages, size));
    let batch_workers = capability.map(|_| adapter.worker_provenance(inputs.config.max_concurrent));
    let (requested_workers, effective_workers) = worker_counts(
        inputs.config.benchmark_mode,
        inputs.config.max_concurrent,
        batch_workers,
    );
    let configured_thread_budget = configured_thread_budget(inputs.config.benchmark_mode, capability, adapter.as_ref());

    let build_identity = adapter.executable_build_identity();
    let mut executable = adapter.executable_provenance_for_mode(inputs.config.benchmark_mode);
    if let (Some(executable), Some(identity)) = (&mut executable, &build_identity) {
        executable.build_id = Some(identity.build_id.clone());
    }

    (
        FrameworkProvenance {
            name: adapter.name().to_string(),
            timing_regime: adapter.timing_regime(),
            resource_measurement_scope: adapter.resource_measurement_scope(),
            version: adapter.version(),
            executable,
            models: models.get(adapter.name()).cloned().unwrap_or_default(),
            batch_capability: capability,
            requested_workers,
            effective_workers,
            configured_thread_budget,
            tessdata_model: adapter.configured_tessdata_model(),
            xberg_env: injected_xberg_env(adapter.as_ref()),
            worker_semantics: worker_semantics(inputs.config.benchmark_mode, capability).to_string(),
            effective_warmup_iterations: capability.map_or(inputs.config.warmup_iterations, |value| {
                if value.timing_scope == crate::types::BatchTimingScope::ColdEndToEndSubprocess {
                    0
                } else {
                    inputs.config.warmup_iterations
                }
            }),
            effective_timeout_ms: Some(adapter.effective_timeout(inputs.config.timeout).as_millis()),
            eligible_documents,
            batch_partitions,
            ocr_language_policy: language_policy,
        },
        build_identity,
    )
}

fn injected_xberg_env(adapter: &dyn FrameworkAdapter) -> Option<BTreeMap<String, String>> {
    let env = adapter.injected_xberg_env();
    (!env.is_empty()).then(|| env.into_iter().collect())
}

impl RunProvenance {
    pub fn capture(inputs: ProvenanceInputs<'_>) -> Result<Self> {
        let corpus = capture_corpus(
            inputs.fixture_root,
            inputs.fixtures,
            inputs.cohort,
            inputs.cohort_manifest_path,
        )?;
        let models = model_identifiers_by_framework(inputs.models);
        reject_models_for_unselected_frameworks(&inputs)?;

        let tessdata = tessdata::capture(&inputs)?;

        let repository = capture_repository(inputs.fixture_root);
        let mut frameworks = Vec::with_capacity(inputs.frameworks.len());
        for adapter in inputs.frameworks {
            let (framework, build_identity) = capture_framework(adapter, &inputs, &models);
            if let Some(identity) = build_identity {
                validate_xberg_build_identity(&repository, &framework.name, &identity.build_id, &identity.path)?;
            }
            frameworks.push(framework);
        }

        Ok(Self {
            schema_version: PROVENANCE_SCHEMA_VERSION,
            harness_version: env!("CARGO_PKG_VERSION").to_string(),
            repository,
            corpus,
            frameworks,
            timing: TimingProvenance {
                mode: inputs.config.benchmark_mode,
                warmup_iterations: inputs.config.warmup_iterations,
                benchmark_iterations: inputs.config.benchmark_iterations,
                timeout_ms: inputs.config.timeout.as_millis(),
                output_format: inputs.output_format,
            },
            fixed_batch_size: inputs.fixed_batch_size,
            coverage: None,
            tessdata,
        })
    }
}

pub fn write_run_provenance(provenance: &RunProvenance, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_vec_pretty(provenance)?)?;
    Ok(())
}

fn capture_corpus(
    fixture_root: &Path,
    fixtures: &FixtureManager,
    cohort: Option<&CohortManifest>,
    cohort_manifest_path: Option<&Path>,
) -> Result<CorpusProvenance> {
    let mut ordered_fixtures = Vec::with_capacity(fixtures.len());
    for (fixture_path, fixture) in fixtures.fixtures() {
        let fixture_dir = fixture_path.parent().unwrap_or_else(|| Path::new("."));
        let document_path = fixture.resolve_document_path(fixture_dir);
        ordered_fixtures.push(FixtureProvenance {
            fixture: relative_identity(fixture_root, fixture_path),
            fixture_blake3: hash_file(fixture_path)?,
            document_blake3: hash_file(&document_path)?,
            document_bytes: std::fs::metadata(&document_path)?.len(),
        });
    }
    Ok(CorpusProvenance {
        cohort: cohort.map(|manifest| manifest.name.clone()),
        cohort_manifest_blake3: cohort_manifest_path.map(hash_file).transpose()?,
        ordered_fixtures,
    })
}

fn relative_identity(root: &Path, path: &Path) -> String {
    let relative = path
        .canonicalize()
        .ok()
        .and_then(|path| {
            root.canonicalize()
                .ok()
                .and_then(|root| path.strip_prefix(root).ok().map(PathBuf::from))
        })
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| path.file_name().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("unknown"));
    relative.to_string_lossy().replace('\\', "/")
}

fn hash_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn capture_repository(start_directory: &Path) -> RepositoryProvenance {
    let repository_root = git_output(start_directory, &["rev-parse", "--show-toplevel"]).map(PathBuf::from);
    let Some(repository_root) = repository_root else {
        return RepositoryProvenance {
            commit: None,
            dirty: None,
        };
    };
    let commit = git_output(&repository_root, &["rev-parse", "HEAD"]);
    // `dirty` answers "was the source under test modified relative to HEAD", so it deliberately ignores
    // both submodule work-tree state and untracked files. Two kinds of benign CI-generated churn would
    // otherwise falsely flag every run: (1) the reference corpus lives in the `test_documents` submodule,
    // where CI stages derived cache files and materialises the document binaries from the public bucket
    // into the submodule work tree — handled by `--ignore-submodules=dirty`; and
    // (2) the ONNX Runtime setup copies `libonnxruntime.so*` into `crates/xberg-node/`, a path deliberately
    // un-ignored in .gitignore so npm packaging can bundle the dylib, so those staged libs surface as
    // untracked files — handled by `--untracked-files=no`. The benchmarked binary is built in a separate
    // job from the exact commit and downloaded, and corpus integrity is verified independently via the
    // cohort manifest and per-fixture blake3 hashes, so untracked scaffolding cannot affect measurements.
    // Real tampering — a modification to a tracked source file — still flags dirty.
    let dirty = git_output_bytes(
        &repository_root,
        &[
            "status",
            "--porcelain",
            "--untracked-files=no",
            "--ignore-submodules=dirty",
        ],
    )
    .map(|output| !output.is_empty());
    RepositoryProvenance { commit, dirty }
}

fn normalize_full_commit_id(value: &str) -> Option<String> {
    let normalized = value.trim().to_ascii_lowercase();
    matches!(normalized.len(), 40 | 64)
        .then_some(normalized)
        .filter(|value| value.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

pub(crate) fn validate_xberg_build_identity(
    repository: &RepositoryProvenance,
    framework: &str,
    actual_build_id: &str,
    executable_path: &Path,
) -> Result<()> {
    if repository.dirty != Some(false) {
        return Ok(());
    }

    let expected = repository
        .commit
        .as_deref()
        .and_then(normalize_full_commit_id)
        .ok_or_else(|| {
            Error::Benchmark(
                "cannot validate Xberg build identity for clean checkout: repository commit is missing or not a full commit ID"
                    .to_string(),
            )
        })?;
    let actual = normalize_full_commit_id(actual_build_id);
    if actual.as_deref() == Some(expected.as_str()) {
        return Ok(());
    }

    Err(Error::Benchmark(format!(
        "Xberg executable build ID mismatch for framework '{framework}': expected checkout commit \
         {expected}, actual embedded build ID '{}', executable `{}`",
        actual_build_id.trim(),
        executable_path.display()
    )))
}

fn git_output(repository_root: &Path, args: &[&str]) -> Option<String> {
    git_output_bytes(repository_root, args)
        .and_then(|output| String::from_utf8(output).ok())
        .map(|value| value.trim().to_string())
}

fn git_output_bytes(repository_root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    Command::new("git")
        .arg("-C")
        .arg(repository_root)
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| output.stdout)
}

fn worker_counts(
    mode: BenchmarkMode,
    configured: usize,
    batch_workers: Option<(Option<usize>, Option<usize>)>,
) -> (Option<usize>, Option<usize>) {
    match (mode, batch_workers) {
        (BenchmarkMode::Batch, Some(workers)) => workers,
        (BenchmarkMode::SingleFile, _) => (Some(configured), Some(1)),
        (BenchmarkMode::Batch, None) => (Some(configured), Some(configured)),
    }
}

fn worker_semantics(mode: BenchmarkMode, capability: Option<BatchCapability>) -> &'static str {
    match (mode, capability.map(|value| value.entry_point)) {
        (BenchmarkMode::SingleFile, _) => "sequential single-file execution",
        (BenchmarkMode::Batch, Some(BatchEntryPoint::XbergCliExtractBatch)) => {
            "configured document concurrency cap; Xberg thread budget is recorded separately"
        }
        (BenchmarkMode::Batch, Some(BatchEntryPoint::XbergRustEngineExtractBatch)) => {
            "warm in-process Xberg Engine batch; thread budget is recorded separately"
        }
        (BenchmarkMode::Batch, Some(BatchEntryPoint::DoclingJobkit)) => {
            "docling-jobkit convert_documents in-process; single-process, jobkit multiprocessing disabled"
        }
        (BenchmarkMode::Batch, Some(BatchEntryPoint::DoclingServerBatch)) => {
            "one retained docling-jobkit converter manager serving request lines; models loaded once"
        }
        (BenchmarkMode::Batch, Some(BatchEntryPoint::LiteparseBatchParse)) => {
            "OCR page workers; not document-level concurrency"
        }
        (BenchmarkMode::Batch, Some(BatchEntryPoint::MineruDoParse)) => {
            "MinerU 3.4.5 do_parse pipeline; model batches span documents through doc_analyze_streaming processing windows"
        }
        (BenchmarkMode::Batch, Some(BatchEntryPoint::MineruParser)) => {
            "MinerU 4.2.3 basic CPU parser; sequential documents sharing one parser; no cross-document model batching"
        }
        (BenchmarkMode::Batch, None) => "batch harness concurrency",
    }
}

fn configured_thread_budget(
    mode: BenchmarkMode,
    capability: Option<BatchCapability>,
    adapter: &dyn FrameworkAdapter,
) -> Option<usize> {
    match (mode, capability.map(|value| value.entry_point)) {
        (BenchmarkMode::SingleFile, _)
        | (
            BenchmarkMode::Batch,
            Some(BatchEntryPoint::XbergCliExtractBatch | BatchEntryPoint::XbergRustEngineExtractBatch),
        ) => adapter.configured_thread_budget(),
        (BenchmarkMode::Batch, _) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_two_provenance_defaults_missing_language_policy() {
        let json = serde_json::json!({
            "name": "legacy",
            "version": "1",
            "executable": null,
            "models": [],
            "batch_capability": null,
            "requested_workers": null,
            "effective_workers": null,
            "worker_semantics": "legacy",
            "effective_warmup_iterations": 0,
            "eligible_documents": 1,
            "batch_partitions": null
        });
        let framework: FrameworkProvenance = serde_json::from_value(json).unwrap();
        assert_eq!(framework.ocr_language_policy, OcrLanguagePolicy::DefaultOnly);
    }

    #[test]
    fn provenance_batch_partition_count_tracks_global_language_boundaries() {
        let languages = [
            Some("eng".to_string()),
            Some("deu".to_string()),
            Some("eng".to_string()),
            Some("eng".to_string()),
        ];
        assert_eq!(
            OcrLanguagePolicy::AnyBatchGlobal.batch_partition_count(&languages, 2),
            3
        );
        assert_eq!(
            OcrLanguagePolicy::SceptrePerDocument.batch_partition_count(&languages, 2),
            2
        );
    }

    #[test]
    fn sceptre_engine_option_changes_invocation_provenance() {
        let command = Path::new("xberg");
        let base = [
            "--ocr-backend".to_string(),
            "sceptre".to_string(),
            "--ocr-backend-options".to_string(),
        ];
        let ort = ExecutableProvenance::from_invocation(
            command,
            &[base.as_slice(), &[r#"{"model":{"backend":"ort"}}"#.to_string()]].concat(),
        );
        let tract = ExecutableProvenance::from_invocation(
            command,
            &[base.as_slice(), &[r#"{"model":{"backend":"tract"}}"#.to_string()]].concat(),
        );
        assert_ne!(ort.invocation_blake3, tract.invocation_blake3);
    }

    #[test]
    fn executable_identity_never_contains_its_parent_path() {
        let temp = tempfile::tempdir().unwrap();
        let executable = temp.path().join("private-binary");
        std::fs::write(&executable, b"binary").unwrap();
        let identity = ExecutableProvenance::from_command(&executable);
        let json = serde_json::to_string(&identity).unwrap();
        assert_eq!(identity.name, "private-binary");
        assert!(!json.contains(temp.path().to_string_lossy().as_ref()));
        assert!(identity.blake3.is_some());
    }

    #[test]
    fn version_two_executable_provenance_defaults_missing_build_id() {
        let json = serde_json::json!({
            "name": "legacy-xberg",
            "blake3": "a".repeat(64),
            "invocation_blake3": "b".repeat(64)
        });

        let executable: ExecutableProvenance = serde_json::from_value(json).unwrap();

        assert_eq!(executable.build_id, None);
    }

    #[test]
    fn clean_checkout_rejects_mismatched_xberg_build_id_with_binary_context() {
        let repository = RepositoryProvenance {
            commit: Some("1111111111111111111111111111111111111111".to_string()),
            dirty: Some(false),
        };
        let binary = Path::new("/tmp/stale-xberg");

        let error = validate_xberg_build_identity(
            &repository,
            "xberg-markdown-baseline",
            "2222222222222222222222222222222222222222",
            binary,
        )
        .unwrap_err();
        let message = error.to_string();

        assert!(message.contains("build ID mismatch"));
        assert!(message.contains("1111111111111111111111111111111111111111"));
        assert!(message.contains("2222222222222222222222222222222222222222"));
        assert!(message.contains(binary.to_string_lossy().as_ref()));
    }

    #[test]
    fn dirty_checkout_records_mismatched_xberg_build_id() {
        let repository = RepositoryProvenance {
            commit: Some("1111111111111111111111111111111111111111".to_string()),
            dirty: Some(true),
        };

        assert!(
            validate_xberg_build_identity(
                &repository,
                "xberg-markdown-baseline",
                "1111111111111111111111111111111111111111-dirty-deadbeef",
                Path::new("/tmp/dirty-xberg"),
            )
            .is_ok()
        );
    }

    #[test]
    fn relative_identity_does_not_leak_fixture_root() {
        let temp = tempfile::tempdir().unwrap();
        let fixture = temp.path().join("nested").join("fixture.json");
        std::fs::create_dir_all(fixture.parent().unwrap()).unwrap();
        std::fs::write(&fixture, b"{}").unwrap();
        assert_eq!(relative_identity(temp.path(), &fixture), "nested/fixture.json");
        assert_eq!(relative_identity(&fixture, &fixture), "fixture.json");
    }

    #[test]
    fn repository_provenance_uses_runtime_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let repository = temp.path().join("runtime-checkout");
        let nested = repository.join("target").join("release");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(repository.join("tracked.txt"), b"clean").unwrap();

        for args in [
            vec!["init"],
            vec!["config", "user.email", "benchmark@example.com"],
            vec!["config", "user.name", "Benchmark Test"],
            vec!["add", "tracked.txt"],
            vec!["commit", "-m", "initial"],
        ] {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(&repository)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }

        let clean = capture_repository(&nested);
        assert!(clean.commit.is_some());
        assert_eq!(clean.dirty, Some(false));

        std::fs::write(repository.join("tracked.txt"), b"dirty").unwrap();
        assert_eq!(capture_repository(&nested).dirty, Some(true));
    }

    #[test]
    fn submodule_work_tree_churn_does_not_flag_dirty() {
        fn git(dir: &Path, args: &[&str]) {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(dir)
                    .args(args)
                    .status()
                    .unwrap()
                    .success(),
                "git {args:?} failed in {}",
                dir.display()
            );
        }

        let temp = tempfile::tempdir().unwrap();

        // A standalone repo that will be embedded as the corpus submodule.
        let corpus = temp.path().join("corpus");
        std::fs::create_dir_all(&corpus).unwrap();
        git(&corpus, &["init"]);
        git(&corpus, &["config", "user.email", "corpus@example.com"]);
        git(&corpus, &["config", "user.name", "Corpus"]);
        std::fs::write(corpus.join("fixture.txt"), b"pointer").unwrap();
        git(&corpus, &["add", "fixture.txt"]);
        git(&corpus, &["commit", "-m", "corpus initial"]);

        // The superproject that embeds it, mirroring `test_documents` in the benchmark repo.
        let superproject = temp.path().join("superproject");
        std::fs::create_dir_all(&superproject).unwrap();
        git(&superproject, &["init"]);
        git(&superproject, &["config", "user.email", "super@example.com"]);
        git(&superproject, &["config", "user.name", "Super"]);
        std::fs::write(superproject.join("source.rs"), b"fn main() {}").unwrap();
        git(&superproject, &["add", "source.rs"]);
        git(
            &superproject,
            &[
                "-c",
                "protocol.file.allow=always",
                "clone",
                corpus.to_str().unwrap(),
                "test_documents",
            ],
        );
        git(&superproject, &["add", "test_documents"]);
        git(&superproject, &["commit", "-m", "embed corpus submodule"]);

        assert_eq!(capture_repository(&superproject).dirty, Some(false));

        // Simulate CI staging + fetching the corpus from the bucket: the submodule work tree gets
        // modified and gains untracked files. This must NOT flag the source checkout as dirty.
        std::fs::write(
            superproject.join("test_documents").join("fixture.txt"),
            b"fetched document bytes",
        )
        .unwrap();
        std::fs::write(superproject.join("test_documents").join("staged.bin"), b"derived cache").unwrap();
        assert_eq!(capture_repository(&superproject).dirty, Some(false));

        // A real modification to the source tree still flags dirty.
        std::fs::write(superproject.join("source.rs"), b"fn main() { panic!() }").unwrap();
        assert_eq!(capture_repository(&superproject).dirty, Some(true));
    }

    #[test]
    fn untracked_staged_artifacts_do_not_flag_dirty() {
        fn git(dir: &Path, args: &[&str]) {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(dir)
                    .args(args)
                    .status()
                    .unwrap()
                    .success(),
                "git {args:?} failed in {}",
                dir.display()
            );
        }

        let temp = tempfile::tempdir().unwrap();
        let repository = temp.path().join("repo");
        std::fs::create_dir_all(&repository).unwrap();
        git(&repository, &["init"]);
        git(&repository, &["config", "user.email", "repo@example.com"]);
        git(&repository, &["config", "user.name", "Repo"]);
        std::fs::write(repository.join("source.rs"), b"fn main() {}").unwrap();
        git(&repository, &["add", "source.rs"]);
        git(&repository, &["commit", "-m", "initial"]);

        assert_eq!(capture_repository(&repository).dirty, Some(false));

        // Mirror CI staging the ONNX Runtime dylib into crates/xberg-node/: an untracked file appears in the
        // work tree. It is not a source modification, so it must not flag the checkout as dirty.
        std::fs::write(
            repository.join("libonnxruntime.so.1.20.0"),
            b"\x7fELF staged runtime lib",
        )
        .unwrap();
        assert_eq!(capture_repository(&repository).dirty, Some(false));

        // A modification to a tracked source file still flags dirty.
        std::fs::write(repository.join("source.rs"), b"fn main() { panic!() }").unwrap();
        assert_eq!(capture_repository(&repository).dirty, Some(true));
    }

    #[test]
    fn single_file_worker_provenance_is_sequential() {
        assert_eq!(
            worker_counts(BenchmarkMode::SingleFile, 8, Some((Some(8), Some(8)))),
            (Some(8), Some(1))
        );
        assert_eq!(
            worker_semantics(BenchmarkMode::SingleFile, None),
            "sequential single-file execution"
        );
    }

    #[test]
    fn xberg_batch_worker_semantics_do_not_claim_dynamic_concurrency() {
        assert_eq!(
            worker_semantics(
                BenchmarkMode::Batch,
                Some(BatchCapability {
                    entry_point: BatchEntryPoint::XbergCliExtractBatch,
                    timing_scope: crate::types::BatchTimingScope::ColdEndToEndSubprocess,
                    per_item_timing: true,
                })
            ),
            "configured document concurrency cap; Xberg thread budget is recorded separately"
        );
    }

    #[test]
    fn mineru_batch_provenance_preserves_each_api_execution_contract() {
        for (entry_point, expected) in [
            (
                BatchEntryPoint::MineruDoParse,
                "MinerU 3.4.5 do_parse pipeline; model batches span documents through doc_analyze_streaming processing windows",
            ),
            (
                BatchEntryPoint::MineruParser,
                "MinerU 4.2.3 basic CPU parser; sequential documents sharing one parser; no cross-document model batching",
            ),
        ] {
            let capability = BatchCapability {
                entry_point,
                timing_scope: crate::types::BatchTimingScope::ColdEndToEndSubprocess,
                per_item_timing: false,
            };
            assert_eq!(worker_semantics(BenchmarkMode::Batch, Some(capability)), expected);
        }
    }

    #[test]
    fn xberg_batch_provenance_uses_actual_adapter_thread_budget() {
        use crate::adapters::subprocess::SubprocessAdapter;

        let capability = BatchCapability {
            entry_point: BatchEntryPoint::XbergCliExtractBatch,
            timing_scope: crate::types::BatchTimingScope::ColdEndToEndSubprocess,
            per_item_timing: true,
        };
        let mismatched_config = BenchmarkConfig {
            max_concurrent: 2,
            xberg_max_threads: Some(4),
            ..Default::default()
        };
        let adapter = SubprocessAdapter::with_batch_capability(
            "xberg-test",
            "echo",
            vec![],
            vec![],
            vec!["pdf".to_string()],
            capability,
        )
        .with_batch_workers(2)
        .with_xberg_max_threads(8);

        assert_eq!(
            configured_thread_budget(BenchmarkMode::Batch, Some(capability), &adapter),
            Some(8)
        );
        assert_ne!(adapter.configured_thread_budget(), mismatched_config.xberg_max_threads);
        assert_eq!(
            configured_thread_budget(BenchmarkMode::SingleFile, Some(capability), &adapter),
            Some(8)
        );
    }

    #[test]
    fn xberg_single_provenance_records_only_explicit_thread_budget() {
        use crate::adapters::subprocess::SubprocessAdapter;

        let explicit = SubprocessAdapter::new("xberg-test", "echo", vec![], vec![], vec!["pdf".to_string()])
            .with_xberg_max_threads(4);
        let automatic =
            SubprocessAdapter::new("xberg-test", "echo", vec![], vec![], vec!["pdf".to_string()]).with_batch_workers(4);

        assert_eq!(
            configured_thread_budget(BenchmarkMode::SingleFile, None, &explicit),
            Some(4)
        );
        assert_eq!(
            configured_thread_budget(BenchmarkMode::SingleFile, None, &automatic),
            None
        );
    }

    #[test]
    fn steady_native_provenance_uses_embedded_thread_budget_and_build_identity() {
        use crate::adapters::native::NativeAdapter;

        let mut extraction = xberg::ExtractionConfig::default();
        extraction.concurrency.get_or_insert_with(Default::default).max_threads = Some(3);
        let adapter = NativeAdapter::with_config(extraction);

        assert_eq!(
            configured_thread_budget(BenchmarkMode::SingleFile, None, &adapter),
            Some(3)
        );
        assert_eq!(
            adapter.executable_build_identity().unwrap().build_id,
            xberg::embedded_build_id()
        );
        assert!(adapter.executable_provenance().unwrap().blake3.is_some());
    }

    #[test]
    fn xberg_batch_provenance_agrees_with_legacy_fallback() {
        use crate::adapters::subprocess::SubprocessAdapter;

        let capability = BatchCapability {
            entry_point: BatchEntryPoint::XbergCliExtractBatch,
            timing_scope: crate::types::BatchTimingScope::ColdEndToEndSubprocess,
            per_item_timing: true,
        };
        let config = BenchmarkConfig {
            max_concurrent: 3,
            ..Default::default()
        };
        let adapter = SubprocessAdapter::with_batch_capability(
            "xberg-test",
            "echo",
            vec![],
            vec![],
            vec!["pdf".to_string()],
            capability,
        )
        .with_batch_workers(3);

        assert_eq!(
            configured_thread_budget(BenchmarkMode::Batch, Some(capability), &adapter),
            Some(config.max_concurrent)
        );
    }

    #[test]
    fn non_xberg_batch_provenance_has_no_thread_budget() {
        use crate::adapters::subprocess::SubprocessAdapter;

        let capability = BatchCapability {
            entry_point: BatchEntryPoint::DoclingJobkit,
            timing_scope: crate::types::BatchTimingScope::ColdEndToEndSubprocess,
            per_item_timing: false,
        };
        let adapter = SubprocessAdapter::with_batch_capability(
            "docling",
            "python",
            vec![],
            vec![],
            vec!["pdf".to_string()],
            capability,
        )
        .with_batch_workers(3)
        .with_xberg_max_threads(8);

        assert_eq!(adapter.configured_thread_budget(), None);
        assert_eq!(
            configured_thread_budget(BenchmarkMode::Batch, Some(capability), &adapter),
            None
        );
    }
}

#[cfg(test)]
#[path = "provenance_compat_tests.rs"]
mod provenance_compat_tests;
