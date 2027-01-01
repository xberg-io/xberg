use super::config_fingerprint;
use crate::core::config::ExtractionConfig;

/// The default set's caching depends on what other tests register in it, so keys are derived in a
/// set of their own.
fn isolated(config: &ExtractionConfig) -> ExtractionConfig {
    let plugins = std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test());
    config.clone().with_plugin_set(plugins)
}

fn fingerprint(config: &ExtractionConfig, mime: &str) -> blake3::Hash {
    config_fingerprint(&isolated(config), Some(mime)).expect("the configuration has a fingerprint")
}

/// Each pair of options has one type and is omitted when unset, so a positional encoding
/// wrote both sides of a pair identically.
#[test]
fn neighbouring_llm_options_of_one_type_give_different_fingerprints() {
    use crate::core::config::{LlmConfig, TranslationConfig};

    let with = |llm: LlmConfig| {
        let config = ExtractionConfig {
            translation: Some(TranslationConfig {
                max_segment_chars: 16_000,
                target_lang: "de".to_string(),
                source_lang: None,
                preserve_markup: false,
                llm,
            }),
            ..Default::default()
        };
        fingerprint(&config, "text/plain")
    };

    assert_ne!(
        with(LlmConfig {
            temperature: Some(0.5),
            ..Default::default()
        }),
        with(LlmConfig {
            top_p: Some(0.5),
            ..Default::default()
        })
    );
    assert_ne!(
        with(LlmConfig {
            presence_penalty: Some(0.5),
            ..Default::default()
        }),
        with(LlmConfig {
            frequency_penalty: Some(0.5),
            ..Default::default()
        })
    );
}

#[test]
fn the_insertion_order_of_llm_headers_does_not_change_the_fingerprint() {
    use crate::core::config::{LlmConfig, TranslationConfig};
    use std::collections::HashMap;

    let with = |names: &[usize]| {
        let mut headers = HashMap::new();
        for index in names {
            headers.insert(format!("x-header-{index}"), format!("value {index}"));
        }
        let config = ExtractionConfig {
            translation: Some(TranslationConfig {
                max_segment_chars: 16_000,
                target_lang: "de".to_string(),
                source_lang: None,
                preserve_markup: false,
                llm: LlmConfig {
                    headers: Some(headers),
                    ..Default::default()
                },
            }),
            ..Default::default()
        };
        fingerprint(&config, "text/plain")
    };
    let forward: Vec<usize> = (0..16).collect();
    let backward: Vec<usize> = (0..16).rev().collect();

    assert_eq!(with(&forward), with(&backward));
    assert_ne!(with(&forward), with(&forward[1..]));
}

#[test]
fn equal_redaction_category_sets_give_one_fingerprint() {
    use crate::core::config::RedactionConfig;
    use crate::types::redaction::PiiCategory;

    let with = |labels: &[usize]| {
        let config = ExtractionConfig {
            redaction: Some(RedactionConfig {
                categories: labels
                    .iter()
                    .map(|index| PiiCategory::Custom(format!("label {index}")))
                    .collect(),
                ..Default::default()
            }),
            ..Default::default()
        };
        fingerprint(&config, "text/plain")
    };
    let forward: Vec<usize> = (0..16).collect();
    let backward: Vec<usize> = (0..16).rev().collect();

    assert_eq!(with(&forward), with(&backward));
    assert_ne!(with(&forward), with(&forward[1..]));
}

#[test]
fn the_build_script_emits_an_eight_digit_feature_hash() {
    let hash = env!("XBERG_FEATURE_HASH");

    assert_eq!(hash.len(), 8, "{hash:?}");
    assert!(hash.chars().all(|digit| digit.is_ascii_hexdigit()), "{hash:?}");
}

#[test]
fn a_findings_file_has_no_fingerprint() {
    use crate::core::config::RedactionConfig;

    let config = ExtractionConfig {
        redaction: Some(RedactionConfig {
            findings_path: Some("findings.json".into()),
            ..Default::default()
        }),
        ..Default::default()
    };

    assert!(config_fingerprint(&isolated(&config), Some("text/plain")).is_none());
}

#[test]
#[cfg(feature = "html")]
fn an_html_visitor_has_no_fingerprint() {
    use html_to_markdown_rs::ConversionOptions;
    use html_to_markdown_rs::visitor::HtmlVisitor;
    use std::sync::{Arc, Mutex};

    #[derive(Debug)]
    struct NoOpVisitor;
    impl HtmlVisitor for NoOpVisitor {}

    let with = |options: ConversionOptions| {
        let config = ExtractionConfig {
            html_options: Some(options),
            ..Default::default()
        };
        config_fingerprint(&isolated(&config), Some("text/html"))
    };

    assert!(with(ConversionOptions::default()).is_some());
    assert!(
        with(ConversionOptions {
            visitor: Some(Arc::new(Mutex::new(NoOpVisitor))),
            ..Default::default()
        })
        .is_none()
    );
}

#[test]
fn ocr_security_limits_change_the_fingerprint() {
    use crate::core::config::OcrConfig;
    use crate::security::SecurityLimits;

    let with = |max_archive_size: usize| {
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                security_limits: Some(SecurityLimits {
                    max_archive_size,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        fingerprint(&config, "image/png")
    };

    assert_ne!(with(1), with(2), "security_limits is serde-skipped and must be keyed");
    assert_eq!(with(1), with(1));
}

#[test]
fn cache_namespaces_give_different_fingerprints_and_ttls_do_not() {
    let with = |cache_namespace: &str, cache_ttl_secs: Option<u64>| {
        let config = ExtractionConfig {
            cache_namespace: Some(cache_namespace.to_string()),
            cache_ttl_secs,
            ..Default::default()
        };
        fingerprint(&config, "text/plain")
    };

    assert_ne!(with("tenant-a", None), with("tenant-b", None));
    assert_eq!(with("tenant-a", None), with("tenant-a", Some(60)));
}

/// Pages are returned only when requested, so a cached result without them must not be
/// served to a request for pages, nor the reverse.
#[test]
fn extract_pages_changes_the_cache_key() {
    let config = |extract_pages: bool| ExtractionConfig {
        pages: Some(crate::core::config::PageConfig {
            extract_pages,
            ..Default::default()
        }),
        ..Default::default()
    };

    assert_ne!(
        fingerprint(&config(false), "application/pdf"),
        fingerprint(&config(true), "application/pdf"),
    );
    assert_ne!(
        fingerprint(&ExtractionConfig::default(), "application/pdf"),
        fingerprint(&config(true), "application/pdf"),
    );
}

#[test]
fn keep_native_content_changes_the_cache_key() {
    let pages = |keep_native_content: bool| ExtractionConfig {
        pages: Some(crate::core::config::PageConfig {
            extract_pages: true,
            keep_native_content,
            ..Default::default()
        }),
        ..Default::default()
    };

    let off = fingerprint(&pages(false), "application/pdf");
    let on = fingerprint(&pages(true), "application/pdf");

    assert_ne!(
        off, on,
        "a result with the kept text must not be served for a config without it"
    );
    assert_eq!(off, fingerprint(&pages(false), "application/pdf"));
}

/// A result carrying page geometry must never be served for a config that did not ask
/// for it, nor the reverse. The key hashes the whole config, so this pins that the new
/// option reaches it.
#[test]
#[cfg(feature = "pdf")]
fn extract_vector_geometry_changes_the_cache_key() {
    let config = |extract_vector_geometry: bool| ExtractionConfig {
        pdf_options: Some(crate::core::config::PdfConfig {
            extract_vector_geometry,
            ..Default::default()
        }),
        ..Default::default()
    };

    let off = fingerprint(&config(false), "application/pdf");
    let on = fingerprint(&config(true), "application/pdf");

    assert_ne!(
        off, on,
        "a result with page geometry must not be served for a config without it"
    );
    assert_eq!(off, fingerprint(&config(false), "application/pdf"));
}

#[test]
fn pdf_page_prefixes_have_distinct_file_and_bytes_cache_config_keys() {
    let key = |limit| {
        let mut token = crate::cancellation::CancellationToken::new();
        token.pdf_page_limit = limit;
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(token),
            ..Default::default()
        };
        fingerprint(&config, "application/pdf")
    };
    assert_ne!(key(None), key(Some(1)));
    assert_ne!(key(Some(1)), key(Some(2)));
    assert_ne!(key(None), key(Some(2)));
}

#[test]
fn source_name_changes_the_cache_key() {
    let a = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            source_name: Some("snippet.py".to_string()),
            ..Default::default()
        },
        ..Default::default()
    };
    let b = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            source_name: Some("snippet.rb".to_string()),
            ..Default::default()
        },
        ..Default::default()
    };
    assert_ne!(
        fingerprint(&a, "text/x-source-code"),
        fingerprint(&b, "text/x-source-code"),
        "source_name (serde-skipped) must be part of the cache key"
    );
}

#[test]
fn tessdata_digest_is_computed_once_per_map_across_cache_keys_and_clones() {
    use crate::core::config::{OcrConfig, TessdataBytes};
    use std::collections::HashMap;

    let models: TessdataBytes = HashMap::from([("eng".to_string(), bytes::Bytes::from_static(&[1, 2, 3]))]).into();
    let config = |models: &TessdataBytes| ExtractionConfig {
        ocr: Some(OcrConfig {
            tessdata_bytes: Some(models.clone()),
            ..OcrConfig::default()
        }),
        ..Default::default()
    };
    assert_eq!(models.digests_computed(), 0, "nothing is hashed until a key needs it");
    let first = fingerprint(&config(&models), "image/png");
    for _ in 0..3 {
        assert_eq!(fingerprint(&config(&models), "image/png"), first);
    }
    assert_eq!(
        models.digests_computed(),
        1,
        "four cache keys over one shared map hash the models once"
    );

    let equal: TessdataBytes = HashMap::from([("eng".to_string(), bytes::Bytes::from_static(&[1, 2, 3]))]).into();
    assert_eq!(
        fingerprint(&config(&equal), "image/png"),
        first,
        "equal bytes in a new map share a key"
    );
    let different: TessdataBytes = HashMap::from([("eng".to_string(), bytes::Bytes::from_static(&[3, 2, 1]))]).into();
    assert_ne!(
        fingerprint(&config(&different), "image/png"),
        first,
        "different bytes change the key"
    );
}

#[test]
#[cfg(feature = "ocr")]
fn tessdata_bytes_changes_the_cache_key() {
    use crate::core::config::OcrConfig;
    use std::collections::HashMap;

    let mut eng = HashMap::new();
    eng.insert("eng".to_string(), bytes::Bytes::from_static(&[1u8, 2, 3]));
    let mut deu = HashMap::new();
    deu.insert("eng".to_string(), bytes::Bytes::from_static(&[9u8, 9, 9]));

    let a = ExtractionConfig {
        ocr: Some(OcrConfig {
            tessdata_bytes: Some(eng.into()),
            ..OcrConfig::default()
        }),
        ..Default::default()
    };
    let b = ExtractionConfig {
        ocr: Some(OcrConfig {
            tessdata_bytes: Some(deu.into()),
            ..OcrConfig::default()
        }),
        ..Default::default()
    };
    assert_ne!(
        fingerprint(&a, "image/png"),
        fingerprint(&b, "image/png"),
        "tessdata_bytes (serde-skipped) must be part of the cache key"
    );
}

#[test]
fn every_spelling_of_one_effective_tessdata_model_shares_a_cache_key() {
    use crate::core::config::{OcrConfig, TessdataModel};

    let (fast, best) = (Some(TessdataModel::Fast), Some(TessdataModel::Best));
    let key = |top_level, section: Option<Option<TessdataModel>>| {
        let config = ExtractionConfig {
            tessdata_model: top_level,
            ocr: section.map(|tessdata_model| OcrConfig {
                tessdata_model,
                ..OcrConfig::default()
            }),
            ..Default::default()
        };
        fingerprint(&config, "application/pdf")
    };

    assert_eq!(key(None, None), key(fast, None), "an unset set is the default one");
    assert_ne!(key(None, None), key(best, None));
    let section_fast = key(None, Some(None));
    for (top_level, section) in [(fast, None), (None, fast), (fast, fast), (best, fast)] {
        assert_eq!(section_fast, key(top_level, Some(section)), "{top_level:?} {section:?}");
    }
    let section_best = key(best, Some(None));
    assert_ne!(section_fast, section_best);
    for (top_level, section) in [(None, best), (fast, best), (best, best)] {
        assert_eq!(section_best, key(top_level, Some(section)), "{top_level:?} {section:?}");
    }
}

#[test]
#[cfg(feature = "ocr")]
fn tesseract_use_cache_does_not_change_the_cache_key() {
    use crate::core::config::OcrConfig;

    let with_options = |backend_options: Option<serde_json::Value>| ExtractionConfig {
        ocr: Some(OcrConfig {
            backend_options,
            ..OcrConfig::default()
        }),
        ..Default::default()
    };
    let unset = fingerprint(&with_options(None), "image/png");
    for use_cache in [true, false] {
        assert_eq!(
            fingerprint(
                &with_options(Some(serde_json::json!({ "use_cache": use_cache }))),
                "image/png"
            ),
            unset,
            "backend_options.use_cache is a cache-control field and must not affect the \
             extraction-cache key (#693)"
        );
    }
    assert_ne!(
        fingerprint(
            &with_options(Some(serde_json::json!({ "source_dpi": 150 }))),
            "image/png"
        ),
        unset
    );
}

#[test]
#[cfg(feature = "ocr")]
fn tesseract_psm_changes_the_cache_key() {
    use crate::core::config::OcrConfig;
    use crate::types::TesseractConfig;

    let psm_auto = ExtractionConfig {
        ocr: Some(OcrConfig {
            tesseract_config: Some(TesseractConfig {
                psm: Some(3),
                ..TesseractConfig::default()
            }),
            ..OcrConfig::default()
        }),
        ..Default::default()
    };
    let psm_sparse = ExtractionConfig {
        ocr: Some(OcrConfig {
            tesseract_config: Some(TesseractConfig {
                psm: Some(11),
                ..TesseractConfig::default()
            }),
            ..OcrConfig::default()
        }),
        ..Default::default()
    };
    assert_ne!(
        fingerprint(&psm_auto, "image/png"),
        fingerprint(&psm_sparse, "image/png"),
        "psm changes Tesseract's recognized output and must be part of the cache key"
    );
}

#[test]
fn ocr_mode_changes_the_cache_key() {
    let auto = ExtractionConfig::default();
    let scanned = ExtractionConfig {
        ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.7 },
        ..Default::default()
    };
    assert_ne!(
        fingerprint(&auto, "application/pdf"),
        fingerprint(&scanned, "application/pdf"),
        "ocr_mode selects different pages for OCR and must be part of the cache key"
    );
}

#[test]
fn scanned_pages_min_confidence_changes_the_cache_key() {
    let lenient = ExtractionConfig {
        ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.6 },
        ..Default::default()
    };
    let strict = ExtractionConfig {
        ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.9 },
        ..Default::default()
    };
    assert_ne!(
        fingerprint(&lenient, "application/pdf"),
        fingerprint(&strict, "application/pdf"),
        "min_confidence selects different pages for OCR and must be part of the cache key"
    );
}

/// Build two `LlmConfig`s that are identical except for `cache`: one with a populated
/// `LlmCacheConfig`, one with `None`. Shared by every `*_llm_cache_does_not_change_the_cache_key`
/// test below, one per struct in which `LlmConfig` is embedded.
fn llm_configs_differing_only_in_cache() -> (crate::core::config::LlmConfig, crate::core::config::LlmConfig) {
    use crate::core::config::{LlmCacheConfig, LlmConfig};

    let cache_on = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        cache: Some(Box::new(LlmCacheConfig {
            backend: Some("memory".to_string()),
            max_entries: Some(512),
            ..LlmCacheConfig::default()
        })),
        ..LlmConfig::default()
    };
    let cache_off = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        cache: None,
        ..LlmConfig::default()
    };
    (cache_on, cache_off)
}

#[test]
#[cfg(feature = "ocr")]
fn ocr_vlm_config_llm_cache_does_not_change_the_cache_key() {
    use crate::core::config::OcrConfig;

    let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
    let a = ExtractionConfig {
        ocr: Some(OcrConfig {
            vlm_config: Some(cache_on),
            ..OcrConfig::default()
        }),
        ..Default::default()
    };
    let b = ExtractionConfig {
        ocr: Some(OcrConfig {
            vlm_config: Some(cache_off),
            ..OcrConfig::default()
        }),
        ..Default::default()
    };
    assert_eq!(
        fingerprint(&a, "application/pdf"),
        fingerprint(&b, "application/pdf"),
        "ocr.vlm_config.cache is a cache-control field and must not affect the extraction-cache key"
    );
}

#[test]
#[cfg(feature = "ocr")]
fn ocr_pipeline_stage_vlm_config_llm_cache_does_not_change_the_cache_key() {
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds};

    fn stage(vlm_config: crate::core::config::LlmConfig) -> OcrPipelineStage {
        OcrPipelineStage {
            backend: "vlm".to_string(),
            priority: 100,
            language: None,
            preprocessing: None,
            tesseract_config: None,
            paddle_ocr_settings: None,
            vlm_config: Some(vlm_config),
            backend_options: None,
        }
    }

    let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
    let a = ExtractionConfig {
        ocr: Some(OcrConfig {
            pipeline: Some(OcrPipelineConfig {
                stages: vec![stage(cache_on)],
                quality_thresholds: OcrQualityThresholds::default(),
            }),
            ..OcrConfig::default()
        }),
        ..Default::default()
    };
    let b = ExtractionConfig {
        ocr: Some(OcrConfig {
            pipeline: Some(OcrPipelineConfig {
                stages: vec![stage(cache_off)],
                quality_thresholds: OcrQualityThresholds::default(),
            }),
            ..OcrConfig::default()
        }),
        ..Default::default()
    };
    assert_eq!(
        fingerprint(&a, "application/pdf"),
        fingerprint(&b, "application/pdf"),
        "ocr.pipeline.stages[].vlm_config.cache is a cache-control field and must not \
         affect the extraction-cache key"
    );
}

#[test]
fn structured_extraction_llm_cache_does_not_change_the_cache_key() {
    use crate::core::config::StructuredExtractionConfig;

    let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
    let build = |llm| StructuredExtractionConfig {
        schema: serde_json::json!({"type": "object"}),
        schema_name: StructuredExtractionConfig::default_schema_name(),
        schema_description: None,
        strict: false,
        prompt: None,
        llm,
    };
    let a = ExtractionConfig {
        structured_extraction: Some(build(cache_on)),
        ..Default::default()
    };
    let b = ExtractionConfig {
        structured_extraction: Some(build(cache_off)),
        ..Default::default()
    };
    assert_eq!(
        fingerprint(&a, "text/plain"),
        fingerprint(&b, "text/plain"),
        "structured_extraction.llm.cache is a cache-control field and must not affect the \
         extraction-cache key"
    );
}

#[test]
fn ner_llm_cache_does_not_change_the_cache_key() {
    use crate::core::config::NerConfig;

    let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
    let a = ExtractionConfig {
        ner: Some(NerConfig {
            llm: Some(cache_on),
            ..NerConfig::default()
        }),
        ..Default::default()
    };
    let b = ExtractionConfig {
        ner: Some(NerConfig {
            llm: Some(cache_off),
            ..NerConfig::default()
        }),
        ..Default::default()
    };
    assert_eq!(
        fingerprint(&a, "text/plain"),
        fingerprint(&b, "text/plain"),
        "ner.llm.cache is a cache-control field and must not affect the extraction-cache key"
    );
}

#[test]
fn redaction_ner_llm_cache_does_not_change_the_cache_key() {
    use crate::core::config::{NerConfig, RedactionConfig};

    let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
    let build = |llm| ExtractionConfig {
        redaction: Some(RedactionConfig {
            ner: Some(NerConfig {
                llm: Some(llm),
                ..NerConfig::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_eq!(
        fingerprint(&build(cache_on), "text/plain"),
        fingerprint(&build(cache_off), "text/plain"),
        "redaction.ner.llm.cache is a cache-control field and must not affect the extraction-cache key"
    );
}

#[test]
fn summarization_llm_cache_does_not_change_the_cache_key() {
    use crate::core::config::SummarizationConfig;

    let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
    let a = ExtractionConfig {
        summarization: Some(SummarizationConfig {
            llm: Some(cache_on),
            ..SummarizationConfig::default()
        }),
        ..Default::default()
    };
    let b = ExtractionConfig {
        summarization: Some(SummarizationConfig {
            llm: Some(cache_off),
            ..SummarizationConfig::default()
        }),
        ..Default::default()
    };
    assert_eq!(
        fingerprint(&a, "text/plain"),
        fingerprint(&b, "text/plain"),
        "summarization.llm.cache is a cache-control field and must not affect the extraction-cache key"
    );
}

#[test]
fn translation_llm_cache_does_not_change_the_cache_key() {
    use crate::core::config::TranslationConfig;

    let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
    let build = |llm| TranslationConfig {
        max_segment_chars: 16_000,
        target_lang: "de".to_string(),
        source_lang: None,
        preserve_markup: false,
        llm,
    };
    let a = ExtractionConfig {
        translation: Some(build(cache_on)),
        ..Default::default()
    };
    let b = ExtractionConfig {
        translation: Some(build(cache_off)),
        ..Default::default()
    };
    assert_eq!(
        fingerprint(&a, "text/plain"),
        fingerprint(&b, "text/plain"),
        "translation.llm.cache is a cache-control field and must not affect the extraction-cache key"
    );
}

#[test]
fn page_classification_llm_cache_does_not_change_the_cache_key() {
    use crate::core::config::PageClassificationConfig;

    let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
    let build = |llm| PageClassificationConfig {
        max_pages: None,
        prompt_template: None,
        labels: vec!["invoice".to_string(), "receipt".to_string()],
        multi_label: false,
        llm,
    };
    let a = ExtractionConfig {
        page_classification: Some(build(cache_on)),
        ..Default::default()
    };
    let b = ExtractionConfig {
        page_classification: Some(build(cache_off)),
        ..Default::default()
    };
    assert_eq!(
        fingerprint(&a, "text/plain"),
        fingerprint(&b, "text/plain"),
        "page_classification.llm.cache is a cache-control field and must not affect the \
         extraction-cache key"
    );
}

#[test]
fn chunk_classification_llm_cache_does_not_change_the_cache_key() {
    use crate::core::config::{ChunkClassificationConfig, ChunkClassificationDefinition};

    let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
    let build = |llm| ChunkClassificationConfig {
        prompt_template: None,
        definitions: vec![ChunkClassificationDefinition {
            label: "topic".to_string(),
            description: "the chunk's topic".to_string(),
        }],
        llm,
        batch_size: ChunkClassificationConfig::default_batch_size(),
        max_concurrency: ChunkClassificationConfig::default_max_concurrency(),
    };
    let a = ExtractionConfig {
        chunk_classification: Some(build(cache_on)),
        ..Default::default()
    };
    let b = ExtractionConfig {
        chunk_classification: Some(build(cache_off)),
        ..Default::default()
    };
    assert_eq!(
        fingerprint(&a, "text/plain"),
        fingerprint(&b, "text/plain"),
        "chunk_classification.llm.cache is a cache-control field and must not affect the \
         extraction-cache key"
    );
}

#[test]
fn captioning_llm_cache_does_not_change_the_cache_key() {
    use crate::core::config::CaptioningConfig;

    let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
    let build = |llm| CaptioningConfig {
        max_images: None,
        llm,
        prompt: None,
        min_image_area: CaptioningConfig::default_min_image_area(),
        alt_text: Default::default(),
    };
    let a = ExtractionConfig {
        captioning: Some(build(cache_on)),
        ..Default::default()
    };
    let b = ExtractionConfig {
        captioning: Some(build(cache_off)),
        ..Default::default()
    };
    assert_eq!(
        fingerprint(&a, "image/png"),
        fingerprint(&b, "image/png"),
        "captioning.llm.cache is a cache-control field and must not affect the extraction-cache key"
    );
}

#[test]
fn image_classification_llm_cache_does_not_change_the_cache_key() {
    use crate::core::config::ImageClassificationConfig;

    let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
    let build = |llm| ImageClassificationConfig {
        llm,
        labels: ImageClassificationConfig::default_labels(),
        prompt: None,
        min_image_area: ImageClassificationConfig::default_min_image_area(),
        classify_below_confidence: ImageClassificationConfig::default_classify_below_confidence(),
    };
    let a = ExtractionConfig {
        image_classification: Some(build(cache_on)),
        ..Default::default()
    };
    let b = ExtractionConfig {
        image_classification: Some(build(cache_off)),
        ..Default::default()
    };
    assert_eq!(
        fingerprint(&a, "image/png"),
        fingerprint(&b, "image/png"),
        "image_classification.llm.cache is a cache-control field and must not affect the extraction-cache key"
    );
}

#[test]
fn captioning_alt_text_mode_changes_the_cache_key() {
    use crate::core::config::{CaptionAltTextMode, CaptioningConfig};

    let build = |alt_text| ExtractionConfig {
        captioning: Some(CaptioningConfig {
            max_images: None,
            llm: crate::core::config::LlmConfig::default(),
            prompt: None,
            min_image_area: CaptioningConfig::default_min_image_area(),
            alt_text,
        }),
        ..Default::default()
    };

    assert_ne!(
        fingerprint(&build(CaptionAltTextMode::Preserve), "image/png"),
        fingerprint(&build(CaptionAltTextMode::Replace), "image/png"),
        "captioning alt-text precedence changes rendered output and must affect the cache key"
    );
}

#[test]
fn chunking_embedding_llm_cache_does_not_change_the_cache_key() {
    use crate::core::config::{ChunkingConfig, EmbeddingConfig, EmbeddingModelType};

    let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
    let build = |llm| ExtractionConfig {
        chunking: Some(ChunkingConfig {
            embedding: Some(EmbeddingConfig {
                model: EmbeddingModelType::Llm { llm: Box::new(llm) },
                ..EmbeddingConfig::default()
            }),
            ..ChunkingConfig::default()
        }),
        ..Default::default()
    };
    let a = build(cache_on);
    let b = build(cache_off);
    assert_eq!(
        fingerprint(&a, "text/plain"),
        fingerprint(&b, "text/plain"),
        "chunking.embedding.model (EmbeddingModelType::Llm).cache is a cache-control field \
         and must not affect the extraction-cache key"
    );
}

/// Pinning test, not proof of the fix: an `LlmConfig` field that genuinely changes
/// extraction output (the model routed to) must still change the cache key.
#[test]
fn structured_extraction_llm_model_changes_the_cache_key() {
    use crate::core::config::{LlmConfig, StructuredExtractionConfig};

    let build = |model: &str| StructuredExtractionConfig {
        schema: serde_json::json!({"type": "object"}),
        schema_name: StructuredExtractionConfig::default_schema_name(),
        schema_description: None,
        strict: false,
        prompt: None,
        llm: LlmConfig {
            model: model.to_string(),
            ..LlmConfig::default()
        },
    };
    let a = ExtractionConfig {
        structured_extraction: Some(build("openai/gpt-4o-mini")),
        ..Default::default()
    };
    let b = ExtractionConfig {
        structured_extraction: Some(build("openai/gpt-4o")),
        ..Default::default()
    };
    assert_ne!(
        fingerprint(&a, "text/plain"),
        fingerprint(&b, "text/plain"),
        "the routed model changes the LLM output and must be part of the extraction-cache key"
    );
}

#[test]
fn html_output_with_a_css_file_has_no_fingerprint() {
    use crate::core::config::{HtmlOutputConfig, OutputFormat};

    let styled = |output_format: OutputFormat, html_output: HtmlOutputConfig| {
        let config = ExtractionConfig {
            output_format,
            html_output: Some(html_output),
            ..Default::default()
        };
        config_fingerprint(&isolated(&config), Some("text/plain")).is_some()
    };
    let css_file = || HtmlOutputConfig {
        css_file: Some("site.css".into()),
        ..Default::default()
    };
    let inline_css = HtmlOutputConfig {
        css: Some("p { color: red; }".to_string()),
        ..Default::default()
    };

    assert!(!styled(OutputFormat::Html, css_file()));
    assert!(styled(OutputFormat::Plain, css_file()));
    assert!(styled(OutputFormat::Html, inline_css));
}

#[test]
fn archive_image_ocr_rules_and_nested_fallback_affect_fingerprints() {
    use crate::core::config::ImageExtractionConfig;
    use std::collections::HashMap;

    let mut config = ExtractionConfig {
        images: Some(ImageExtractionConfig {
            archive_member_image_ocr: HashMap::from([("application/pdf".to_string(), false)]),
            ..Default::default()
        }),
        ..Default::default()
    };
    let original = fingerprint(&config, "application/zip");
    config
        .images
        .as_mut()
        .unwrap()
        .archive_member_image_ocr
        .insert("application/pdf".to_string(), true);
    assert_ne!(original, fingerprint(&config, "application/zip"));
    config.runtime.archive_member_image_ocr_override = Some(false);
    let fallback_off = fingerprint(&config, "application/zip");
    config.runtime.archive_member_image_ocr_override = Some(true);
    assert_ne!(fallback_off, fingerprint(&config, "application/zip"));
}
