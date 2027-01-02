//! Whether the models the configuration selects are cached. Nothing is downloaded.
//!
//! OCR backends report their own models under `ocr.<backend>`.

use super::DoctorCheck;
use crate::core::config::layout::FormulaModel;
use crate::core::config::{
    EmbeddingConfig, EmbeddingModelType, ExtractionConfig, LateInteractionConfig, LateInteractionModelType,
    LayoutDetectionModel, NerBackendKind, OcrConfig, SparseEmbeddingConfig, SparseEmbeddingModelType, TableModel,
    TranscriptionConfig,
};

/// One model the configuration selects, as the probe is asked about it.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code, reason = "a build without a model's feature never reads its settings")]
pub(super) enum Model<'a> {
    /// A layout or table model, by its cache key.
    Layout(&'static str),
    Formula,
    Embedding(&'a EmbeddingConfig),
    Sparse(&'a SparseEmbeddingConfig),
    LateInteraction(&'a LateInteractionConfig),
    /// The configured GLiNER model name, `None` for the default.
    Ner(Option<&'a str>),
    Transcription(&'a TranscriptionConfig),
    /// The page orientation classifier of one backend, with the cache directory it was given.
    Orientation {
        sceptre: bool,
        cache_dir: Option<&'a str>,
    },
    /// The Hugging Face tokenizer that sizes chunks.
    ChunkTokenizer(&'a str),
}

/// Whether one model is cached, the reason it cannot be resolved, or `None` when this build
/// cannot run it.
type Probed = Option<Result<bool, String>>;

struct Family<'a> {
    name: &'static str,
    /// Whether the configuration has a section for this family, downloading or not.
    configured: bool,
    models: Vec<Model<'a>>,
}

pub(super) fn check(config: &ExtractionConfig, probe: &dyn Fn(&Model<'_>) -> Probed) -> Vec<DoctorCheck> {
    families(config)
        .iter()
        .map(|family| check_family(family, probe))
        .collect()
}

fn family<'a>(name: &'static str, configured: bool, models: Vec<Model<'a>>) -> Family<'a> {
    Family {
        name,
        configured,
        models,
    }
}

fn families(config: &ExtractionConfig) -> Vec<Family<'_>> {
    let mut families = layout_families(config);
    families.extend(chunking_families(config));
    families.extend(analysis_families(config));
    families.push(orientation_family(config));
    families.push(chunk_tokenizer_family(config));
    families
}

/// The classifier Tesseract and Sceptre load for `auto_rotate`. PaddleOCR reports its own under
/// `ocr.paddle-ocr`.
fn orientation_family(config: &ExtractionConfig) -> Family<'_> {
    let ocr = config.ocr.as_ref().filter(|_| !config.effective_disable_ocr());
    let models: Vec<_> = ocr.map_or_else(Vec::new, |ocr| match ocr.pipeline.as_ref() {
        Some(pipeline) => pipeline
            .stages
            .iter()
            .filter_map(|stage| orientation_model(ocr, &stage.backend, stage.backend_options.as_ref()))
            .collect(),
        None => orientation_model(ocr, &ocr.backend, ocr.backend_options.as_ref())
            .into_iter()
            .collect(),
    });
    family("models.orientation", !models.is_empty(), models)
}

fn orientation_model<'a>(
    ocr: &OcrConfig,
    backend: &str,
    backend_options: Option<&'a serde_json::Value>,
) -> Option<Model<'a>> {
    let sceptre = backend.eq_ignore_ascii_case("sceptre");
    let requested = (sceptre || backend.eq_ignore_ascii_case("tesseract")) && ocr.auto_rotate == Some(true);
    let cache_dir = backend_options
        .filter(|_| sceptre)
        .and_then(|options| options.get("model")?.get("cache_dir")?.as_str());
    requested.then_some(Model::Orientation { sceptre, cache_dir })
}

fn chunk_tokenizer_family(config: &ExtractionConfig) -> Family<'_> {
    #[cfg(feature = "chunking-tokenizers")]
    if let Some(crate::core::config::ChunkSizing::Tokenizer { model, .. }) =
        config.chunking.as_ref().map(|chunking| &chunking.sizing)
    {
        let registered = config.plugins().tokenizer().read().lookup(model).is_some();
        let models = (!registered).then_some(Model::ChunkTokenizer(model));
        return family("models.chunk_tokenizer", true, models.into_iter().collect());
    }
    #[cfg(not(feature = "chunking-tokenizers"))]
    let _ = config;
    family("models.chunk_tokenizer", false, Vec::new())
}

fn layout_families<'a>(config: &ExtractionConfig) -> Vec<Family<'a>> {
    let layout = config.layout.as_ref();
    let layout_models = match layout.map(|layout| layout.model) {
        Some(LayoutDetectionModel::RtDetr) => vec![Model::Layout("rtdetr")],
        Some(LayoutDetectionModel::PpDocLayoutV3) => vec![Model::Layout("pp_doclayout_v3")],
        Some(LayoutDetectionModel::PpDocLayoutV4) => vec![Model::Layout("pp_doclayout_v4")],
        None => Vec::new(),
    };
    let table_models = match layout.map(|layout| layout.table_model) {
        Some(TableModel::Tatr) => vec![Model::Layout("tatr")],
        Some(TableModel::SlanetWired) => vec![Model::Layout("slanet_wired")],
        Some(TableModel::SlanetWireless) => vec![Model::Layout("slanet_wireless")],
        Some(TableModel::SlanetPlus) => vec![Model::Layout("slanet_plus")],
        Some(TableModel::SlanetAuto) => vec![
            Model::Layout("table_classifier"),
            Model::Layout("slanet_wired"),
            Model::Layout("slanet_wireless"),
        ],
        Some(TableModel::Disabled) | None => Vec::new(),
    };
    let formula = layout.and_then(|layout| layout.formula_model);
    let formula_models = match formula {
        Some(FormulaModel::LatexOcr) => vec![Model::Formula],
        _ => Vec::new(),
    };

    vec![
        family("models.layout", layout.is_some(), layout_models),
        family("models.table", false, table_models),
        family("models.formula", formula.is_some(), formula_models),
    ]
}

fn chunking_families(config: &ExtractionConfig) -> Vec<Family<'_>> {
    let chunking = config.chunking.as_ref();
    let embedding = chunking.and_then(|chunking| chunking.embedding.as_ref());
    let embedding_models = embedding
        .filter(|embedding| {
            matches!(
                embedding.model,
                EmbeddingModelType::Preset { .. } | EmbeddingModelType::Custom { .. }
            )
        })
        .map(Model::Embedding);
    let sparse = chunking.and_then(|chunking| chunking.sparse_embedding.as_ref());
    let sparse_models = sparse
        .filter(|sparse| !matches!(sparse.model, SparseEmbeddingModelType::Plugin { .. }))
        .map(Model::Sparse);
    let late = chunking.and_then(|chunking| chunking.late_interaction.as_ref());
    let late_models = late
        .filter(|late| !matches!(late.model, LateInteractionModelType::Plugin { .. }))
        .map(Model::LateInteraction);

    vec![
        family(
            "models.embedding",
            embedding.is_some(),
            embedding_models.into_iter().collect(),
        ),
        family(
            "models.sparse_embedding",
            sparse.is_some(),
            sparse_models.into_iter().collect(),
        ),
        family(
            "models.late_interaction",
            late.is_some(),
            late_models.into_iter().collect(),
        ),
    ]
}

fn analysis_families(config: &ExtractionConfig) -> Vec<Family<'_>> {
    let redaction_ner = config.redaction.as_ref().and_then(|redaction| redaction.ner.as_ref());
    let ner: Vec<_> = config.ner.iter().chain(redaction_ner).collect();
    let ner_models = ner
        .iter()
        .filter(|ner| ner.backend == NerBackendKind::Onnx)
        .map(|ner| Model::Ner(ner.model.as_deref()))
        .collect();

    let transcription = config.transcription.as_ref().filter(|section| section.enabled);

    vec![
        family("models.ner", !ner.is_empty(), ner_models),
        family(
            "models.transcription",
            transcription.is_some(),
            transcription.map(Model::Transcription).into_iter().collect(),
        ),
    ]
}

fn check_family(family: &Family<'_>, probe: &dyn Fn(&Model<'_>) -> Probed) -> DoctorCheck {
    let name = family.name;
    if family.models.is_empty() {
        let reason = if family.configured {
            "the configured backend downloads no model"
        } else {
            "not selected by the configuration"
        };
        return DoctorCheck::skip(name, reason);
    }
    let Some(probed) = family.models.iter().map(probe).collect::<Option<Vec<_>>>() else {
        return DoctorCheck::skip(name, "this build cannot run the selected model");
    };
    match probed.into_iter().collect::<Result<Vec<_>, _>>() {
        Err(reason) => DoctorCheck::fail(name, reason),
        Ok(cached) if cached.iter().all(|present| *present) => DoctorCheck::pass(name, "selected model is cached"),
        Ok(_) => DoctorCheck::warn(name, "selected model is not cached; first use downloads it"),
    }
}

/// The verdict of an OCR backend whose model files are either cached or fetched on first use.
#[cfg(any(
    sceptre_ocr,
    feature = "candle-trocr",
    feature = "candle-paddleocr-vl",
    feature = "candle-glm-ocr",
    feature = "candle-deepseek-ocr"
))]
pub(crate) fn ocr_backend_check(name: &str, cached: Result<bool, String>) -> DoctorCheck {
    match cached {
        Ok(true) => DoctorCheck::pass(name, "all models cached"),
        Ok(false) => DoctorCheck::skip(name, "models not cached locally (will download on first use)"),
        Err(reason) => DoctorCheck::fail(name, reason),
    }
}

pub(super) fn is_cached(model: &Model<'_>) -> Probed {
    match *model {
        Model::Layout(name) => layout_cached(name).map(Ok),
        Model::Formula => formula_cached().map(Ok),
        Model::Embedding(config) => embedding_cached(config),
        Model::Sparse(config) => sparse_cached(config),
        Model::LateInteraction(config) => late_interaction_cached(config),
        Model::Ner(name) => ner_cached(name),
        Model::Transcription(config) => transcription_cached(config),
        Model::Orientation { sceptre, cache_dir } => orientation_cached(sceptre, cache_dir),
        Model::ChunkTokenizer(model) => chunk_tokenizer_cached(model),
    }
}

#[cfg(all(auto_rotate, not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
fn orientation_cached(sceptre: bool, cache_dir: Option<&str>) -> Probed {
    let directory = if sceptre {
        crate::cache_dir::ocr_model_cache_override(cache_dir.map(std::path::Path::new))
    } else {
        Ok(None)
    };
    let cached = directory.and_then(|directory| {
        let directory = directory.unwrap_or_else(crate::doc_orientation::resolve_cache_dir);
        crate::doc_orientation::detector::model_cached(&directory)
    });
    Some(cached.map_err(|error| error.to_string()))
}

#[cfg(not(all(auto_rotate, not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr))))]
fn orientation_cached(_sceptre: bool, _cache_dir: Option<&str>) -> Probed {
    None
}

#[cfg(all(feature = "chunking-tokenizers", not(target_arch = "wasm32")))]
fn chunk_tokenizer_cached(model: &str) -> Probed {
    let cached = crate::chunking::tokenizer_cache::pretrained_cached(model, None);
    Some(cached.map_err(|error| error.to_string()))
}

#[cfg(not(all(feature = "chunking-tokenizers", not(target_arch = "wasm32"))))]
fn chunk_tokenizer_cached(_model: &str) -> Probed {
    None
}

#[cfg(all(
    any(feature = "embeddings", feature = "static-embeddings"),
    not(target_arch = "wasm32")
))]
fn embedding_cached(config: &EmbeddingConfig) -> Probed {
    crate::embeddings::model_cached(config).map(|cached| cached.map_err(|error| error.to_string()))
}

#[cfg(not(all(
    any(feature = "embeddings", feature = "static-embeddings"),
    not(target_arch = "wasm32")
)))]
fn embedding_cached(_config: &EmbeddingConfig) -> Probed {
    None
}

#[cfg(all(feature = "sparse-embeddings", not(target_arch = "wasm32")))]
fn sparse_cached(config: &SparseEmbeddingConfig) -> Probed {
    Some(crate::sparse_embeddings::model_cached(config).map_err(|error| error.to_string()))
}

#[cfg(not(all(feature = "sparse-embeddings", not(target_arch = "wasm32"))))]
fn sparse_cached(_config: &SparseEmbeddingConfig) -> Probed {
    None
}

#[cfg(all(feature = "late-interaction", not(target_arch = "wasm32")))]
fn late_interaction_cached(config: &LateInteractionConfig) -> Probed {
    Some(crate::late_interaction::model_cached(config).map_err(|error| error.to_string()))
}

#[cfg(not(all(feature = "late-interaction", not(target_arch = "wasm32"))))]
fn late_interaction_cached(_config: &LateInteractionConfig) -> Probed {
    None
}

#[cfg(all(feature = "ner-onnx", not(target_arch = "wasm32")))]
fn ner_cached(name: Option<&str>) -> Probed {
    Some(crate::text::ner::gline::model_cached(name, None).map_err(|error| error.to_string()))
}

#[cfg(not(all(feature = "ner-onnx", not(target_arch = "wasm32"))))]
fn ner_cached(_name: Option<&str>) -> Probed {
    None
}

#[cfg(all(feature = "transcription", not(target_arch = "wasm32")))]
fn transcription_cached(config: &TranscriptionConfig) -> Probed {
    use crate::transcription::model::{WhisperModelError, ensure_whisper_model};

    let cache_dir = config.model_cache_dir.as_deref();
    Some(
        match ensure_whisper_model(config.model, cache_dir, false, config.verify_hash) {
            Ok(_) => Ok(true),
            Err(WhisperModelError::ModelMissing(_)) if config.allow_network => Ok(false),
            Err(WhisperModelError::ModelMissing(model)) => Err(format!(
                "{model} is not cached and transcription.allow_network is false"
            )),
            Err(error) => Err(error.to_string()),
        },
    )
}

#[cfg(not(all(feature = "transcription", not(target_arch = "wasm32"))))]
fn transcription_cached(_config: &TranscriptionConfig) -> Probed {
    None
}

#[cfg(feature = "formula-recognition")]
fn formula_cached() -> Option<bool> {
    Some(crate::formula_recognition::models_cached_in(None))
}

#[cfg(not(feature = "formula-recognition"))]
fn formula_cached() -> Option<bool> {
    None
}

#[cfg(all(layout_detection, not(target_arch = "wasm32")))]
fn layout_cached(model: &str) -> Option<bool> {
    let manager = crate::layout::model_manager::LayoutModelManager::new(None);
    Some(manager.verified_model_path(model).is_some())
}

#[cfg(not(all(layout_detection, not(target_arch = "wasm32"))))]
fn layout_cached(_model: &str) -> Option<bool> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::LayoutDetectionConfig;
    use crate::doctor::ProbeStatus;

    fn statuses(checks: &[DoctorCheck]) -> Vec<(&str, ProbeStatus)> {
        checks.iter().map(|check| (check.name.as_str(), check.status)).collect()
    }

    fn layout_config() -> ExtractionConfig {
        ExtractionConfig {
            layout: Some(LayoutDetectionConfig {
                table_model: TableModel::SlanetAuto,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[cfg(feature = "chunking-tokenizers")]
    struct SetTokenizer;

    #[cfg(feature = "chunking-tokenizers")]
    impl crate::plugins::Plugin for SetTokenizer {
        fn name(&self) -> &str {
            "set-only-tokenizer"
        }
    }

    #[cfg(feature = "chunking-tokenizers")]
    impl crate::plugins::TokenizerBackend for SetTokenizer {
        fn count_tokens(&self, text: &str) -> usize {
            text.len()
        }
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn a_tokenizer_of_the_configured_plugin_set_downloads_no_model() {
        let plugins = crate::plugins::set::PluginSet::isolated();
        plugins
            .register_tokenizer_backend(std::sync::Arc::new(SetTokenizer))
            .unwrap();
        let config = ExtractionConfig {
            chunking: Some(crate::core::config::ChunkingConfig {
                sizing: crate::core::config::ChunkSizing::Tokenizer {
                    model: "set-only-tokenizer".to_string(),
                    cache_dir: None,
                },
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins);

        let family = chunk_tokenizer_family(&config);

        assert_eq!((family.configured, family.models.len()), (true, 0));
    }

    #[test]
    fn an_unconfigured_model_family_is_not_probed() {
        let checks = check(&ExtractionConfig::default(), &|model| {
            panic!("unexpected probe of {model:?}")
        });
        assert_eq!(
            statuses(&checks),
            [
                ("models.layout", ProbeStatus::Skip),
                ("models.table", ProbeStatus::Skip),
                ("models.formula", ProbeStatus::Skip),
                ("models.embedding", ProbeStatus::Skip),
                ("models.sparse_embedding", ProbeStatus::Skip),
                ("models.late_interaction", ProbeStatus::Skip),
                ("models.ner", ProbeStatus::Skip),
                ("models.transcription", ProbeStatus::Skip),
                ("models.orientation", ProbeStatus::Skip),
                ("models.chunk_tokenizer", ProbeStatus::Skip),
            ]
        );
    }

    #[test]
    fn a_selected_model_passes_when_cached_and_warns_when_it_will_be_downloaded() {
        let checks = check(&layout_config(), &|model| {
            Some(Ok(!matches!(model, Model::Layout("slanet_wireless"))))
        });
        assert_eq!(
            statuses(&checks[..3]),
            [
                ("models.layout", ProbeStatus::Pass),
                ("models.table", ProbeStatus::Warn),
                ("models.formula", ProbeStatus::Skip),
            ]
        );
        assert_eq!(
            checks[1].message,
            "selected model is not cached; first use downloads it"
        );
    }

    #[test]
    fn a_model_this_build_cannot_run_is_skipped() {
        let checks = check(&layout_config(), &|_| None);
        assert_eq!(checks[0].status, ProbeStatus::Skip);
        assert_eq!(checks[0].message, "this build cannot run the selected model");
    }

    fn selected(config: serde_json::Value) -> Vec<(String, ProbeStatus, String)> {
        let config: ExtractionConfig = serde_json::from_value(config).unwrap();
        check(&config, &|model| Some(Ok(matches!(model, Model::Transcription(_)))))
            .into_iter()
            .filter(|check| check.message != "not selected by the configuration")
            .map(|check| (check.name, check.status, check.message))
            .collect()
    }

    #[test]
    fn every_selected_family_reports_present_or_will_download() {
        let checks = selected(serde_json::json!({
            "chunking": {
                "embedding": {"model": {"type": "preset", "name": "balanced"}},
                "sparse_embedding": {},
                "late_interaction": {}
            },
            "redaction": {"ner": {"backend": "onnx"}},
            "transcription": {"enabled": true}
        }));

        let download = "selected model is not cached; first use downloads it";
        let expected = [
            ("models.embedding", ProbeStatus::Warn, download),
            ("models.sparse_embedding", ProbeStatus::Warn, download),
            ("models.late_interaction", ProbeStatus::Warn, download),
            ("models.ner", ProbeStatus::Warn, download),
            ("models.transcription", ProbeStatus::Pass, "selected model is cached"),
        ]
        .map(|(name, status, message)| (name.to_string(), status, message.to_string()));
        assert_eq!(checks, expected);
    }

    #[test]
    fn a_backend_that_downloads_nothing_is_not_probed() {
        let llm = serde_json::json!({"model": "openai/gpt-4o-mini"});
        let checks = selected(serde_json::json!({
            "chunking": {"embedding": {"model": {"type": "llm", "llm": llm}}},
            "ner": {"backend": "llm", "llm": llm},
            "transcription": {"enabled": false}
        }));

        let no_model = "the configured backend downloads no model";
        let expected =
            ["models.embedding", "models.ner"].map(|name| (name.to_string(), ProbeStatus::Skip, no_model.to_string()));
        assert_eq!(checks, expected);
    }

    #[test]
    fn auto_rotate_selects_the_orientation_classifier_of_tesseract_and_sceptre() {
        let rotated = |ocr: serde_json::Value| {
            selected(serde_json::json!({ "ocr": ocr }))
                .into_iter()
                .any(|(name, ..)| name == "models.orientation")
        };
        assert!(rotated(
            serde_json::json!({"backend": "tesseract", "auto_rotate": true})
        ));
        assert!(rotated(serde_json::json!({"backend": "sceptre", "auto_rotate": true})));
        assert!(!rotated(
            serde_json::json!({"backend": "tesseract", "auto_rotate": false})
        ));
        assert!(!rotated(
            serde_json::json!({"backend": "paddle-ocr", "auto_rotate": true})
        ));
        assert!(!rotated(serde_json::json!({"backend": "tesseract"})));
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn tokenizer_chunk_sizing_selects_its_tokenizer() {
        let checks = selected(serde_json::json!({
            "chunking": {"sizing": {"type": "tokenizer", "model": "Xenova/gpt-4o"}}
        }));

        assert_eq!(
            checks,
            [(
                "models.chunk_tokenizer".to_string(),
                ProbeStatus::Warn,
                "selected model is not cached; first use downloads it".to_string()
            )]
        );
    }

    /// Write `files` into the snapshot of `repository` at `revision` under `cache`.
    #[allow(dead_code, reason = "a build without any model feature has no cache test")]
    fn populate(cache: &std::path::Path, repository: &str, revision: &str, files: &[&str]) {
        let snapshot = cache
            .join(format!("models--{}", repository.replace('/', "--")))
            .join("snapshots")
            .join(revision);
        for file in files {
            let path = snapshot.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
    }

    /// Run the real cache probe of `family`, before and after its files are cached.
    #[allow(dead_code, reason = "a build without any model feature has no cache test")]
    fn assert_family_reads_cache(
        config: serde_json::Value,
        family: &str,
        cache: &std::path::Path,
        repository: &str,
        revision: &str,
        files: &[&str],
    ) {
        let config: ExtractionConfig = serde_json::from_value(config).unwrap();
        let status = || {
            check(&config, &is_cached)
                .into_iter()
                .find(|check| check.name == family)
                .map(|check| (check.status, check.message))
                .unwrap()
        };

        assert_eq!(
            status(),
            (
                ProbeStatus::Warn,
                "selected model is not cached; first use downloads it".to_string()
            )
        );
        populate(cache, repository, revision, files);
        assert_eq!(status(), (ProbeStatus::Pass, "selected model is cached".to_string()));
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn the_embedding_probe_reads_the_preset_files() {
        let cache = tempfile::TempDir::new().unwrap();
        assert_family_reads_cache(
            serde_json::json!({"chunking": {"embedding": {
                "model": {"type": "preset", "name": "balanced"}, "cache_dir": cache.path()
            }}}),
            "models.embedding",
            cache.path(),
            "xberg-io/embedding-models",
            "4b127809f88a5aa1569d1238032b5ff40e5879bc",
            &[
                "bge-base-en-v1.5/model.onnx",
                "bge-base-en-v1.5/tokenizer.json",
                "bge-base-en-v1.5/config.json",
            ],
        );
    }

    #[cfg(feature = "static-embeddings")]
    #[test]
    fn the_static_embedding_probe_reads_the_preset_files() {
        let cache = tempfile::TempDir::new().unwrap();
        assert_family_reads_cache(
            serde_json::json!({"chunking": {"embedding": {
                "model": {"type": "preset", "name": "lightweight"}, "cache_dir": cache.path()
            }}}),
            "models.embedding",
            cache.path(),
            "xberg-io/embedding-models",
            "4b127809f88a5aa1569d1238032b5ff40e5879bc",
            &[
                "potion-base-8m/model.safetensors",
                "potion-base-8m/tokenizer.json",
                "potion-base-8m/config.json",
            ],
        );
    }

    #[cfg(feature = "sparse-embeddings")]
    #[test]
    fn the_sparse_embedding_probe_reads_the_default_preset_files() {
        let cache = tempfile::TempDir::new().unwrap();
        assert_family_reads_cache(
            serde_json::json!({"chunking": {"sparse_embedding": {"cache_dir": cache.path()}}}),
            "models.sparse_embedding",
            cache.path(),
            "xberg-io/sparse-embeddings",
            "5b5bccdae54b24d5a117a9e621775ebf97596d20",
            &[
                "opensearch-v3-distill/model.onnx",
                "opensearch-v3-distill/model.onnx.data",
                "opensearch-v3-distill/tokenizer.json",
                "opensearch-v3-distill/config.json",
            ],
        );
    }

    #[cfg(feature = "late-interaction")]
    #[test]
    fn the_late_interaction_probe_reads_the_default_preset_files() {
        let cache = tempfile::TempDir::new().unwrap();
        assert_family_reads_cache(
            serde_json::json!({"chunking": {"late_interaction": {"cache_dir": cache.path()}}}),
            "models.late_interaction",
            cache.path(),
            "xberg-io/late-interaction-models",
            "bcaafd6b4e8f0e1da252661f80ca894c714d1f62",
            &[
                "gte-moderncolbert-v1/model.onnx",
                "gte-moderncolbert-v1/tokenizer.json",
                "gte-moderncolbert-v1/config.json",
            ],
        );
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn the_transcription_probe_reads_the_whisper_files() {
        let cache = tempfile::TempDir::new().unwrap();
        let section = |allow_network: bool| {
            serde_json::json!({"transcription": {
                "enabled": true, "model": "tiny", "model_cache_dir": cache.path(),
                "allow_network": allow_network
            }})
        };
        let offline: ExtractionConfig = serde_json::from_value(section(false)).unwrap();
        let checks = check(&offline, &is_cached);
        let missing = checks
            .iter()
            .find(|check| check.name == "models.transcription")
            .unwrap();
        assert_eq!(
            (missing.status, missing.message.as_str()),
            (
                ProbeStatus::Fail,
                "onnx-community/whisper-tiny@ff4177021cc41f7db950912b73ea4fdf7d01d8e7 is not cached and \
                 transcription.allow_network is false"
            )
        );

        assert_family_reads_cache(
            section(true),
            "models.transcription",
            cache.path(),
            "onnx-community/whisper-tiny",
            "ff4177021cc41f7db950912b73ea4fdf7d01d8e7",
            &[
                "onnx/encoder_model.onnx",
                "onnx/decoder_model.onnx",
                "onnx/decoder_with_past_model.onnx",
                "tokenizer.json",
                "config.json",
            ],
        );
    }

    #[cfg(all(feature = "ner-onnx", not(target_arch = "wasm32")))]
    #[test]
    fn the_ner_probe_reads_the_default_model_files() {
        let cache = tempfile::TempDir::new().unwrap();
        let cached = || crate::text::ner::gline::model_cached(Some("balanced"), Some(cache.path())).unwrap();

        assert!(!cached());
        populate(
            cache.path(),
            "xberg-io/gliner-models",
            "afb0faaa3c8e7d0de7796bd37e625026ff635fe0",
            &[
                "models/gliner_medium-v2.5/span/fp32/model.onnx",
                "models/gliner_medium-v2.5/span/fp32/tokenizer.json",
            ],
        );
        assert!(cached());
    }

    #[cfg(all(feature = "chunking-tokenizers", not(target_arch = "wasm32")))]
    #[test]
    fn the_tokenizer_probe_reads_the_pinned_default_tokenizer() {
        let cache = tempfile::TempDir::new().unwrap();
        let cached =
            || crate::chunking::tokenizer_cache::pretrained_cached("Xenova/gpt-4o", Some(cache.path())).unwrap();

        assert!(!cached());
        populate(
            cache.path(),
            "Xenova/gpt-4o",
            "7956d98f2a83b2751a98ea7136fdf7fe6cf54e69",
            &["tokenizer.json"],
        );
        assert!(cached());
    }

    #[cfg(all(auto_rotate, not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    #[test]
    fn the_orientation_probe_reads_the_classifier_file() {
        let cache = tempfile::TempDir::new().unwrap();
        let cached = || crate::doc_orientation::detector::model_cached(cache.path()).unwrap();

        assert!(!cached());
        populate(
            cache.path(),
            "xberg-io/paddleocr-onnx-models",
            "bc5ec866cf0e798e667808dfa51b0ba8ad0dafc8",
            &["v2/classifiers/PP-LCNet_x1_0_doc_ori.onnx"],
        );
        assert!(cached());
    }

    #[cfg(all(auto_rotate, not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    const OCR_FOLDER_ROOT: &str = "XBERG_DOCTOR_OCR_FOLDER_ROOT";

    #[cfg(all(auto_rotate, not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    #[test]
    fn the_orientation_probe_reads_the_ocr_model_folder() {
        let root = tempfile::TempDir::new().unwrap();
        crate::utils::test_support::run_child_test(
            "doctor::models::tests::orientation_probe_in_the_ocr_folder_child",
            OCR_FOLDER_ROOT,
            root.path(),
            |command| {
                command
                    .env(
                        crate::cache_dir::OCR_MODEL_CACHE_DIR_ENV,
                        root.path().join("ocr-models"),
                    )
                    .env("HF_HUB_CACHE", root.path().join("hub"))
                    .env_remove(crate::cache_dir::MODEL_PATH_ENV);
            },
        );
    }

    #[cfg(all(auto_rotate, not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    #[test]
    #[ignore = "run in an isolated subprocess by the_orientation_probe_reads_the_ocr_model_folder"]
    fn orientation_probe_in_the_ocr_folder_child() {
        let Some(root) = crate::utils::test_support::child_test_root(OCR_FOLDER_ROOT) else {
            return;
        };

        assert_eq!(orientation_cached(false, None), Some(Ok(false)));
        populate(
            &root.join("ocr-models"),
            "xberg-io/paddleocr-onnx-models",
            "bc5ec866cf0e798e667808dfa51b0ba8ad0dafc8",
            &["v2/classifiers/PP-LCNet_x1_0_doc_ori.onnx"],
        );
        assert_eq!(orientation_cached(false, None), Some(Ok(true)));
    }

    #[test]
    fn a_model_that_cannot_be_resolved_fails() {
        let config: ExtractionConfig = serde_json::from_value(serde_json::json!({"ner": {}})).unwrap();
        let checks = check(&config, &|_| Some(Err("unknown model".to_string())));
        let ner = checks.iter().find(|check| check.name == "models.ner").unwrap();
        assert_eq!((ner.status, ner.message.as_str()), (ProbeStatus::Fail, "unknown model"));
    }
}
