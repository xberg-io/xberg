//! Network tests: warming a preset fetches every file the registry lists for it.

use super::{ModelFamily, WarmTarget, manifest, warm};

/// Warm into an empty cache, check that every file the registry lists for the preset landed there,
/// then warm again with the files gone: only an engine kept from the first call can satisfy the second.
fn assert_warm_downloads_and_reuses(
    root: &std::path::Path,
    family: ModelFamily,
    model_file: &str,
    warm_root: impl Fn() -> crate::Result<()>,
) {
    warm_root().expect("the first warm downloads and loads the model");

    let (directory, _) = model_file.split_once('/').expect("a preset has its own directory");
    let entries: Vec<_> = manifest()
        .into_iter()
        .filter(|entry| entry.family == family && entry.relative_path.split('/').next() == Some(directory))
        .collect();
    assert!(
        entries.iter().any(|entry| entry.relative_path == model_file),
        "the registry does not list {model_file}"
    );
    let repo_dir = root.join(format!("models--{}", entries[0].repo.replace('/', "--")));
    for entry in &entries {
        let file = repo_dir
            .join("snapshots")
            .join(&entry.revision)
            .join(&entry.relative_path);
        assert!(file.is_file(), "warming did not fetch {}", file.display());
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

    assert_warm_downloads_and_reuses(root.path(), ModelFamily::Embedding, &preset.model_file, || {
        warm(WarmTarget::Embedding(&config))
    });
}

#[cfg(feature = "static-embeddings")]
#[test]
#[ignore = "network: downloads the preset from Hugging Face into an empty cache"]
fn warming_a_static_embedding_preset_downloads_and_reuses_it() {
    let root = tempfile::tempdir().expect("temporary cache root");
    let preset = crate::embeddings::get_preset("lightweight").expect("preset");
    let config = crate::core::config::EmbeddingConfig {
        model: crate::core::config::EmbeddingModelType::Preset {
            name: preset.name.clone(),
        },
        cache_dir: Some(root.path().to_path_buf()),
        ..Default::default()
    };

    assert_warm_downloads_and_reuses(root.path(), ModelFamily::Embedding, &preset.model_file, || {
        warm(WarmTarget::Embedding(&config))
    });
}

#[cfg(all(feature = "static-embeddings", not(feature = "embeddings")))]
#[test]
fn warming_an_onnx_preset_without_onnx_returns_missing_dependency() {
    let config = crate::core::config::EmbeddingConfig {
        model: crate::core::config::EmbeddingModelType::Preset { name: "fast".into() },
        ..Default::default()
    };

    assert!(matches!(
        warm(WarmTarget::Embedding(&config)),
        Err(crate::XbergError::MissingDependency(_))
    ));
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

    assert_warm_downloads_and_reuses(root.path(), ModelFamily::Reranker, &preset.model_file, || {
        warm(WarmTarget::Reranker(&config))
    });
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

    assert_warm_downloads_and_reuses(root.path(), ModelFamily::SparseEmbedding, &preset.model_file, || {
        warm(WarmTarget::SparseEmbedding(&config))
    });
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

    assert_warm_downloads_and_reuses(root.path(), ModelFamily::LateInteraction, &preset.model_file, || {
        warm(WarmTarget::LateInteraction(&config))
    });
}
