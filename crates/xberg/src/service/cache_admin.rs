//! Model cache warm-up shared by the REST API, the MCP server and the CLI.
//!
//! A front end says which model families to fetch and where, and words the result and the errors.

#[cfg(any(paddle_ocr, feature = "layout-detection", feature = "embeddings"))]
use std::path::{Path, PathBuf};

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
    /// GLiNER NER models to fetch into the Hugging Face cache.
    #[cfg(feature = "ner-onnx")]
    pub ner_models: Vec<String>,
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
    /// A validation error for an unknown embedding preset or a request for embeddings in a build
    /// without them, and a missing-dependency error for NER in a build without it.
    #[cfg(any(feature = "api", feature = "mcp"))]
    pub(crate) fn for_server_request(
        all_embeddings: bool,
        embedding_model: Option<&str>,
        ner: bool,
        ner_model: Option<&str>,
        all_ner_models: bool,
    ) -> crate::Result<Self> {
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
        if all_embeddings {
            options.embedding_presets = crate::embeddings::EMBEDDING_PRESETS
                .iter()
                .map(|preset| preset.name.clone())
                .collect();
        } else if let Some(name) = embedding_model {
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
        if all_embeddings || embedding_model.is_some() {
            return Err(crate::XbergError::validation(
                "Embedding model warming requires the 'embeddings' feature to be enabled",
            ));
        }

        #[cfg(feature = "ner-onnx")]
        if ner || all_ner_models || ner_model.is_some() {
            options.ner_models = if all_ner_models {
                crate::text::ner::known_models().iter().map(|s| s.to_string()).collect()
            } else if let Some(name) = ner_model {
                vec![name.to_string()]
            } else {
                vec![crate::text::ner::default_model_name().to_string()]
            };
        }

        #[cfg(not(feature = "ner-onnx"))]
        if ner || all_ner_models || ner_model.is_some() {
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
    feature = "ner-onnx"
))]
fn record(models: &mut Vec<WarmedModel>, label: String, status: WarmStatus) {
    models.push(WarmedModel { label, status });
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
    #[cfg(feature = "ner-onnx")]
    fn fetch_ner(&mut self, model: &str) -> crate::Result<()>;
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

    #[cfg(feature = "ner-onnx")]
    fn fetch_ner(&mut self, model: &str) -> crate::Result<()> {
        crate::text::ner::download_model(model, None).map(|_| ())
    }
}

/// Fetch and verify the model sets `options` names: PaddleOCR, formula recognition, layout,
/// embeddings, then NER. Blocking.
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

    #[cfg(feature = "ner-onnx")]
    for model in &options.ner_models {
        store.fetch_ner(model).map_err(|source| WarmError::Ner {
            model: model.clone(),
            source,
        })?;
        record(&mut models, ner_warm_label(model), WarmStatus::Available);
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

        #[cfg(feature = "ner-onnx")]
        fn fetch_ner(&mut self, model: &str) -> crate::Result<()> {
            self.calls.push(format!("ner {model}"));
            Ok(())
        }
    }

    #[cfg(any(
        paddle_ocr,
        feature = "layout-detection",
        feature = "embeddings",
        feature = "ner-onnx"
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
        let options = WarmOptions::for_server_request(false, Some("fast"), false, None, false).expect("a known preset");

        assert_eq!(options.embedding_presets, ["fast"]);
        assert_eq!(
            options.embedding_cache_dir,
            crate::core::config::EmbeddingConfig::default().cache_dir
        );
    }

    #[cfg(all(feature = "formula-recognition", any(feature = "api", feature = "mcp")))]
    #[test]
    fn a_server_warm_fetches_and_verifies_the_formula_models() {
        let formula = WarmOptions::for_server_request(false, None, false, None, false)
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
        assert_eq!(calls, ["ner gliner-small"]);
    }
}
