//! Model cache warm-up shared by the REST API, the MCP server and the CLI.
//!
//! A front end says which model families to fetch and where, and words the result and the errors.

#[cfg(any(paddle_ocr, feature = "layout-detection", feature = "embeddings"))]
use std::path::Path;
use std::path::PathBuf;

#[cfg(feature = "layout-detection")]
use crate::core::config::LayoutDetectionModel;

/// The directory of the layout and table models under an xberg cache directory.
pub(crate) const LAYOUT_CACHE_DIR: &str = "layout";

/// The directory of the formula-recognition models under a cache directory.
pub(crate) const FORMULA_CACHE_DIR: &str = "formula-recognition";

/// The label of the PaddleOCR model set.
#[cfg(paddle_ocr)]
const PADDLE_OCR_LABEL: &str = "paddle-ocr v2 (server+mobile det, cls, doc_ori, unified+per-script rec)";

/// The label of the formula-recognition model set.
#[cfg(feature = "formula-recognition")]
const FORMULA_LABEL: &str = "formula-recognition (latex_ocr)";

/// Where the PaddleOCR models are cached.
#[cfg(paddle_ocr)]
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone)]
pub enum PaddleOcrDir {
    /// The model manager's own default directory.
    Default,
    /// This directory.
    At(PathBuf),
}

/// The formula-recognition models to warm.
#[cfg(feature = "formula-recognition")]
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone)]
pub struct FormulaWarm {
    /// The directory the models are cached in; `None` is the one extraction reads.
    pub dir: Option<PathBuf>,
    /// Check the files of an already cached set again instead of trusting their presence.
    pub verify_cached: bool,
}

/// Which layout and table models to fetch.
#[cfg(feature = "layout-detection")]
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutSet {
    /// RT-DETR and TATR.
    Default,
    /// Every layout and table model, reported as the default set, as the servers do.
    Server,
    /// Every layout and table model.
    AllTables,
}

/// The layout models to warm.
#[cfg(feature = "layout-detection")]
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone)]
pub struct LayoutWarm {
    /// The directory the models are cached in.
    pub dir: PathBuf,
    /// The models to fetch unless RT-DETR and TATR are both cached.
    pub set: LayoutSet,
    /// A layout model to fetch as well, when its weights are not part of the set.
    pub extra_model: Option<LayoutDetectionModel>,
}

/// The model families [`warm`] fetches. The default fetches nothing.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default)]
pub struct WarmOptions {
    /// PaddleOCR models.
    #[cfg(paddle_ocr)]
    pub paddle_ocr: Option<PaddleOcrDir>,
    /// Formula-recognition models.
    #[cfg(feature = "formula-recognition")]
    pub formula: Option<FormulaWarm>,
    /// Layout and table models.
    #[cfg(feature = "layout-detection")]
    pub layout: Option<LayoutWarm>,
    /// Names of the embedding presets to fetch.
    #[cfg(feature = "embeddings")]
    pub embedding_presets: Vec<String>,
    /// The directory the embedding models are cached in; `None` is the default.
    #[cfg(feature = "embeddings")]
    pub embedding_cache_dir: Option<PathBuf>,
    /// Names of the reranker presets to fetch.
    #[cfg(feature = "reranker")]
    pub reranker_presets: Vec<String>,
    /// Names of the sparse embedding presets to fetch.
    #[cfg(feature = "sparse-embeddings")]
    pub sparse_embedding_presets: Vec<String>,
    /// Names of the late-interaction presets to fetch.
    #[cfg(feature = "late-interaction")]
    pub late_interaction_presets: Vec<String>,
    /// Whisper models to fetch.
    #[cfg(feature = "transcription")]
    pub whisper_models: Vec<crate::core::config::WhisperModel>,
    /// The Hugging Face cache root of the reranker, sparse, late-interaction and Whisper models;
    /// `None` is the default.
    #[cfg(any(
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    ))]
    pub hf_cache_dir: Option<PathBuf>,
    /// GLiNER NER models to fetch into the Hugging Face cache.
    #[cfg(feature = "ner-onnx")]
    pub ner_models: Vec<String>,
    /// The Hugging Face cache root of the NER models; `None` is the default.
    #[cfg(feature = "ner-onnx")]
    pub ner_cache_dir: Option<PathBuf>,
}

/// The model selection of a REST or MCP warm request.
#[cfg(any(feature = "api", feature = "mcp"))]
#[derive(Debug, Default)]
pub(crate) struct ServerWarmRequest<'a> {
    pub all_embeddings: bool,
    pub embedding_model: Option<&'a str>,
    pub all_reranker_models: bool,
    pub reranker_model: Option<&'a str>,
    pub all_sparse_embedding_models: bool,
    pub sparse_embedding_model: Option<&'a str>,
    pub all_late_interaction_models: bool,
    pub late_interaction_model: Option<&'a str>,
    pub all_whisper_models: bool,
    pub whisper_model: Option<&'a str>,
    pub ner: bool,
    pub ner_model: Option<&'a str>,
    pub all_ner_models: bool,
}

/// The presets one retrieval family's `all` flag and model name select.
#[cfg(all(
    any(feature = "api", feature = "mcp"),
    any(feature = "reranker", feature = "sparse-embeddings", feature = "late-interaction")
))]
fn requested_presets(
    family: &str,
    all: bool,
    name: Option<&str>,
    every_model: impl FnOnce() -> Vec<String>,
    accepted: Vec<String>,
) -> crate::Result<Vec<String>> {
    if all {
        return Ok(every_model());
    }
    match name {
        None => Ok(Vec::new()),
        Some(name) if accepted.iter().any(|preset| preset == name) => Ok(vec![name.to_string()]),
        Some(name) => Err(crate::XbergError::validation(format!(
            "Unknown {family} preset '{name}'. Available: {}",
            accepted.join(", ")
        ))),
    }
}

/// Every Whisper model, smallest first.
#[cfg(feature = "transcription")]
#[cfg_attr(alef, alef(skip))]
pub const WHISPER_MODELS: [crate::core::config::WhisperModel; 5] = {
    use crate::core::config::WhisperModel;
    [
        WhisperModel::Tiny,
        WhisperModel::Base,
        WhisperModel::Small,
        WhisperModel::Medium,
        WhisperModel::LargeV3,
    ]
};

/// The name a configuration spells `model` with.
#[cfg(feature = "transcription")]
fn whisper_name(model: crate::core::config::WhisperModel) -> &'static str {
    use crate::core::config::WhisperModel;
    match model {
        WhisperModel::Tiny => "tiny",
        WhisperModel::Base => "base",
        WhisperModel::Small => "small",
        WhisperModel::Medium => "medium",
        WhisperModel::LargeV3 => "large_v3",
    }
}

impl WarmOptions {
    /// The PaddleOCR, formula-recognition and layout families, each cached where extraction reads
    /// it, plus the matching embedding directory. No embedding preset or NER model is selected.
    ///
    /// `cache_dir` is a cache directory the caller named; `None` is each family's own default.
    #[cfg_attr(alef, alef(skip))]
    #[cfg(any(paddle_ocr, feature = "layout-detection", feature = "embeddings"))]
    pub fn for_extraction(cache_dir: Option<&Path>) -> Self {
        #[allow(unused_mut)]
        let mut options = Self::default();

        #[cfg(paddle_ocr)]
        {
            let named = cache_dir
                .map(Path::to_path_buf)
                .or_else(|| crate::cache_dir::ocr_model_cache_override(None).ok().flatten());
            options.paddle_ocr = Some(named.map_or(PaddleOcrDir::Default, PaddleOcrDir::At));
        }

        #[cfg(feature = "formula-recognition")]
        {
            options.formula = Some(FormulaWarm {
                dir: cache_dir.map(|dir| dir.join(FORMULA_CACHE_DIR)),
                verify_cached: false,
            });
        }

        #[cfg(feature = "layout-detection")]
        {
            options.layout = Some(LayoutWarm {
                dir: cache_dir
                    .map_or_else(crate::cache_dir::resolve_cache_base, Path::to_path_buf)
                    .join(LAYOUT_CACHE_DIR),
                set: LayoutSet::Default,
                extra_model: None,
            });
        }

        #[cfg(feature = "embeddings")]
        {
            options.embedding_cache_dir = cache_dir.map(Path::to_path_buf);
        }

        options
    }

    /// The families a REST or MCP warm request fetches.
    ///
    /// # Errors
    ///
    /// A validation error for an unknown preset or model name, or a request for a family this
    /// build lacks, and a missing-dependency error for NER in a build without it.
    #[cfg(any(feature = "api", feature = "mcp"))]
    pub(crate) fn for_server_request(request: &ServerWarmRequest<'_>) -> crate::Result<Self> {
        #[cfg(any(paddle_ocr, feature = "layout-detection", feature = "embeddings"))]
        #[allow(unused_mut)]
        let mut options = Self::for_extraction(None);
        #[cfg(not(any(paddle_ocr, feature = "layout-detection", feature = "embeddings")))]
        #[allow(unused_mut)]
        let mut options = Self::default();

        #[cfg(feature = "formula-recognition")]
        if let Some(formula) = options.formula.as_mut() {
            formula.verify_cached = true;
        }

        #[cfg(feature = "layout-detection")]
        if let Some(layout) = options.layout.as_mut() {
            layout.set = LayoutSet::Server;
        }

        #[cfg(feature = "embeddings")]
        if request.all_embeddings {
            options.embedding_presets = crate::embeddings::EMBEDDING_PRESETS
                .iter()
                .map(|preset| preset.name.clone())
                .collect();
        } else if let Some(name) = request.embedding_model {
            let Some(preset) = crate::embeddings::get_preset(name) else {
                return Err(crate::XbergError::validation(format!(
                    "Unknown embedding preset '{}'. Available: {}",
                    name,
                    crate::embeddings::list_presets().join(", ")
                )));
            };
            options.embedding_presets = vec![preset.name];
        }

        #[cfg(not(feature = "embeddings"))]
        if request.all_embeddings || request.embedding_model.is_some() {
            return Err(crate::XbergError::validation(
                "Embedding model warming requires the 'embeddings' feature to be enabled",
            ));
        }

        #[cfg(feature = "reranker")]
        {
            options.reranker_presets = requested_presets(
                "reranker",
                request.all_reranker_models,
                request.reranker_model,
                // The accepted names include aliases, which would fetch a model twice.
                || {
                    crate::reranking::RERANKER_PRESETS
                        .iter()
                        .map(|p| p.name.clone())
                        .collect()
                },
                crate::reranking::list_presets(),
            )?;
        }
        #[cfg(not(feature = "reranker"))]
        if request.all_reranker_models || request.reranker_model.is_some() {
            return Err(crate::XbergError::validation(
                "Reranker model warming requires the 'reranker' feature to be enabled",
            ));
        }

        #[cfg(feature = "sparse-embeddings")]
        {
            options.sparse_embedding_presets = requested_presets(
                "sparse embedding",
                request.all_sparse_embedding_models,
                request.sparse_embedding_model,
                crate::sparse_embeddings::list_presets,
                crate::sparse_embeddings::list_presets(),
            )?;
        }
        #[cfg(not(feature = "sparse-embeddings"))]
        if request.all_sparse_embedding_models || request.sparse_embedding_model.is_some() {
            return Err(crate::XbergError::validation(
                "Sparse embedding model warming requires the 'sparse-embeddings' feature to be enabled",
            ));
        }

        #[cfg(feature = "late-interaction")]
        {
            options.late_interaction_presets = requested_presets(
                "late-interaction",
                request.all_late_interaction_models,
                request.late_interaction_model,
                crate::late_interaction::list_presets,
                crate::late_interaction::list_presets(),
            )?;
        }
        #[cfg(not(feature = "late-interaction"))]
        if request.all_late_interaction_models || request.late_interaction_model.is_some() {
            return Err(crate::XbergError::validation(
                "Late-interaction model warming requires the 'late-interaction' feature to be enabled",
            ));
        }

        #[cfg(feature = "transcription")]
        if request.all_whisper_models {
            options.whisper_models = WHISPER_MODELS.to_vec();
        } else if let Some(name) = request.whisper_model {
            let Some(model) = WHISPER_MODELS.into_iter().find(|model| whisper_name(*model) == name) else {
                return Err(crate::XbergError::validation(format!(
                    "Unknown Whisper model '{name}'. Available: {}",
                    WHISPER_MODELS.map(whisper_name).join(", ")
                )));
            };
            options.whisper_models = vec![model];
        }
        #[cfg(not(feature = "transcription"))]
        if request.all_whisper_models || request.whisper_model.is_some() {
            return Err(crate::XbergError::validation(
                "Whisper model warming requires the 'transcription' feature to be enabled",
            ));
        }

        #[cfg(feature = "ner-onnx")]
        if request.ner || request.all_ner_models || request.ner_model.is_some() {
            options.ner_models = if request.all_ner_models {
                crate::text::ner::known_models().iter().map(|s| s.to_string()).collect()
            } else if let Some(name) = request.ner_model {
                vec![name.to_string()]
            } else {
                vec![crate::text::ner::default_model_name().to_string()]
            };
        }

        #[cfg(not(feature = "ner-onnx"))]
        if request.ner || request.all_ner_models || request.ner_model.is_some() {
            return Err(crate::XbergError::MissingDependency(
                "NER model warming requires the 'ner-onnx' feature to be enabled".to_string(),
            ));
        }

        Ok(options)
    }
}

/// What [`warm`] knows about how one model set became available.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarmStatus {
    /// None of it was cached before, and it was fetched.
    Downloaded,
    /// All of it was cached before.
    AlreadyCached,
    /// It is available; whether anything was fetched is not known.
    Available,
}

/// One warmed model set.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarmedModel {
    /// The name the front ends report. It never holds a filesystem path.
    pub label: String,
    /// How the set became available.
    pub status: WarmStatus,
    /// Where a NER model was fetched to, for a caller that may show local paths.
    pub path: Option<PathBuf>,
}

/// The model sets [`warm`] made available, in the order it fetched them.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WarmReport {
    /// The warmed sets.
    pub models: Vec<WarmedModel>,
}

/// The model set [`warm`] failed on. It stops at the first failure.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum WarmError {
    /// The PaddleOCR models.
    #[error("Failed to download PaddleOCR models")]
    PaddleOcr(#[source] crate::XbergError),
    /// The formula-recognition models.
    #[error("Failed to download formula recognition models")]
    FormulaRecognition(#[source] crate::XbergError),
    /// The layout and table model set.
    #[error("Failed to download layout models")]
    Layout(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// The additional layout model.
    #[error("Failed to download the {name} model")]
    LayoutModel {
        /// The model's published name.
        name: &'static str,
        /// Why it failed.
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    /// An embedding preset.
    #[error("Failed to download embedding model '{preset}'")]
    Embedding {
        /// The preset name.
        preset: String,
        /// Why it failed.
        source: crate::XbergError,
    },
    /// A reranker preset.
    #[error("Failed to download reranker model '{preset}'")]
    Reranker {
        /// The preset name.
        preset: String,
        /// Why it failed.
        source: crate::XbergError,
    },
    /// A sparse embedding preset.
    #[error("Failed to download sparse embedding model '{preset}'")]
    SparseEmbedding {
        /// The preset name.
        preset: String,
        /// Why it failed.
        source: crate::XbergError,
    },
    /// A late-interaction preset.
    #[error("Failed to download late-interaction model '{preset}'")]
    LateInteraction {
        /// The preset name.
        preset: String,
        /// Why it failed.
        source: crate::XbergError,
    },
    /// A Whisper model.
    #[error("Failed to download Whisper model '{model}'")]
    Whisper {
        /// The model's configuration name.
        model: &'static str,
        /// Why it failed.
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    /// A NER model.
    #[error("Failed to download NER model '{model}'")]
    Ner {
        /// The model name.
        model: String,
        /// Why it failed.
        source: crate::XbergError,
    },
}

/// The label of a warmed NER model. It names the model, never its Hugging Face cache path.
#[cfg(any(test, feature = "ner-onnx"))]
pub(crate) fn ner_warm_label(model: &str) -> String {
    format!("ner gliner ({model}) (Hugging Face cache)")
}

#[cfg(any(
    paddle_ocr,
    feature = "layout-detection",
    feature = "embeddings",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "transcription"
))]
fn record(models: &mut Vec<WarmedModel>, label: String, status: WarmStatus) {
    models.push(WarmedModel {
        label,
        status,
        path: None,
    });
}

/// The model managers [`warm`] drives.
trait ModelStore {
    #[cfg(paddle_ocr)]
    fn fetch_paddle_ocr(&mut self, dir: &PaddleOcrDir) -> crate::Result<()>;
    #[cfg(feature = "formula-recognition")]
    fn formula_cached(&mut self, dir: Option<&std::path::Path>) -> bool;
    #[cfg(feature = "formula-recognition")]
    fn fetch_formula(&mut self, dir: Option<&std::path::Path>) -> crate::Result<()>;
    /// Whether RT-DETR and TATR, in that order, are cached.
    #[cfg(feature = "layout-detection")]
    fn layout_cached(&mut self, dir: &std::path::Path) -> (bool, bool);
    #[cfg(feature = "layout-detection")]
    fn fetch_layout(&mut self, dir: &std::path::Path, all_tables: bool) -> Result<(), crate::layout::LayoutError>;
    #[cfg(feature = "layout-detection")]
    fn layout_model_cached(&mut self, dir: &std::path::Path, model: LayoutDetectionModel) -> bool;
    #[cfg(feature = "layout-detection")]
    fn fetch_layout_model(
        &mut self,
        dir: &std::path::Path,
        model: LayoutDetectionModel,
    ) -> Result<(), crate::layout::LayoutError>;
    #[cfg(feature = "embeddings")]
    fn fetch_embedding(&mut self, config: &crate::core::config::EmbeddingConfig) -> crate::Result<()>;
    #[cfg(feature = "reranker")]
    fn fetch_reranker(&mut self, config: &crate::core::config::RerankerConfig) -> crate::Result<()>;
    #[cfg(feature = "sparse-embeddings")]
    fn fetch_sparse_embedding(&mut self, config: &crate::core::config::SparseEmbeddingConfig) -> crate::Result<()>;
    #[cfg(feature = "late-interaction")]
    fn fetch_late_interaction(&mut self, config: &crate::core::config::LateInteractionConfig) -> crate::Result<()>;
    #[cfg(feature = "transcription")]
    fn fetch_whisper(
        &mut self,
        model: crate::core::config::WhisperModel,
        cache_dir: Option<&std::path::Path>,
    ) -> Result<(), crate::transcription::model::WhisperModelError>;
    #[cfg(feature = "ner-onnx")]
    fn fetch_ner(&mut self, model: &str, cache_dir: Option<PathBuf>) -> crate::Result<PathBuf>;
}

/// The managers of the models this build ships.
struct Installed;

impl ModelStore for Installed {
    #[cfg(paddle_ocr)]
    fn fetch_paddle_ocr(&mut self, dir: &PaddleOcrDir) -> crate::Result<()> {
        let manager = match dir {
            PaddleOcrDir::Default => crate::paddle_ocr::ModelManager::default(),
            PaddleOcrDir::At(dir) => crate::paddle_ocr::ModelManager::new(dir.clone()),
        };
        manager.ensure_all_models()
    }

    #[cfg(feature = "formula-recognition")]
    fn formula_cached(&mut self, dir: Option<&std::path::Path>) -> bool {
        crate::formula_recognition::models_cached_in(dir)
    }

    #[cfg(feature = "formula-recognition")]
    fn fetch_formula(&mut self, dir: Option<&std::path::Path>) -> crate::Result<()> {
        crate::formula_recognition::ensure_models_in(dir).map(|_| ())
    }

    #[cfg(feature = "layout-detection")]
    fn layout_cached(&mut self, dir: &std::path::Path) -> (bool, bool) {
        let manager = crate::layout::LayoutModelManager::new(Some(dir.to_path_buf()));
        (manager.is_rtdetr_cached(), manager.is_tatr_cached())
    }

    #[cfg(feature = "layout-detection")]
    fn fetch_layout(&mut self, dir: &std::path::Path, all_tables: bool) -> Result<(), crate::layout::LayoutError> {
        let manager = crate::layout::LayoutModelManager::new(Some(dir.to_path_buf()));
        if all_tables {
            manager.ensure_all_models()
        } else {
            manager.ensure_default_models()
        }
    }

    #[cfg(feature = "layout-detection")]
    fn layout_model_cached(&mut self, dir: &std::path::Path, model: LayoutDetectionModel) -> bool {
        let manager = crate::layout::LayoutModelManager::new(Some(dir.to_path_buf()));
        match model {
            LayoutDetectionModel::PpDocLayoutV3 => manager.is_pp_doclayout_v3_cached(),
            LayoutDetectionModel::PpDocLayoutV4 => manager.is_pp_doclayout_v4_cached(),
            LayoutDetectionModel::RtDetr => manager.is_rtdetr_cached(),
        }
    }

    #[cfg(feature = "layout-detection")]
    fn fetch_layout_model(
        &mut self,
        dir: &std::path::Path,
        model: LayoutDetectionModel,
    ) -> Result<(), crate::layout::LayoutError> {
        let manager = crate::layout::LayoutModelManager::new(Some(dir.to_path_buf()));
        match model {
            LayoutDetectionModel::PpDocLayoutV3 => manager.ensure_pp_doclayout_v3_model().map(|_| ()),
            LayoutDetectionModel::PpDocLayoutV4 => manager.ensure_pp_doclayout_v4_model().map(|_| ()),
            LayoutDetectionModel::RtDetr => Ok(()),
        }
    }

    #[cfg(feature = "embeddings")]
    fn fetch_embedding(&mut self, config: &crate::core::config::EmbeddingConfig) -> crate::Result<()> {
        crate::models::warm(crate::models::WarmTarget::Embedding(config))
    }

    #[cfg(feature = "reranker")]
    fn fetch_reranker(&mut self, config: &crate::core::config::RerankerConfig) -> crate::Result<()> {
        crate::models::warm(crate::models::WarmTarget::Reranker(config))
    }

    #[cfg(feature = "sparse-embeddings")]
    fn fetch_sparse_embedding(&mut self, config: &crate::core::config::SparseEmbeddingConfig) -> crate::Result<()> {
        crate::models::warm(crate::models::WarmTarget::SparseEmbedding(config))
    }

    #[cfg(feature = "late-interaction")]
    fn fetch_late_interaction(&mut self, config: &crate::core::config::LateInteractionConfig) -> crate::Result<()> {
        crate::models::warm(crate::models::WarmTarget::LateInteraction(config))
    }

    #[cfg(feature = "transcription")]
    fn fetch_whisper(
        &mut self,
        model: crate::core::config::WhisperModel,
        cache_dir: Option<&std::path::Path>,
    ) -> Result<(), crate::transcription::model::WhisperModelError> {
        crate::transcription::model::ensure_whisper_model(model, cache_dir, true, true).map(|_| ())
    }

    #[cfg(feature = "ner-onnx")]
    fn fetch_ner(&mut self, model: &str, cache_dir: Option<PathBuf>) -> crate::Result<PathBuf> {
        crate::text::ner::download_model(model, cache_dir)
    }
}

/// Fetch and verify the model sets `options` names: PaddleOCR, formula recognition, layout,
/// embeddings, rerankers, sparse embeddings, late interaction, Whisper, then NER. Blocking.
///
/// Tree-sitter grammars are not warmed here: fetching them is an operation of the CLI alone.
///
/// # Errors
///
/// A [`WarmError`] naming the first set that could not be fetched or loaded.
#[cfg_attr(alef, alef(skip))]
pub fn warm(options: &WarmOptions) -> Result<WarmReport, WarmError> {
    warm_with(options, &mut Installed)
}

/// Fetch the layout set `layout` names, then its additional model.
#[cfg(feature = "layout-detection")]
fn warm_layout(
    layout: &LayoutWarm,
    store: &mut impl ModelStore,
    models: &mut Vec<WarmedModel>,
) -> Result<(), WarmError> {
    let (rtdetr_cached, tatr_cached) = store.layout_cached(&layout.dir);
    let status = if rtdetr_cached && tatr_cached {
        WarmStatus::AlreadyCached
    } else {
        store
            .fetch_layout(&layout.dir, layout.set != LayoutSet::Default)
            .map_err(|error| WarmError::Layout(Box::new(error)))?;
        if rtdetr_cached || tatr_cached {
            WarmStatus::Available
        } else {
            WarmStatus::Downloaded
        }
    };
    let label = match layout.set {
        LayoutSet::Default | LayoutSet::Server => "layout (rtdetr, tatr)",
        LayoutSet::AllTables => "layout (rtdetr, tatr, slanet variants)",
    };
    record(models, label.to_string(), status);

    let extra = match layout.extra_model {
        Some(model @ LayoutDetectionModel::PpDocLayoutV3) => {
            Some((model, "PP-DocLayout-V3", "layout (pp_doc_layout_v3)"))
        }
        Some(model @ LayoutDetectionModel::PpDocLayoutV4) => {
            Some((model, "PP-DocLayout-V4", "layout (pp_doc_layout_v4)"))
        }
        Some(LayoutDetectionModel::RtDetr) | None => None,
    };
    if let Some((model, name, label)) = extra {
        let status = if store.layout_model_cached(&layout.dir, model) {
            WarmStatus::AlreadyCached
        } else {
            store
                .fetch_layout_model(&layout.dir, model)
                .map_err(|error| WarmError::LayoutModel {
                    name,
                    source: Box::new(error),
                })?;
            WarmStatus::Downloaded
        };
        record(models, label.to_string(), status);
    }
    Ok(())
}

// Every step is feature-gated, so a build without them reads neither argument. ~keep
#[allow(unused_variables, unused_mut)]
fn warm_with(options: &WarmOptions, store: &mut impl ModelStore) -> Result<WarmReport, WarmError> {
    let mut models: Vec<WarmedModel> = Vec::new();

    #[cfg(paddle_ocr)]
    if let Some(dir) = &options.paddle_ocr {
        store.fetch_paddle_ocr(dir).map_err(WarmError::PaddleOcr)?;
        record(&mut models, PADDLE_OCR_LABEL.to_string(), WarmStatus::Available);
    }

    #[cfg(feature = "formula-recognition")]
    if let Some(formula) = &options.formula {
        let was_cached = store.formula_cached(formula.dir.as_deref());
        if !was_cached || formula.verify_cached {
            store
                .fetch_formula(formula.dir.as_deref())
                .map_err(WarmError::FormulaRecognition)?;
        }
        let status = if was_cached {
            WarmStatus::AlreadyCached
        } else {
            WarmStatus::Downloaded
        };
        record(&mut models, FORMULA_LABEL.to_string(), status);
    }

    #[cfg(feature = "layout-detection")]
    if let Some(layout) = &options.layout {
        warm_layout(layout, store, &mut models)?;
    }

    #[cfg(feature = "embeddings")]
    for preset in &options.embedding_presets {
        let config = crate::core::config::EmbeddingConfig {
            model: crate::core::config::EmbeddingModelType::Preset { name: preset.clone() },
            cache_dir: options.embedding_cache_dir.clone(),
            show_download_progress: false,
            ..Default::default()
        };
        store.fetch_embedding(&config).map_err(|source| WarmError::Embedding {
            preset: preset.clone(),
            source,
        })?;
        record(&mut models, format!("embedding ({preset})"), WarmStatus::Available);
    }

    #[cfg(feature = "reranker")]
    for preset in &options.reranker_presets {
        let config = crate::core::config::RerankerConfig {
            model: crate::core::config::RerankerModelType::Preset { name: preset.clone() },
            cache_dir: options.hf_cache_dir.clone(),
            show_download_progress: false,
            ..Default::default()
        };
        store.fetch_reranker(&config).map_err(|source| WarmError::Reranker {
            preset: preset.clone(),
            source,
        })?;
        record(&mut models, format!("reranker ({preset})"), WarmStatus::Available);
    }

    #[cfg(feature = "sparse-embeddings")]
    for preset in &options.sparse_embedding_presets {
        let config = crate::core::config::SparseEmbeddingConfig {
            model: crate::core::config::SparseEmbeddingModelType::Preset { name: preset.clone() },
            cache_dir: options.hf_cache_dir.clone(),
            show_download_progress: false,
            ..Default::default()
        };
        store
            .fetch_sparse_embedding(&config)
            .map_err(|source| WarmError::SparseEmbedding {
                preset: preset.clone(),
                source,
            })?;
        record(
            &mut models,
            format!("sparse embedding ({preset})"),
            WarmStatus::Available,
        );
    }

    #[cfg(feature = "late-interaction")]
    for preset in &options.late_interaction_presets {
        let config = crate::core::config::LateInteractionConfig {
            model: crate::core::config::LateInteractionModelType::Preset { name: preset.clone() },
            cache_dir: options.hf_cache_dir.clone(),
            show_download_progress: false,
            ..Default::default()
        };
        store
            .fetch_late_interaction(&config)
            .map_err(|source| WarmError::LateInteraction {
                preset: preset.clone(),
                source,
            })?;
        record(
            &mut models,
            format!("late interaction ({preset})"),
            WarmStatus::Available,
        );
    }

    #[cfg(feature = "transcription")]
    for &model in &options.whisper_models {
        let name = whisper_name(model);
        store
            .fetch_whisper(model, options.hf_cache_dir.as_deref())
            .map_err(|source| WarmError::Whisper {
                model: name,
                source: Box::new(source),
            })?;
        record(&mut models, format!("whisper ({name})"), WarmStatus::Available);
    }

    #[cfg(feature = "ner-onnx")]
    for model in &options.ner_models {
        let path = store
            .fetch_ner(model, options.ner_cache_dir.clone())
            .map_err(|source| WarmError::Ner {
                model: model.clone(),
                source,
            })?;
        models.push(WarmedModel {
            label: ner_warm_label(model),
            status: WarmStatus::Available,
            path: Some(path),
        });
    }

    Ok(WarmReport { models })
}

#[cfg(test)]
// A build with a single model family has nothing left for `..Default::default()` to fill. ~keep
#[allow(clippy::needless_update)]
mod tests {
    use super::*;

    /// A store that fetches nothing and notes what it was asked for.
    #[derive(Default)]
    #[allow(dead_code)] // each field is read by the feature-gated steps
    struct Staged {
        cached: bool,
        calls: Vec<String>,
    }

    impl ModelStore for Staged {
        #[cfg(paddle_ocr)]
        fn fetch_paddle_ocr(&mut self, dir: &PaddleOcrDir) -> crate::Result<()> {
            self.calls.push(format!("paddle {dir:?}"));
            Ok(())
        }

        #[cfg(feature = "formula-recognition")]
        fn formula_cached(&mut self, _dir: Option<&std::path::Path>) -> bool {
            self.cached
        }

        #[cfg(feature = "formula-recognition")]
        fn fetch_formula(&mut self, _dir: Option<&std::path::Path>) -> crate::Result<()> {
            self.calls.push("formula".to_string());
            Ok(())
        }

        #[cfg(feature = "layout-detection")]
        fn layout_cached(&mut self, _dir: &std::path::Path) -> (bool, bool) {
            (self.cached, self.cached)
        }

        #[cfg(feature = "layout-detection")]
        fn fetch_layout(&mut self, _dir: &std::path::Path, all_tables: bool) -> Result<(), crate::layout::LayoutError> {
            self.calls.push(format!("layout all_tables={all_tables}"));
            Ok(())
        }

        #[cfg(feature = "layout-detection")]
        fn layout_model_cached(&mut self, _dir: &std::path::Path, _model: LayoutDetectionModel) -> bool {
            self.cached
        }

        #[cfg(feature = "layout-detection")]
        fn fetch_layout_model(
            &mut self,
            _dir: &std::path::Path,
            model: LayoutDetectionModel,
        ) -> Result<(), crate::layout::LayoutError> {
            self.calls.push(format!("layout model {model:?}"));
            Ok(())
        }

        #[cfg(feature = "embeddings")]
        fn fetch_embedding(&mut self, config: &crate::core::config::EmbeddingConfig) -> crate::Result<()> {
            self.calls.push(format!("embedding {:?}", config.cache_dir));
            Ok(())
        }

        #[cfg(feature = "reranker")]
        fn fetch_reranker(&mut self, config: &crate::core::config::RerankerConfig) -> crate::Result<()> {
            self.calls.push(format!("reranker {:?}", config.cache_dir));
            Ok(())
        }

        #[cfg(feature = "sparse-embeddings")]
        fn fetch_sparse_embedding(&mut self, config: &crate::core::config::SparseEmbeddingConfig) -> crate::Result<()> {
            self.calls.push(format!("sparse {:?}", config.cache_dir));
            Ok(())
        }

        #[cfg(feature = "late-interaction")]
        fn fetch_late_interaction(&mut self, config: &crate::core::config::LateInteractionConfig) -> crate::Result<()> {
            self.calls.push(format!("late interaction {:?}", config.cache_dir));
            Ok(())
        }

        #[cfg(feature = "transcription")]
        fn fetch_whisper(
            &mut self,
            model: crate::core::config::WhisperModel,
            cache_dir: Option<&std::path::Path>,
        ) -> Result<(), crate::transcription::model::WhisperModelError> {
            self.calls.push(format!("whisper {model:?} {cache_dir:?}"));
            Ok(())
        }

        #[cfg(feature = "ner-onnx")]
        fn fetch_ner(&mut self, model: &str, cache_dir: Option<PathBuf>) -> crate::Result<PathBuf> {
            self.calls.push(format!("ner {model} {cache_dir:?}"));
            Ok(PathBuf::from("/cache/hub/ner"))
        }
    }

    #[cfg(any(
        paddle_ocr,
        feature = "layout-detection",
        feature = "formula-recognition",
        feature = "embeddings",
        feature = "ner-onnx",
        all(
            feature = "reranker",
            feature = "sparse-embeddings",
            feature = "late-interaction",
            feature = "transcription"
        )
    ))]
    fn run(options: &WarmOptions, cached: bool) -> (Vec<(String, WarmStatus)>, Vec<String>) {
        let mut store = Staged {
            cached,
            calls: Vec::new(),
        };
        let report = warm_with(options, &mut store).expect("a staged store does not fail");
        let models = report.models.into_iter().map(|m| (m.label, m.status)).collect();
        (models, store.calls)
    }

    #[cfg(paddle_ocr)]
    #[test]
    fn paddle_ocr_is_warmed_where_extraction_reads_it() {
        let dir = match WarmOptions::for_extraction(None).paddle_ocr {
            Some(PaddleOcrDir::Default) => hf_hub::resolve_cache_dir(),
            Some(PaddleOcrDir::At(dir)) => dir,
            None => panic!("PaddleOCR must be selected"),
        };
        let read = crate::PaddleOcrConfig::new("en")
            .checked_cache_dir()
            .expect("the default directory resolves");

        assert_eq!(dir, read);
    }

    #[cfg(feature = "formula-recognition")]
    #[test]
    fn formula_models_are_warmed_where_extraction_reads_them() {
        let formula = WarmOptions::for_extraction(None)
            .formula
            .expect("formula must be selected");

        assert_eq!(formula.dir, None);
    }

    #[cfg(feature = "layout-detection")]
    #[test]
    fn layout_models_are_warmed_where_extraction_reads_them() {
        let layout = WarmOptions::for_extraction(None)
            .layout
            .expect("layout must be selected");

        assert_eq!(layout.dir, crate::cache_dir::resolve_cache_dir("layout"));
    }

    #[cfg(all(feature = "embeddings", any(feature = "api", feature = "mcp")))]
    #[test]
    fn a_server_warm_uses_the_default_embedding_directory() {
        let options = WarmOptions::for_server_request(&ServerWarmRequest {
            embedding_model: Some("fast"),
            ..Default::default()
        })
        .expect("a known preset");

        assert_eq!(options.embedding_presets, ["fast"]);
        assert_eq!(
            options.embedding_cache_dir,
            crate::core::config::EmbeddingConfig::default().cache_dir
        );
    }

    #[cfg(all(feature = "formula-recognition", any(feature = "api", feature = "mcp")))]
    #[test]
    fn a_server_warm_fetches_and_verifies_the_formula_models() {
        let formula = WarmOptions::for_server_request(&ServerWarmRequest::default())
            .expect("a request naming no extra model")
            .formula
            .expect("formula must be selected");

        assert!(formula.verify_cached);
    }

    #[test]
    fn empty_options_warm_nothing() {
        let report = warm_with(&WarmOptions::default(), &mut Staged::default()).expect("nothing to fail");

        assert_eq!(report, WarmReport::default());
    }

    #[test]
    fn a_ner_label_names_the_model_without_its_cache_path() {
        assert_eq!(
            ner_warm_label("gliner-small"),
            "ner gliner (gliner-small) (Hugging Face cache)"
        );
    }

    #[cfg(paddle_ocr)]
    #[test]
    fn paddle_ocr_is_reported_as_available_from_the_named_directory() {
        let options = WarmOptions {
            paddle_ocr: Some(PaddleOcrDir::At(PathBuf::from("/cache/paddle-ocr"))),
            ..Default::default()
        };

        let (models, calls) = run(&options, true);

        assert_eq!(
            models,
            [(
                "paddle-ocr v2 (server+mobile det, cls, doc_ori, unified+per-script rec)".to_string(),
                WarmStatus::Available
            )]
        );
        assert_eq!(calls, ["paddle At(\"/cache/paddle-ocr\")"]);
    }

    #[cfg(feature = "formula-recognition")]
    #[test]
    fn a_cached_formula_set_is_fetched_again_only_to_verify_it() {
        for (verify_cached, expected_calls) in [(true, vec!["formula"]), (false, vec![])] {
            let options = WarmOptions {
                formula: Some(FormulaWarm {
                    dir: Some(PathBuf::from("/cache/formula-recognition")),
                    verify_cached,
                }),
                ..Default::default()
            };

            let (models, calls) = run(&options, true);

            assert_eq!(
                models,
                [("formula-recognition (latex_ocr)".to_string(), WarmStatus::AlreadyCached)]
            );
            assert_eq!(calls, expected_calls);
        }
    }

    #[cfg(feature = "layout-detection")]
    fn layout_options(set: LayoutSet, extra_model: Option<LayoutDetectionModel>) -> WarmOptions {
        WarmOptions {
            layout: Some(LayoutWarm {
                dir: PathBuf::from("/cache/layout"),
                set,
                extra_model,
            }),
            ..Default::default()
        }
    }

    #[cfg(feature = "layout-detection")]
    #[test]
    fn layout_labels_and_fetches_follow_the_front_ends_set() {
        let cases = [
            (LayoutSet::Server, "layout (rtdetr, tatr)", "layout all_tables=true"),
            (LayoutSet::Default, "layout (rtdetr, tatr)", "layout all_tables=false"),
            (
                LayoutSet::AllTables,
                "layout (rtdetr, tatr, slanet variants)",
                "layout all_tables=true",
            ),
        ];
        for (set, label, call) in cases {
            let (models, calls) = run(&layout_options(set, None), false);
            assert_eq!(models, [(label.to_string(), WarmStatus::Downloaded)]);
            assert_eq!(calls, [call]);

            let (models, calls) = run(&layout_options(set, None), true);
            assert_eq!(models, [(label.to_string(), WarmStatus::AlreadyCached)]);
            assert_eq!(calls, Vec::<String>::new());
        }
    }

    #[cfg(feature = "layout-detection")]
    #[test]
    fn a_selected_pp_doclayout_model_is_fetched_beside_the_set() {
        let options = layout_options(LayoutSet::Default, Some(LayoutDetectionModel::PpDocLayoutV4));

        let (models, calls) = run(&options, false);

        assert_eq!(
            models,
            [
                ("layout (rtdetr, tatr)".to_string(), WarmStatus::Downloaded),
                ("layout (pp_doc_layout_v4)".to_string(), WarmStatus::Downloaded),
            ]
        );
        assert_eq!(calls, ["layout all_tables=false", "layout model PpDocLayoutV4"]);
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn embedding_presets_are_fetched_into_the_named_directory() {
        let options = WarmOptions {
            embedding_presets: vec!["fast".to_string()],
            embedding_cache_dir: Some(PathBuf::from("/cache/embeddings")),
            ..Default::default()
        };

        let (models, calls) = run(&options, false);

        assert_eq!(models, [("embedding (fast)".to_string(), WarmStatus::Available)]);
        assert_eq!(calls, ["embedding Some(\"/cache/embeddings\")"]);
    }

    #[cfg(feature = "ner-onnx")]
    #[test]
    fn ner_models_are_reported_by_name() {
        let options = WarmOptions {
            ner_models: vec!["gliner-small".to_string()],
            ..Default::default()
        };

        let (models, calls) = run(&options, false);

        assert_eq!(
            models,
            [(
                "ner gliner (gliner-small) (Hugging Face cache)".to_string(),
                WarmStatus::Available
            )]
        );
        assert_eq!(calls, ["ner gliner-small None"]);
    }

    #[cfg(feature = "ner-onnx")]
    #[test]
    fn a_ner_model_is_fetched_into_the_named_cache() {
        let options = WarmOptions {
            ner_models: vec!["gliner_small-v2.5".to_string()],
            ner_cache_dir: Some(PathBuf::from("/hf")),
            ..Default::default()
        };
        let mut store = Staged::default();

        let report = warm_with(&options, &mut store).expect("a staged store does not fail");

        assert_eq!(
            report.models,
            [WarmedModel {
                label: "ner gliner (gliner_small-v2.5) (Hugging Face cache)".to_string(),
                status: WarmStatus::Available,
                path: Some(PathBuf::from("/cache/hub/ner")),
            }]
        );
        assert_eq!(store.calls, ["ner gliner_small-v2.5 Some(\"/hf\")"]);
    }

    #[cfg(all(
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    ))]
    #[test]
    fn retrieval_and_whisper_selections_are_warmed_in_order() {
        let options = WarmOptions {
            reranker_presets: vec!["balanced".to_string()],
            sparse_embedding_presets: vec!["splade".to_string()],
            late_interaction_presets: vec!["colbert".to_string()],
            whisper_models: vec![crate::core::config::WhisperModel::LargeV3],
            hf_cache_dir: Some(PathBuf::from("/hf")),
            ..Default::default()
        };

        let (models, calls) = run(&options, false);

        assert_eq!(
            models,
            [
                ("reranker (balanced)".to_string(), WarmStatus::Available),
                ("sparse embedding (splade)".to_string(), WarmStatus::Available),
                ("late interaction (colbert)".to_string(), WarmStatus::Available),
                ("whisper (large_v3)".to_string(), WarmStatus::Available),
            ]
        );
        assert_eq!(
            calls,
            [
                "reranker Some(\"/hf\")",
                "sparse Some(\"/hf\")",
                "late interaction Some(\"/hf\")",
                "whisper LargeV3 Some(\"/hf\")",
            ]
        );
    }

    #[cfg(feature = "transcription")]
    #[test]
    #[ignore = "network: downloads the pinned Whisper Tiny files from Hugging Face into an empty cache"]
    fn warming_whisper_tiny_fetches_every_manifest_file() {
        use crate::core::config::WhisperModel;
        use crate::models::ModelFamily;
        use crate::transcription::model::{hf_repo, hf_revision};

        let cache = tempfile::tempdir().expect("temporary Hugging Face cache");
        let model = WhisperModel::Tiny;
        let repo = hf_repo(model);
        let revision = hf_revision(model);
        let entries: Vec<_> = crate::models::manifest()
            .into_iter()
            .filter(|entry| entry.family == ModelFamily::Whisper && entry.repo == repo && entry.revision == revision)
            .collect();
        assert_eq!(entries.len(), 5, "the registry must list the complete Tiny model");

        let report = warm(&WarmOptions {
            whisper_models: vec![model],
            hf_cache_dir: Some(cache.path().to_path_buf()),
            ..Default::default()
        })
        .expect("warm the pinned model into the requested cache");
        let [warmed] = report.models.as_slice() else {
            panic!("expected exactly one warmed model");
        };
        assert_eq!(warmed.label, "whisper (tiny)");
        assert_eq!(warmed.status, WarmStatus::Available);

        let snapshot = cache
            .path()
            .join(format!("models--{}", repo.replace('/', "--")))
            .join("snapshots")
            .join(revision);
        for entry in entries {
            let path = snapshot.join(entry.relative_path);
            let metadata = path
                .metadata()
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            assert!(metadata.is_file(), "{}", path.display());
            assert_eq!(metadata.len(), entry.size_bytes, "{}", path.display());
        }
    }

    #[cfg(all(feature = "transcription", any(feature = "api", feature = "mcp")))]
    #[test]
    fn a_server_warm_selects_whisper_models_by_their_configuration_names() {
        for model in WHISPER_MODELS {
            assert_eq!(
                serde_json::to_value(model).expect("serializes"),
                serde_json::json!(whisper_name(model))
            );
        }
        let options = WarmOptions::for_server_request(&ServerWarmRequest {
            whisper_model: Some("base"),
            ..Default::default()
        })
        .expect("a known model");
        assert_eq!(options.whisper_models, [crate::core::config::WhisperModel::Base]);

        let error = WarmOptions::for_server_request(&ServerWarmRequest {
            whisper_model: Some("huge"),
            ..Default::default()
        })
        .expect_err("an unknown model");
        assert_eq!(
            error.to_string(),
            "Validation error: Unknown Whisper model 'huge'. Available: tiny, base, small, medium, large_v3"
        );
    }

    #[cfg(all(feature = "reranker", any(feature = "api", feature = "mcp")))]
    #[test]
    fn a_server_warm_selects_reranker_presets() {
        let one = WarmOptions::for_server_request(&ServerWarmRequest {
            reranker_model: Some("balanced"),
            ..Default::default()
        })
        .expect("a known preset");
        assert_eq!(one.reranker_presets, ["balanced"]);

        let all = WarmOptions::for_server_request(&ServerWarmRequest {
            all_reranker_models: true,
            ..Default::default()
        })
        .expect("every preset");
        let catalog: Vec<String> = crate::reranking::RERANKER_PRESETS
            .iter()
            .map(|preset| preset.name.clone())
            .collect();
        assert_eq!(all.reranker_presets, catalog);
    }
}
