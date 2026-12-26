//! The pinned model files xberg can download, listed for every compiled model family.

/// `<repository>\t<path>\t<bytes>` for the pinned files whose checksum manifests carry no size.
#[allow(dead_code)] // read only by feature-gated families
const SIZES: &str = include_str!("sizes.tsv");

/// The model family a manifest entry belongs to.
#[cfg_attr(alef, alef(skip))]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFamily {
    /// PaddleOCR detection, classification, recognition and orientation.
    PaddleOcr,
    /// Layout detection and table structure.
    Layout,
    /// Formula recognition (LaTeX-OCR).
    FormulaRecognition,
    /// Tesseract language data.
    Tessdata,
    /// GLiNER named entity recognition.
    Gliner,
    /// Dense embeddings.
    Embedding,
    /// Cross-encoder reranking.
    Reranker,
    /// Sparse (SPLADE) embeddings.
    SparseEmbedding,
    /// Late-interaction (multi-vector) embeddings.
    LateInteraction,
    /// Whisper transcription.
    Whisper,
    /// Candle OCR backends.
    CandleOcr,
    /// Local text classification.
    LocalClassification,
    /// Local image captioning.
    LocalCaptioning,
}

/// One pinned model file.
#[cfg_attr(alef, alef(skip))]
#[non_exhaustive]
#[derive(Debug, Clone, serde::Serialize)]
pub struct ModelManifestEntry {
    /// The family that loads the file.
    pub family: ModelFamily,
    /// The upstream repository, as `<owner>/<name>` on the host named by `source_url`.
    pub repo: String,
    /// The pinned revision or release tag of `repo`.
    pub revision: String,
    /// Path of the file relative to the repository, not to any local cache.
    ///
    /// Tesseract's `frk` language pack is the `deu_latf.traineddata` file and has no entry of its own.
    pub relative_path: String,
    /// Expected SHA-256 checksum.
    pub sha256: String,
    /// Expected file size in bytes.
    pub size_bytes: u64,
    /// URL the file is downloaded from.
    pub source_url: String,
}

/// The size `sizes.tsv` records for a file, or 0 when it records none, which the tests reject.
#[allow(dead_code)] // called only by feature-gated families
fn pinned_size(repo: &str, path: &str) -> u64 {
    SIZES
        .lines()
        .find_map(|line| {
            let mut fields = line.split('\t');
            (fields.next() == Some(repo) && fields.next() == Some(path))
                .then(|| fields.next()?.parse().ok())
                .flatten()
        })
        .unwrap_or(0)
}

/// The entry of a file on the Hugging Face Hub.
#[allow(dead_code)] // called only by feature-gated families
fn hub_entry(
    family: ModelFamily,
    repo: &str,
    revision: &str,
    path: &str,
    sha256: String,
    size_bytes: u64,
) -> ModelManifestEntry {
    ModelManifestEntry {
        family,
        repo: repo.to_string(),
        revision: revision.to_string(),
        relative_path: path.to_string(),
        sha256,
        size_bytes,
        source_url: format!("https://huggingface.co/{repo}/resolve/{revision}/{path}"),
    }
}

/// The entries of every file a retrieval module's `presets.sha256sum` pins.
#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        feature = "embeddings",
        feature = "static-embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    )
))]
fn preset_entries(
    family: ModelFamily,
    repo: &'static str,
    revision: &'static str,
    checksums: &str,
) -> impl Iterator<Item = ModelManifestEntry> {
    crate::models::download::parse_sha256_manifest(checksums)
        .unwrap_or_default()
        .into_iter()
        .map(move |(path, sha256)| hub_entry(family, repo, revision, &path, sha256, pinned_size(repo, &path)))
}

/// The files of the built-in retrieval presets.
#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        feature = "embeddings",
        feature = "static-embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    )
))]
fn retrieval_entries() -> Vec<ModelManifestEntry> {
    #[allow(unused_mut)]
    let mut entries: Vec<ModelManifestEntry> = Vec::new();

    #[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
    entries.extend(preset_entries(
        ModelFamily::Embedding,
        "xberg-io/embedding-models",
        crate::embeddings::EMBEDDING_MODEL_REVISION,
        crate::embeddings::EMBEDDING_SHA256_MANIFEST,
    ));

    #[cfg(feature = "reranker")]
    entries.extend(preset_entries(
        ModelFamily::Reranker,
        "xberg-io/reranker-models",
        crate::reranking::RERANKER_MODEL_REVISION,
        crate::reranking::RERANKER_SHA256_MANIFEST,
    ));

    #[cfg(feature = "sparse-embeddings")]
    entries.extend(preset_entries(
        ModelFamily::SparseEmbedding,
        "xberg-io/sparse-embeddings",
        crate::sparse_embeddings::SPARSE_EMBEDDING_REVISION,
        crate::sparse_embeddings::SPARSE_EMBEDDING_SHA256_MANIFEST,
    ));

    #[cfg(feature = "late-interaction")]
    entries.extend(preset_entries(
        ModelFamily::LateInteraction,
        "xberg-io/late-interaction-models",
        crate::late_interaction::LATE_INTERACTION_REVISION,
        crate::late_interaction::LATE_INTERACTION_SHA256_MANIFEST,
    ));

    entries
}

/// The files of every Whisper model.
#[cfg(feature = "transcription")]
fn whisper_entries() -> impl Iterator<Item = ModelManifestEntry> {
    use crate::core::config::transcription::WhisperModel;
    use crate::transcription::model;

    [
        WhisperModel::Tiny,
        WhisperModel::Base,
        WhisperModel::Small,
        WhisperModel::Medium,
        WhisperModel::LargeV3,
    ]
    .into_iter()
    .flat_map(|whisper| {
        let repo = model::hf_repo(whisper);
        model::remote_paths(whisper).map(move |path| {
            let sha256 = model::pinned_sha256(whisper, path).unwrap_or_default();
            hub_entry(
                ModelFamily::Whisper,
                repo,
                model::hf_revision(whisper),
                path,
                sha256,
                pinned_size(repo, path),
            )
        })
    })
}

/// The files of the checksum-pinned Candle OCR releases.
#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        feature = "candle-trocr",
        feature = "candle-paddleocr-vl",
        feature = "candle-glm-ocr",
        feature = "candle-deepseek-ocr"
    )
))]
fn candle_entries() -> Vec<ModelManifestEntry> {
    let entry = |repo: &str, revision: &str, path: &str, sha256: &str| {
        hub_entry(
            ModelFamily::CandleOcr,
            repo,
            revision,
            path,
            sha256.to_string(),
            pinned_size(repo, path),
        )
    };
    #[allow(unused_mut)]
    let mut entries: Vec<ModelManifestEntry> = Vec::new();

    #[cfg(feature = "candle-trocr")]
    entries.extend(
        xberg_candle_ocr::models::trocr::pinned_artifacts()
            .iter()
            .map(|file| entry(file.repo_id, file.revision, file.filename, file.sha256)),
    );

    #[cfg(feature = "candle-glm-ocr")]
    entries.extend(
        xberg_candle_ocr::models::glm_ocr::pinned_artifacts()
            .iter()
            .map(|file| entry(file.repo_id, file.revision, file.filename, file.sha256)),
    );

    #[cfg(any(feature = "candle-paddleocr-vl", feature = "candle-deepseek-ocr"))]
    entries.extend(
        crate::candle_ocr::model_stager::pinned_files()
            .iter()
            .map(|file| entry(file.repo, file.revision, &file.filename, &file.sha256)),
    );

    entries
}

/// The files of the staged candidate models of `task`, from the candidate inventory.
#[cfg(all(
    not(target_arch = "wasm32"),
    any(feature = "classification-onnx", feature = "captioning-onnx")
))]
fn candidate_entries(
    family: ModelFamily,
    task: crate::candidate_models::CandidateTask,
) -> impl Iterator<Item = ModelManifestEntry> {
    task.models()
        .into_iter()
        .flat_map(|model| model.files().unwrap_or_default())
        .map(move |file| {
            hub_entry(
                family,
                &file.repository,
                &file.revision,
                &file.path,
                file.sha256,
                file.size_bytes,
            )
        })
}

/// The pinned files of every model family compiled into this build.
#[cfg_attr(alef, alef(skip))]
#[must_use]
pub fn manifest() -> Vec<ModelManifestEntry> {
    #[allow(unused_mut)]
    let mut entries = Vec::new();

    #[cfg(paddle_ocr)]
    entries.extend(crate::paddle_ocr::ModelManager::manifest());

    #[cfg(all(layout_detection, not(target_arch = "wasm32")))]
    entries.extend(crate::layout::LayoutModelManager::manifest());

    #[cfg(feature = "formula-recognition")]
    entries.extend(crate::formula_recognition::manifest());

    #[cfg(feature = "ocr")]
    entries.extend(crate::ocr::TessdataManager::manifest());

    #[cfg(feature = "ner-onnx")]
    entries.extend(crate::text::ner::manifest());

    #[cfg(all(
        not(target_arch = "wasm32"),
        any(
            feature = "embeddings",
            feature = "static-embeddings",
            feature = "reranker",
            feature = "sparse-embeddings",
            feature = "late-interaction"
        )
    ))]
    entries.extend(retrieval_entries());

    #[cfg(feature = "transcription")]
    entries.extend(whisper_entries());

    #[cfg(all(
        not(target_arch = "wasm32"),
        any(
            feature = "candle-trocr",
            feature = "candle-paddleocr-vl",
            feature = "candle-glm-ocr",
            feature = "candle-deepseek-ocr"
        )
    ))]
    entries.extend(candle_entries());

    #[cfg(all(not(target_arch = "wasm32"), feature = "classification-onnx"))]
    entries.extend(candidate_entries(
        ModelFamily::LocalClassification,
        crate::candidate_models::CandidateTask::ZeroShotClassification,
    ));

    #[cfg(all(not(target_arch = "wasm32"), feature = "captioning-onnx"))]
    entries.extend(candidate_entries(
        ModelFamily::LocalCaptioning,
        crate::candidate_models::CandidateTask::ImageCaptioning,
    ));

    entries
}

/// A retrieval model to download and load ahead of its first use.
#[cfg(any(
    feature = "embeddings",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction"
))]
#[cfg_attr(alef, alef(skip))]
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub enum WarmTarget<'a> {
    /// A dense embedding model.
    #[cfg(feature = "embeddings")]
    Embedding(&'a crate::core::config::EmbeddingConfig),
    /// A cross-encoder reranker.
    #[cfg(feature = "reranker")]
    Reranker(&'a crate::core::config::RerankerConfig),
    /// A sparse (SPLADE) embedding model.
    #[cfg(feature = "sparse-embeddings")]
    SparseEmbedding(&'a crate::core::config::SparseEmbeddingConfig),
    /// A late-interaction (multi-vector) embedding model.
    #[cfg(feature = "late-interaction")]
    LateInteraction(&'a crate::core::config::LateInteractionConfig),
}

/// Download and load the model `target` configures, so that the first request with the same
/// configuration finds its engine already built.
///
/// # Errors
///
/// - [`crate::XbergError::Validation`] for a hosted (`Llm`) or `Plugin` model, which has nothing
///   local to load.
/// - Any error the first request would return while resolving, downloading or loading the model.
#[cfg(any(
    feature = "embeddings",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction"
))]
#[cfg_attr(alef, alef(skip))]
pub fn warm(target: WarmTarget<'_>) -> crate::Result<()> {
    match target {
        #[cfg(feature = "embeddings")]
        WarmTarget::Embedding(config) => crate::embeddings::warm_embedding_config(config),
        #[cfg(feature = "reranker")]
        WarmTarget::Reranker(config) => crate::reranking::warm_engine(config),
        #[cfg(feature = "sparse-embeddings")]
        WarmTarget::SparseEmbedding(config) => crate::sparse_embeddings::warm_engine(config),
        #[cfg(feature = "late-interaction")]
        WarmTarget::LateInteraction(config) => crate::late_interaction::warm_engine(config),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_entry_is_pinned_and_repository_relative() {
        for entry in manifest() {
            assert_eq!(entry.sha256.len(), 64, "{entry:?}");
            assert!(entry.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()), "{entry:?}");
            assert!(!entry.repo.is_empty(), "{entry:?}");
            assert!(!entry.revision.is_empty(), "{entry:?}");
            assert!(entry.size_bytes > 0, "{entry:?}");
            assert!(!entry.relative_path.starts_with("models--"), "{entry:?}");
            assert!(!entry.relative_path.starts_with('/'), "{entry:?}");
            assert!(entry.source_url.contains(&entry.repo), "{entry:?}");
            assert!(entry.source_url.contains(&entry.revision), "{entry:?}");
        }
    }

    #[test]
    #[allow(clippy::vec_init_then_push)] // each push is feature-gated
    fn lists_exactly_the_compiled_families() {
        #[allow(unused_mut)]
        let mut expected: Vec<ModelFamily> = Vec::new();
        #[cfg(paddle_ocr)]
        expected.push(ModelFamily::PaddleOcr);
        #[cfg(all(layout_detection, not(target_arch = "wasm32")))]
        expected.push(ModelFamily::Layout);
        #[cfg(feature = "formula-recognition")]
        expected.push(ModelFamily::FormulaRecognition);
        #[cfg(feature = "ocr")]
        expected.push(ModelFamily::Tessdata);
        #[cfg(feature = "ner-onnx")]
        expected.push(ModelFamily::Gliner);
        #[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
        expected.push(ModelFamily::Embedding);
        #[cfg(feature = "reranker")]
        expected.push(ModelFamily::Reranker);
        #[cfg(feature = "sparse-embeddings")]
        expected.push(ModelFamily::SparseEmbedding);
        #[cfg(feature = "late-interaction")]
        expected.push(ModelFamily::LateInteraction);
        #[cfg(feature = "transcription")]
        expected.push(ModelFamily::Whisper);
        #[cfg(any(
            feature = "candle-trocr",
            feature = "candle-paddleocr-vl",
            feature = "candle-glm-ocr",
            feature = "candle-deepseek-ocr"
        ))]
        expected.push(ModelFamily::CandleOcr);
        #[cfg(feature = "classification-onnx")]
        expected.push(ModelFamily::LocalClassification);
        #[cfg(feature = "captioning-onnx")]
        expected.push(ModelFamily::LocalCaptioning);

        let mut families: Vec<ModelFamily> = manifest().iter().map(|entry| entry.family).collect();
        families.dedup();

        assert_eq!(families, expected);
    }

    #[test]
    fn lists_each_file_once() {
        let entries = manifest();
        let distinct: HashSet<_> = entries
            .iter()
            .map(|entry| (&entry.repo, &entry.revision, &entry.relative_path))
            .collect();

        assert_eq!(distinct.len(), entries.len());
    }

    #[test]
    fn every_size_row_is_well_formed() {
        for line in SIZES.lines() {
            let fields: Vec<_> = line.split('\t').collect();

            assert_eq!(fields.len(), 3, "{line:?}");
            assert!(fields[2].parse::<u64>().is_ok_and(|bytes| bytes > 0), "{line:?}");
        }
        assert_eq!(
            pinned_size("Xenova/whisper-large-v3", "onnx/encoder_model.onnx_data"),
            2_547_875_840
        );
    }

    /// Fails when a preset names a file that the registry does not list.
    #[cfg(any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    fn assert_lists_preset(family: ModelFamily, repo: &str, model_file: &str, additional_files: &[String]) {
        let entries = manifest();
        for file in std::iter::once(model_file).chain(additional_files.iter().map(String::as_str)) {
            assert!(
                entries
                    .iter()
                    .any(|entry| entry.family == family && entry.repo == repo && entry.relative_path == file),
                "{repo}/{file} is not in the registry"
            );
        }
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn lists_every_embedding_preset_file() {
        for preset in crate::embeddings::EMBEDDING_PRESETS.iter() {
            assert_lists_preset(
                ModelFamily::Embedding,
                &preset.model_repo,
                &preset.model_file,
                &preset.additional_files,
            );
        }
    }

    #[cfg(feature = "reranker")]
    #[test]
    fn lists_every_reranker_preset_file() {
        for preset in crate::reranking::RERANKER_PRESETS.iter() {
            assert_lists_preset(
                ModelFamily::Reranker,
                &preset.model_repo,
                &preset.model_file,
                &preset.additional_files,
            );
        }
    }

    #[cfg(feature = "sparse-embeddings")]
    #[test]
    fn lists_every_sparse_embedding_preset_file() {
        for preset in crate::sparse_embeddings::SPARSE_EMBEDDING_PRESETS.iter() {
            assert_lists_preset(
                ModelFamily::SparseEmbedding,
                &preset.model_repo,
                &preset.model_file,
                &preset.additional_files,
            );
        }
    }

    #[cfg(feature = "late-interaction")]
    #[test]
    fn lists_every_late_interaction_preset_file() {
        for preset in crate::late_interaction::LATE_INTERACTION_PRESETS.iter() {
            assert_lists_preset(
                ModelFamily::LateInteraction,
                &preset.model_repo,
                &preset.model_file,
                &preset.additional_files,
            );
        }
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn lists_every_whisper_file_with_its_pinned_checksum() {
        use crate::core::config::transcription::WhisperModel;
        use crate::transcription::model;

        let entries = manifest();
        for whisper in [
            WhisperModel::Tiny,
            WhisperModel::Base,
            WhisperModel::Small,
            WhisperModel::Medium,
            WhisperModel::LargeV3,
        ] {
            for path in model::remote_paths(whisper) {
                let entry = entries
                    .iter()
                    .find(|entry| entry.repo == model::hf_repo(whisper) && entry.relative_path == path)
                    .unwrap_or_else(|| panic!("{whisper:?} {path} is not in the registry"));
                assert_eq!(Some(&entry.sha256), model::pinned_sha256(whisper, path).as_ref());
            }
        }
    }

    #[cfg(any(
        feature = "candle-trocr",
        feature = "candle-paddleocr-vl",
        feature = "candle-glm-ocr",
        feature = "candle-deepseek-ocr"
    ))]
    #[test]
    fn lists_every_compiled_candle_file() {
        let expected = [
            (cfg!(feature = "candle-trocr"), 11),
            (cfg!(feature = "candle-glm-ocr"), 3),
            (cfg!(feature = "candle-paddleocr-vl"), 10),
            (cfg!(feature = "candle-deepseek-ocr"), 4),
        ];
        let expected: usize = expected.iter().filter(|(on, _)| *on).map(|(_, files)| files).sum();

        let listed = manifest()
            .iter()
            .filter(|entry| entry.family == ModelFamily::CandleOcr)
            .count();

        assert_eq!(listed, expected);
    }

    #[cfg(any(feature = "classification-onnx", feature = "captioning-onnx"))]
    #[test]
    fn lists_every_candidate_inventory_file() {
        use crate::candidate_models::{CandidateModel, CandidateTask};

        let entries = manifest();
        let compiled = [
            (
                cfg!(feature = "classification-onnx"),
                CandidateTask::ZeroShotClassification,
            ),
            (cfg!(feature = "captioning-onnx"), CandidateTask::ImageCaptioning),
        ];
        for model in compiled
            .into_iter()
            .filter(|(on, _)| *on)
            .flat_map(|(_, task)| task.models())
        {
            let model: &CandidateModel = model;
            for file in model.files().expect("the inventory lists the candidate") {
                assert!(
                    entries.iter().any(|entry| entry.repo == file.repository
                        && entry.relative_path == file.path
                        && entry.sha256 == file.sha256
                        && entry.size_bytes == file.size_bytes),
                    "{} is not in the registry",
                    file.label()
                );
            }
        }
    }

    #[test]
    fn serializes_every_field() {
        let entry = ModelManifestEntry {
            family: ModelFamily::PaddleOcr,
            repo: "owner/name".to_string(),
            revision: "rev".to_string(),
            relative_path: "test/model.onnx".to_string(),
            sha256: "abc123".to_string(),
            size_bytes: 1024,
            source_url: "https://example.com/model.onnx".to_string(),
        };

        assert_eq!(
            serde_json::to_value(&entry).expect("entry serializes"),
            serde_json::json!({
                "family": "paddle_ocr",
                "repo": "owner/name",
                "revision": "rev",
                "relative_path": "test/model.onnx",
                "sha256": "abc123",
                "size_bytes": 1024,
                "source_url": "https://example.com/model.onnx",
            })
        );
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn warming_a_hosted_or_plugin_embedding_model_is_rejected() {
        for model in [
            serde_json::json!({ "type": "llm", "llm": { "model": "openai/text-embedding-3-small" } }),
            serde_json::json!({ "type": "plugin", "name": "host" }),
        ] {
            let config = crate::core::config::EmbeddingConfig {
                model: serde_json::from_value(model).expect("model type"),
                ..Default::default()
            };

            let error = warm(WarmTarget::Embedding(&config)).expect_err("nothing local to warm");

            assert_eq!(
                error.to_string(),
                "Validation error: startup warming supports local preset and custom embedding models, \
                 not hosted or plugin backends"
            );
        }
    }

    #[cfg(feature = "reranker")]
    #[test]
    fn warming_a_hosted_or_plugin_reranker_is_rejected() {
        for model in [
            serde_json::json!({ "type": "llm", "llm": { "model": "cohere/rerank-v3.5" } }),
            serde_json::json!({ "type": "plugin", "name": "host" }),
        ] {
            let config = crate::core::config::RerankerConfig {
                model: serde_json::from_value(model).expect("model type"),
                ..Default::default()
            };

            let error = warm(WarmTarget::Reranker(&config)).expect_err("nothing local to warm");

            assert_eq!(
                error.to_string(),
                "Validation error: startup warming supports local preset and custom reranker models, \
                 not hosted or plugin backends"
            );
        }
    }

    #[cfg(feature = "sparse-embeddings")]
    #[test]
    fn warming_a_plugin_sparse_embedding_model_is_rejected() {
        let config = crate::core::config::SparseEmbeddingConfig {
            model: crate::core::config::SparseEmbeddingModelType::Plugin {
                name: "host".to_string(),
            },
            ..Default::default()
        };

        let error = warm(WarmTarget::SparseEmbedding(&config)).expect_err("nothing local to warm");

        assert_eq!(
            error.to_string(),
            "Validation error: startup warming supports local preset and custom sparse-embedding models, \
             not plugin backends"
        );
    }

    #[cfg(feature = "late-interaction")]
    #[test]
    fn warming_a_plugin_late_interaction_model_is_rejected() {
        let config = crate::core::config::LateInteractionConfig {
            model: crate::core::config::LateInteractionModelType::Plugin {
                name: "host".to_string(),
            },
            ..Default::default()
        };

        let error = warm(WarmTarget::LateInteraction(&config)).expect_err("nothing local to warm");

        assert_eq!(
            error.to_string(),
            "Validation error: startup warming supports local preset and custom late-interaction models, \
             not plugin backends"
        );
    }

    #[cfg(any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    const REVISION_TEST_ROOT: &str = "XBERG_CUSTOM_REVISION_TEST_ROOT";

    #[cfg(any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    #[test]
    fn a_custom_model_is_fetched_at_its_revision() {
        let cache = tempfile::tempdir().expect("temporary directory");

        crate::utils::test_support::run_child_test(
            "models::registry::tests::a_custom_model_is_fetched_at_its_revision_child",
            REVISION_TEST_ROOT,
            cache.path(),
            |command| {
                command
                    .env("HF_HUB_CACHE", cache.path())
                    .env("XBERG_OFFLINE", "1")
                    .env_remove("XBERG_MODEL_PATH");
            },
        );
    }

    #[cfg(any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    #[test]
    #[ignore = "spawned by a_custom_model_is_fetched_at_its_revision"]
    fn a_custom_model_is_fetched_at_its_revision_child() {
        if crate::utils::test_support::child_test_root(REVISION_TEST_ROOT).is_none() {
            return;
        }
        let assert_revision = |result: crate::Result<()>| {
            let error = result.expect_err("an empty offline cache holds no model").to_string();
            assert!(error.contains("org/custom@v2"), "{error}");
        };
        #[cfg(any(feature = "reranker", feature = "sparse-embeddings", feature = "late-interaction"))]
        let json = r#"{"model":{"type":"custom","model_id":"org/custom","revision":"v2"}}"#;

        #[cfg(feature = "embeddings")]
        {
            let config: crate::core::config::EmbeddingConfig = serde_json::from_str(
                r#"{"model":{"type":"custom","model_id":"org/custom","dimensions":4,"revision":"v2"}}"#,
            )
            .expect("embedding config");
            assert_revision(warm(WarmTarget::Embedding(&config)));
        }
        #[cfg(feature = "reranker")]
        {
            let config: crate::core::config::RerankerConfig = serde_json::from_str(json).expect("reranker config");
            assert_revision(warm(WarmTarget::Reranker(&config)));
        }
        #[cfg(feature = "sparse-embeddings")]
        {
            let config: crate::core::config::SparseEmbeddingConfig = serde_json::from_str(json).expect("sparse config");
            assert_revision(warm(WarmTarget::SparseEmbedding(&config)));
        }
        #[cfg(feature = "late-interaction")]
        {
            let config: crate::core::config::LateInteractionConfig =
                serde_json::from_str(json).expect("late-interaction config");
            assert_revision(warm(WarmTarget::LateInteraction(&config)));
        }
    }

    #[cfg(feature = "reranker")]
    #[test]
    fn warming_an_unknown_reranker_preset_fails() {
        let config = crate::core::config::RerankerConfig {
            model: crate::core::config::RerankerModelType::Preset {
                name: "no-such-preset".to_string(),
            },
            ..Default::default()
        };

        let error = warm(WarmTarget::Reranker(&config)).expect_err("no model to resolve");

        assert_eq!(
            error.to_string(),
            "Reranking error: Unknown reranker preset: no-such-preset"
        );
    }

    #[cfg(feature = "sparse-embeddings")]
    #[test]
    fn warming_an_unknown_sparse_embedding_preset_fails() {
        let config = crate::core::config::SparseEmbeddingConfig {
            model: crate::core::config::SparseEmbeddingModelType::Preset {
                name: "no-such-preset".to_string(),
            },
            ..Default::default()
        };

        let error = warm(WarmTarget::SparseEmbedding(&config)).expect_err("no model to resolve");

        assert_eq!(
            error.to_string(),
            "Embedding error: Unknown sparse-embedding preset: no-such-preset"
        );
    }

    #[cfg(feature = "late-interaction")]
    #[test]
    fn warming_an_unknown_late_interaction_preset_fails() {
        let config = crate::core::config::LateInteractionConfig {
            model: crate::core::config::LateInteractionModelType::Preset {
                name: "no-such-preset".to_string(),
            },
            ..Default::default()
        };

        let error = warm(WarmTarget::LateInteraction(&config)).expect_err("no model to resolve");

        assert_eq!(
            error.to_string(),
            "Embedding error: Unknown late-interaction preset: no-such-preset"
        );
    }

    /// Warm into an empty cache, check the preset's files landed there, then warm again with the
    /// files gone: only an engine kept from the first call can satisfy the second.
    #[cfg(any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    fn assert_warm_downloads_and_reuses(
        root: &std::path::Path,
        repo: &str,
        model_file: &str,
        additional_files: &[String],
        warm_root: impl Fn() -> crate::Result<()>,
    ) {
        warm_root().expect("the first warm downloads and loads the model");

        let repo_dir = root.join(format!("models--{}", repo.replace('/', "--")));
        let snapshots: Vec<_> = std::fs::read_dir(repo_dir.join("snapshots"))
            .expect("the repository is cached under the configured root")
            .map(|entry| entry.expect("snapshot entry").path())
            .collect();
        for file in std::iter::once(model_file).chain(additional_files.iter().map(String::as_str)) {
            assert!(
                snapshots.iter().any(|snapshot| snapshot.join(file).is_file()),
                "{file} is missing under {repo_dir:?}"
            );
        }

        // Windows cannot remove files that a loaded session still maps.
        #[cfg(unix)]
        {
            std::fs::remove_dir_all(&repo_dir).expect("remove the cached repository");
            warm_root().expect("the loaded engine is reused");
            assert!(!repo_dir.exists(), "the second warm downloaded the model again");
        }
    }

    #[cfg(feature = "embeddings")]
    #[test]
    #[ignore = "network: downloads the preset from Hugging Face into an empty cache"]
    fn warming_an_embedding_preset_downloads_and_reuses_it() {
        let root = tempfile::tempdir().expect("temporary cache root");
        let preset = crate::embeddings::get_preset("fast").expect("preset");
        let config = crate::core::config::EmbeddingConfig {
            model: crate::core::config::EmbeddingModelType::Preset {
                name: preset.name.clone(),
            },
            cache_dir: Some(root.path().to_path_buf()),
            ..Default::default()
        };

        assert_warm_downloads_and_reuses(
            root.path(),
            &preset.model_repo,
            &preset.model_file,
            &preset.additional_files,
            || warm(WarmTarget::Embedding(&config)),
        );
    }

    #[cfg(feature = "reranker")]
    #[test]
    #[ignore = "network: downloads the preset from Hugging Face into an empty cache"]
    fn warming_a_reranker_preset_downloads_and_reuses_it() {
        let root = tempfile::tempdir().expect("temporary cache root");
        let preset = crate::reranking::get_preset("jina-reranker-v1-turbo-en").expect("preset");
        let config = crate::core::config::RerankerConfig {
            model: crate::core::config::RerankerModelType::Preset {
                name: preset.name.clone(),
            },
            cache_dir: Some(root.path().to_path_buf()),
            ..Default::default()
        };

        assert_warm_downloads_and_reuses(
            root.path(),
            &preset.model_repo,
            &preset.model_file,
            &preset.additional_files,
            || warm(WarmTarget::Reranker(&config)),
        );
    }

    #[cfg(feature = "sparse-embeddings")]
    #[test]
    #[ignore = "network: downloads the preset from Hugging Face into an empty cache"]
    fn warming_a_sparse_embedding_preset_downloads_and_reuses_it() {
        let root = tempfile::tempdir().expect("temporary cache root");
        let preset = crate::sparse_embeddings::get_preset("opensearch-v3-distill").expect("preset");
        let config = crate::core::config::SparseEmbeddingConfig {
            model: crate::core::config::SparseEmbeddingModelType::Preset {
                name: preset.name.clone(),
            },
            cache_dir: Some(root.path().to_path_buf()),
            ..Default::default()
        };

        assert_warm_downloads_and_reuses(
            root.path(),
            &preset.model_repo,
            &preset.model_file,
            &preset.additional_files,
            || warm(WarmTarget::SparseEmbedding(&config)),
        );
    }

    #[cfg(feature = "late-interaction")]
    #[test]
    #[ignore = "network: downloads the preset from Hugging Face into an empty cache"]
    fn warming_a_late_interaction_preset_downloads_and_reuses_it() {
        let root = tempfile::tempdir().expect("temporary cache root");
        let preset = crate::late_interaction::get_preset("colbert").expect("preset");
        let config = crate::core::config::LateInteractionConfig {
            model: crate::core::config::LateInteractionModelType::Preset {
                name: preset.name.clone(),
            },
            cache_dir: Some(root.path().to_path_buf()),
            ..Default::default()
        };

        assert_warm_downloads_and_reuses(
            root.path(),
            &preset.model_repo,
            &preset.model_file,
            &preset.additional_files,
            || warm(WarmTarget::LateInteraction(&config)),
        );
    }
}
