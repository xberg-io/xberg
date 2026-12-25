use super::*;
use crate::core::config::{OcrConfig, OcrPipelineStage};

fn stage(language: &str, psm: i32) -> OcrPipelineStage {
    serde_json::from_value(serde_json::json!({
        "backend":"tesseract", "language":[language], "tesseract_config":{"psm":psm}
    }))
    .unwrap()
}

fn configuration(stages: Vec<OcrPipelineStage>) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: true,
        ocr: Some(OcrConfig {
            pipeline: Some(crate::core::config::OcrPipelineConfig {
                stages,
                quality_thresholds: Default::default(),
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn every_distinct_osd_stage_is_selected_and_repeated_stage_inputs_are_deduplicated() {
    let config = configuration(vec![
        stage("eng", 1),
        stage("fra", 12),
        stage("eng", 1),
        stage("deu", 6),
    ]);
    let dependency = CacheDependency::for_config(&config, Some("application/pdf"));
    assert!(dependency.model.is_none());
    assert!(!dependency.uncertifiable);
    assert_eq!(dependency.stage_models.len(), 2);
    assert_eq!(dependency.stage_models[0].languages, ["eng"]);
    assert_eq!(dependency.stage_models[1].languages, ["fra"]);
    let edge = configuration(vec![stage("eng", 1); MAX_MODEL_SELECTIONS]);
    let edge = CacheDependency::for_config(&edge, Some("application/pdf"));
    assert!(!edge.uncertifiable);
    assert_eq!(edge.stage_models.len(), 1);
}

#[tokio::test]
async fn oversized_stage_collection_bypasses_caches_without_hashing_an_empty_context() {
    let config = configuration(vec![stage("eng", 1); MAX_MODEL_SELECTIONS + 1]);
    super::super::cacheability::scope(async {
        let dependency = CacheDependency::for_config(&config, Some("application/pdf"));
        assert!(dependency.uncertifiable);
        assert!(dependency.stage_models.is_empty());
        let result = fingerprint_with_reader(&[dependency], None, |_, _| {
            panic!("uncertifiable dependencies must not reach model IO")
        })
        .await
        .unwrap();
        assert!(result.is_none());
        assert!(!super::super::cacheability::is_cacheable());
    })
    .await;
}

#[test]
fn snapshot_selection_cap_prevents_the_first_excess_model_read() {
    let dependencies = (0..=MAX_MODEL_SELECTIONS)
        .map(|index| CacheDependency {
            model: Some(ModelSelection {
                languages: vec![format!("model-{index}")],
                directory: None,
                tessdata_model: Default::default(),
                mixed_pdf_khmer: false,
                vertical_japanese_retry: false,
            }),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let mut reads = 0;
    let result = fingerprint_models_using(&dependencies, None, |_| {
        reads += 1;
        Ok(blake3::hash(b"one"))
    });
    assert!(result.unwrap_err().to_string().contains("observation bound exceeded"));
    assert_eq!(reads, MAX_MODEL_SELECTIONS);
}

#[test]
fn distinct_stage_languages_sharing_a_canonical_root_hash_osd_once_per_snapshot() {
    let root = tempfile::tempdir().unwrap();
    for language in ["eng", "fra", "osd"] {
        std::fs::write(root.path().join(format!("{language}.traineddata")), b"one").unwrap();
    }
    let models = ["eng", "fra"].map(|language| ModelSelection {
        languages: vec![language.into()],
        directory: Some(root.path().into()),
        tessdata_model: Default::default(),
        mixed_pdf_khmer: false,
        vertical_japanese_retry: false,
    });
    let mut revisions = std::collections::HashMap::new();
    let mut reads = 0;
    for model in &models {
        model_fingerprint_with_reader(model, &mut revisions, |path| {
            reads += 1;
            super::super::cacheability::osd_identity(path)
        })
        .unwrap();
    }
    assert_eq!(reads, 1);
    assert_eq!(revisions.len(), 1);
    let first = fingerprint_models(
        &[CacheDependency {
            stage_models: models.to_vec(),
            ..Default::default()
        }],
        None,
    )
    .unwrap();
    std::fs::write(root.path().join("osd.traineddata"), b"two").unwrap();
    let second = fingerprint_models(
        &[CacheDependency {
            stage_models: models.to_vec(),
            ..Default::default()
        }],
        None,
    )
    .unwrap();
    assert_ne!(first, second, "a fresh snapshot must read changed model bytes");
}

#[tokio::test]
async fn uncertifiable_stage_dependencies_still_honor_cancellation() {
    let config = configuration(vec![stage("eng", 1); MAX_MODEL_SELECTIONS + 1]);
    let dependency = CacheDependency::for_config(&config, Some("image/png"));
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        fingerprint(&[dependency], Some(&cancel)).await,
        Err(crate::XbergError::Cancelled)
    ));
}

#[tokio::test]
async fn non_osd_and_other_backend_stages_keep_the_original_empty_context() {
    let mut other = stage("eng", 1);
    other.backend = "paddleocr".into();
    let mut inherited = stage("eng", 1);
    inherited.tesseract_config.as_mut().unwrap().psm = None;
    let mut config = configuration(vec![other, inherited, stage("jpn_vert", 5)]);
    config.ocr.as_mut().unwrap().tesseract_config = Some(crate::types::TesseractConfig {
        psm: Some(1),
        ..Default::default()
    });
    let mut dependency = CacheDependency::for_config(&config, Some("image/png"));
    assert!(dependency.model.is_none());
    assert!(dependency.stage_models.is_empty());
    assert!(!dependency.uncertifiable);
    assert_eq!(
        dependency
            .tessdata
            .iter()
            .map(|selection| selection.languages.join("+"))
            .collect::<Vec<_>>(),
        ["eng", "jpn_vert"],
        "every Tesseract stage's models are keyed, whatever its mode"
    );
    dependency.tessdata.clear();
    // ~keep The stages' script-retry models are keyed apart from OSD.
    dependency.script_retry.clear();
    let context = fingerprint_with_reader(&[dependency], None, |_, _| {
        panic!("no effective OSD stage may read models")
    })
    .await
    .unwrap();
    assert_eq!(context.as_deref(), Some(""));
}

fn retry_languages(dependency: &CacheDependency) -> Vec<String> {
    dependency
        .script_retry
        .iter()
        .map(|retry| retry.languages.join("+"))
        .collect()
}

#[tokio::test]
async fn han_retry_models_of_a_tesseract_stage_are_keyed() {
    let models = tempfile::tempdir().unwrap();
    let pack = |name: &str| models.path().join(format!("{name}.traineddata"));
    for name in ["eng", "deu", "osd", "chi_sim"] {
        std::fs::write(pack(name), format!("{name} fixture")).unwrap();
    }
    let mut config = configuration(vec![stage("eng", 3)]);
    let ocr = config.ocr.as_mut().unwrap();
    ocr.language = vec!["deu".into()];
    ocr.tessdata_path = Some(models.path().into());
    let dependency = CacheDependency::for_config(&config, Some("application/pdf"));
    assert_eq!(
        retry_languages(&dependency),
        ["deu", "eng"],
        "the section reads embedded images and the stage reads pages, each may retry"
    );
    let dependencies = [dependency];
    let context = || fingerprint(&dependencies, None);

    let present = context().await.unwrap().expect("a complete Han retry set is keyed");
    assert!(present.contains(":script-retry-outer-v3:"), "{present}");
    assert_eq!(context().await.unwrap().as_deref(), Some(present.as_str()));
    // ~keep A different length: two writes within one clock tick can share a modification time.
    std::fs::write(pack("chi_sim"), b"chi_sim fixture, replaced").unwrap();
    let replaced = context().await.unwrap().expect("a replaced Han pack is keyed");
    assert_ne!(
        replaced, present,
        "a stale extraction must not be served after the Han pack changes"
    );
}

#[test]
fn a_tesseract_stage_under_another_backend_is_keyed_alone() {
    let mut config = configuration(vec![stage("eng", 3)]);
    config.ocr.as_mut().unwrap().backend = "paddleocr".into();
    assert_eq!(
        retry_languages(&CacheDependency::for_config(&config, Some("application/pdf"))),
        ["eng"]
    );
    config.ocr_embedded_images = Some(false);
    config.ocr.as_mut().unwrap().backend = "tesseract".into();
    config.ocr.as_mut().unwrap().language = vec!["deu".into()];
    assert_eq!(
        retry_languages(&CacheDependency::for_config(&config, Some("application/pdf"))),
        ["eng"],
        "a section that reads no embedded image never runs its own retry"
    );
}

#[test]
fn forced_english_ocr_does_not_take_the_mixed_pdf_khmer_retry() {
    let mut config = ExtractionConfig {
        use_cache: true,
        ocr: Some(OcrConfig::default()),
        ocr_mode: crate::OcrMode::Force,
        ..Default::default()
    };
    let dependency = CacheDependency::for_config(&config, Some("application/pdf"));
    assert!(!dependency.script_retry.is_empty());
    assert!(
        dependency.script_retry.iter().all(|retry| !retry.mixed_pdf_khmer),
        "forced OCR must not load a host khm pack and append Khmer to its English read"
    );
    config.ocr_mode = crate::OcrMode::Auto;
    let automatic = CacheDependency::for_config(&config, Some("application/pdf"));
    assert!(
        automatic.script_retry.iter().any(|retry| retry.mixed_pdf_khmer),
        "automatic mixed PDF OCR keeps the Khmer retry"
    );
}

#[test]
fn an_explicit_pipeline_never_takes_the_mixed_pdf_khmer_retry() {
    let config = configuration(vec![stage("eng", 3)]);
    let dependency = CacheDependency::for_config(&config, Some("application/pdf"));
    assert!(!dependency.script_retry.is_empty());
    assert!(
        dependency.script_retry.iter().all(|retry| !retry.mixed_pdf_khmer),
        "the stages never run in the Khmer retry scope, so no host Khmer pack bypasses the cache"
    );
}
