use super::*;

fn legacy_read(metadata: crate::types::Metadata) -> crate::types::ExtractedDocument {
    crate::types::ExtractedDocument {
        metadata,
        ..Default::default()
    }
}

/// Verifies that formulas returned by a per-page OCR backend are accumulated and
/// renumbered to 1-indexed document page numbers by `extract_with_ocr`.
///
/// This exercises the same `formula.page = (page_idx + 1) as u32` accumulation
/// logic that is now replicated in `extract_mixed_ocr_native` for the mixed-OCR
/// path. Since `extract_mixed_ocr_native` requires real PDF bytes for rendering,
/// this test uses `extract_with_ocr` with in-memory images to validate that the
/// accumulation pattern works correctly end-to-end.
#[cfg(feature = "ocr")]
#[tokio::test]
async fn test_formulas_accumulated_and_renumbered_per_page() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::{BoundingBox, ExtractedDocument};
    use std::sync::Arc;

    struct FormulaMockBackend;

    #[async_trait::async_trait]
    impl OcrBackend for FormulaMockBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(ExtractedDocument {
                content: "page text".to_string(),
                formulas: vec![crate::types::Formula {
                    latex: "E = mc^2".to_string(),
                    bbox: Some(BoundingBox {
                        x0: 0.0,
                        y0: 0.0,
                        x1: 100.0,
                        y1: 50.0,
                    }),
                    page: None,
                }],
                ..Default::default()
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for FormulaMockBackend {
        fn name(&self) -> &str {
            "formula-mock-mixed-ocr"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let backend = Arc::new(FormulaMockBackend);
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([backend]);

    let tiny_image = {
        use image::ImageEncoder;
        use image::codecs::png::PngEncoder;
        use std::io::Cursor;
        let img = image::DynamicImage::new_rgb8(1, 1);
        let rgb = img.to_rgb8();
        let (w, h) = rgb.dimensions();
        let mut buf = Cursor::new(Vec::new());
        PngEncoder::new(&mut buf)
            .write_image(&rgb, w, h, image::ColorType::Rgb8.into())
            .unwrap();
        image::load_from_memory(&buf.into_inner()).unwrap()
    };
    let images = vec![tiny_image.clone(), tiny_image];

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "formula-mock-mixed-ocr".to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_with_ocr(
        None,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    let (_, _, _, _, _, _, _, _, formulas, _, _) = result.expect("extract_with_ocr should succeed");

    assert_eq!(formulas.len(), 2, "one formula per page, got {}", formulas.len());

    let mut pages: Vec<u32> = formulas
        .iter()
        .map(|f| f.page.expect("OCR formulas must have a renumbered page"))
        .collect();
    pages.sort_unstable();
    assert_eq!(
        pages,
        vec![1, 2],
        "formula pages must be renumbered to 1-indexed doc pages"
    );

    assert!(
        formulas.iter().all(|f| f.latex == "E = mc^2"),
        "formula latex must be preserved through accumulation"
    );
}

/// Test that inject_layout_config_to_backend handles non-object backend_options
/// by replacing with a fresh object instead of silently dropping the flag.
#[cfg(all(feature = "layout-detection", feature = "ocr"))]
#[test]
fn test_inject_layout_config_handles_non_object_backend_options() {
    use crate::core::config::LayoutDetectionConfig;
    let ocr_config = crate::core::config::OcrConfig {
        backend_options: Some(serde_json::json!("invalid")),
        ..Default::default()
    };

    let extraction_config = ExtractionConfig {
        layout: Some(LayoutDetectionConfig {
            enable_chart_understanding: true,
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = inject_layout_config_to_backend(&ocr_config, &extraction_config);

    assert!(result.backend_options.is_some());
    let opts = result.backend_options.unwrap();
    assert!(opts.is_object());
    assert_eq!(
        opts.get("enable_chart_understanding").and_then(|v| v.as_bool()),
        Some(true),
        "enable_chart_understanding should be injected into the new object"
    );
}

#[cfg(all(feature = "layout-detection", feature = "ocr"))]
#[test]
fn tesseract_reads_a_pdf_page_with_the_injected_layout_flag() {
    use crate::core::config::LayoutDetectionConfig;
    use crate::core::config::ocr::options::{TesseractOptions, parse_backend_options};

    let extraction_config = ExtractionConfig {
        ocr: None,
        layout: Some(LayoutDetectionConfig::default()),
        ..Default::default()
    };
    let ocr_config = crate::extractors::pdf::ocr::resolve_ocr_config(&extraction_config);

    let injected = inject_layout_config_to_backend(&ocr_config, &extraction_config);

    assert_eq!(
        injected.backend_options,
        Some(serde_json::json!({ "use_cache": false, "enable_chart_understanding": false }))
    );
    parse_backend_options::<TesseractOptions>("tesseract", injected.backend_options.as_ref(), injected.call_context)
        .expect("the Tesseract option parser accepts the config the route built");
}

#[cfg(all(
    feature = "layout-detection",
    feature = "ocr",
    any(
        feature = "candle-trocr",
        feature = "candle-paddleocr-vl",
        all(feature = "candle-deepseek-ocr", not(target_arch = "wasm32"))
    )
))]
#[test]
fn layout_chart_flag_does_not_invalidate_other_candle_options() {
    use crate::core::config::{LayoutDetectionConfig, OcrConfig};
    use crate::plugins::set::PluginSet;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use serde_json::json;
    use std::sync::Arc;

    struct ChartHookBackend(&'static str);

    impl Plugin for ChartHookBackend {
        fn name(&self) -> &str {
            self.0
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
    impl OcrBackend for ChartHookBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::types::ExtractedDocument> {
            unreachable!("this test only exercises config preparation")
        }
    }

    let backends = [
        #[cfg(feature = "candle-trocr")]
        "candle-trocr",
        #[cfg(feature = "candle-paddleocr-vl")]
        "candle-paddleocr-vl",
        #[cfg(all(feature = "candle-deepseek-ocr", not(target_arch = "wasm32")))]
        "candle-deepseek-ocr",
    ];
    let plugins = PluginSet::with_ocr_backends([]);
    let custom_backend = backends[0];
    let custom_plugins = PluginSet::with_only_ocr_backend(Arc::new(ChartHookBackend(custom_backend)));
    for enabled in [false, true] {
        let extraction_config = ExtractionConfig {
            layout: Some(LayoutDetectionConfig {
                enable_chart_understanding: enabled,
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        for backend in backends {
            let config = OcrConfig {
                backend: backend.into(),
                backend_options: Some(json!({"cache_dir": "local-model-cache"})),
                ..Default::default()
            };
            let injected = inject_layout_config_to_backend(&config, &extraction_config);

            crate::candle_ocr::validate_backend_options(backend, injected.backend_options.as_ref())
                .unwrap_or_else(|error| panic!("{backend}, chart understanding {enabled}: {error}"));
            assert_eq!(injected.backend_options, config.backend_options);
        }

        let custom_extraction = extraction_config.clone().with_plugin_set(custom_plugins.clone());
        let custom_config = OcrConfig {
            backend: custom_backend.into(),
            ..Default::default()
        };
        let injected = inject_layout_config_to_backend(&custom_config, &custom_extraction);
        assert_eq!(
            injected.backend_options,
            Some(json!({"enable_chart_understanding": enabled}))
        );

        for backend in ["candle-glm-ocr", "custom-chart-ocr"] {
            let config = OcrConfig {
                backend: backend.into(),
                ..Default::default()
            };
            let injected = inject_layout_config_to_backend(&config, &extraction_config);
            assert_eq!(
                injected.backend_options,
                Some(json!({"enable_chart_understanding": enabled}))
            );
            #[cfg(all(feature = "candle-glm-ocr", not(target_arch = "wasm32")))]
            if backend == "candle-glm-ocr" {
                crate::candle_ocr::validate_backend_options(backend, injected.backend_options.as_ref()).unwrap();
            }
        }
    }
}

#[cfg(all(feature = "layout-detection", feature = "ocr"))]
#[test]
fn layout_ocr_config_should_force_word_elements_for_internal_consumers() {
    let config = crate::core::config::OcrConfig {
        element_config: Some(crate::types::OcrElementConfig {
            include_elements: false,
            min_level: crate::types::OcrElementLevel::Line,
            min_confidence: 0.75,
            build_hierarchy: true,
        }),
        ..Default::default()
    };

    let result = ensure_elements_enabled(&config);
    let element_config = result.element_config.expect("layout OCR must request elements");

    assert!(element_config.include_elements);
    assert_eq!(element_config.min_level, crate::types::OcrElementLevel::Word);
    assert_eq!(element_config.min_confidence, 0.75);
    assert!(element_config.build_hierarchy);
}

#[cfg(all(feature = "layout-detection", feature = "ocr"))]
#[test]
fn public_ocr_elements_should_preserve_requested_granularity_and_confidence() {
    let elements = vec![
        test_ocr_element("word", crate::types::OcrElementLevel::Word, 0.9),
        test_ocr_element("weak word", crate::types::OcrElementLevel::Word, 0.4),
        test_ocr_element("line", crate::types::OcrElementLevel::Line, 0.8),
        test_ocr_element("block", crate::types::OcrElementLevel::Block, 0.95),
        test_ocr_element("page", crate::types::OcrElementLevel::Page, 0.95),
    ];
    let no_elements = crate::core::config::OcrConfig::default();
    let line_elements = ocr_config_requesting_elements(crate::types::OcrElementLevel::Line, 0.5);
    let word_elements = ocr_config_requesting_elements(crate::types::OcrElementLevel::Word, 0.5);
    let block_elements = ocr_config_requesting_elements(crate::types::OcrElementLevel::Block, 0.0);
    let page_elements = ocr_config_requesting_elements(crate::types::OcrElementLevel::Page, 0.0);

    assert!(filter_public_ocr_elements(&elements, &no_elements).is_empty());
    assert_eq!(
        element_texts(filter_public_ocr_elements(&elements, &line_elements)),
        vec!["line", "block", "page"]
    );
    assert_eq!(
        element_texts(filter_public_ocr_elements(&elements, &word_elements)),
        vec!["word", "line", "block", "page"]
    );
    assert_eq!(
        element_texts(filter_public_ocr_elements(&elements, &block_elements)),
        vec!["block", "page"]
    );
    assert_eq!(
        element_texts(filter_public_ocr_elements(&elements, &page_elements)),
        vec!["page"]
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_numeric_table_with_short_tokens_no_ocr() {
    let text = numeric_table_text();
    let thresholds = t();

    let stats = NativeTextStats::compute(&text, &thresholds);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);

    assert!(
        stats.non_whitespace >= 300,
        "Test setup: numeric table should have 300+ non-whitespace chars, got {}",
        stats.non_whitespace
    );
    assert!(
        decision.avg_non_whitespace >= 100.0,
        "Test setup: numeric table should have avg_non_whitespace >= 100, got {:.2}",
        decision.avg_non_whitespace
    );

    // The fixture is still deliberately hostile-looking -- dense, and dominated by
    // one- and two-character tokens. What changed is that a bare number is no longer
    // counted as a fragmented *word*: there are no words here to fragment, so the
    // ratio abstains at 0.00 instead of reading >0.5. The property this test exists
    // for is unchanged and asserted below: a dense numeric table must not trigger
    // OCR fallback. ~keep
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let short_tokens = tokens.iter().filter(|w| w.len() <= 2).count();
    assert!(
        short_tokens * 2 > tokens.len(),
        "Test setup: numeric table should be dominated by short tokens, got {}/{}",
        short_tokens,
        tokens.len()
    );
    assert_eq!(
        stats.fragmented_word_ratio, 0.0,
        "a numeric table carries no alphabetic words to fragment, so the ratio must abstain"
    );

    assert!(
        !decision.fallback,
        "Numeric table with substantial content should NOT trigger OCR fallback. \
             Stats: non_ws={}, avg_word_len={:.2}, frag_ratio={:.2}",
        stats.non_whitespace, stats.avg_word_length, stats.fragmented_word_ratio
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_formula_page_with_short_tokens_no_ocr() {
    let text = formula_text();
    let thresholds = t();

    let stats = NativeTextStats::compute(&text, &thresholds);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);

    assert!(
        stats.non_whitespace >= 500,
        "Test setup: formula text should have 500+ non-whitespace chars, got {}",
        stats.non_whitespace
    );

    let would_trigger_old_logic = stats.fragmented_word_ratio >= thresholds.max_fragmented_word_ratio
        && stats.meaningful_words < thresholds.min_meaningful_words;

    assert!(
        !decision.fallback,
        "Formula page with substantial content should NOT trigger OCR fallback. \
             Would trigger old logic: {}, frag={:.2}, meaningful={}",
        would_trigger_old_logic, stats.fragmented_word_ratio, stats.meaningful_words
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_sparse_form_triggers_ocr() {
    let text = sparse_form_text();
    let thresholds = t();

    let stats = NativeTextStats::compute(&text, &thresholds);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);

    eprintln!(
        "Sparse form stats: non_ws={}, avg_non_ws={:.2}, meaningful_words={}, fallback={}",
        stats.non_whitespace, decision.avg_non_whitespace, stats.meaningful_words, decision.fallback
    );

    assert!(
        stats.non_whitespace < 100,
        "Test setup: sparse form should have <100 non-whitespace chars, got {}",
        stats.non_whitespace
    );

    assert!(
        decision.fallback,
        "Sparse form (legitimately few chars) SHOULD trigger OCR fallback. Stats: non_ws={}, meaningful={}",
        stats.non_whitespace, stats.meaningful_words
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_short_token_dense_content_no_ocr() {
    let mut text = String::new();
    for i in 0..20 {
        text.push_str(&format!("Row{} ", i));

        for j in 0..15 {
            let val = (i * 13 + j * 7) % 5000;
            text.push_str(&format!("{} ", val));
        }
        text.push('\n');
    }

    let thresholds = t();
    let stats = NativeTextStats::compute(&text, &thresholds);
    let decision = evaluate_native_text_for_ocr(&text, Some(1), &thresholds);

    assert!(
        decision.avg_non_whitespace >= 100.0,
        "Test setup: should have avg_non_whitespace >= 100, got {:.2}",
        decision.avg_non_whitespace
    );
    assert!(
        stats.fragmented_word_ratio < 0.80,
        "Test setup: should be sub-critical < 0.80, got {:.2}",
        stats.fragmented_word_ratio
    );

    assert!(
        !decision.fallback,
        "Dense numeric table should NOT trigger OCR fallback"
    );
}

#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
#[test]
fn ocr_layout_dimensions_use_valid_processed_image_metadata() {
    let mut metadata = crate::types::Metadata::default();
    metadata.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(),
        serde_json::json!(2000),
    );
    metadata.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(),
        serde_json::json!(3000),
    );

    assert_eq!(resolved_ocr_layout_dimensions(&metadata, 1000, 1500), (2000, 3000));
}

#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
#[test]
fn ocr_layout_dimensions_fall_back_for_incomplete_or_invalid_metadata() {
    let mut metadata = crate::types::Metadata::default();
    metadata.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(),
        serde_json::json!(0),
    );
    metadata.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(),
        serde_json::json!(3000),
    );

    assert_eq!(resolved_ocr_layout_dimensions(&metadata, 1000, 1500), (1000, 1500));

    metadata.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(),
        serde_json::json!(2000),
    );
    metadata
        .additional
        .remove(crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY);

    assert_eq!(resolved_ocr_layout_dimensions(&metadata, 1000, 1500), (1000, 1500));
}

#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
#[test]
fn detection_scaling_targets_ocr_coordinate_space() {
    let detection = crate::layout::DetectionResult {
        page_width: 1000,
        page_height: 1500,
        detections: vec![crate::layout::LayoutDetection {
            class_name: crate::layout::LayoutClass::SectionHeader,
            confidence: 0.9,
            bbox: crate::layout::BBox {
                x1: 100.0,
                y1: 200.0,
                x2: 400.0,
                y2: 300.0,
            },
            quad: Some(vec![
                crate::layout::Point2D { x: 100.0, y: 200.0 },
                crate::layout::Point2D { x: 400.0, y: 200.0 },
                crate::layout::Point2D { x: 400.0, y: 300.0 },
                crate::layout::Point2D { x: 100.0, y: 300.0 },
            ]),
        }],
        deformation: None,
    };

    let scaled = scale_detection_to_dimensions(&detection, 2000, 3000);

    assert_eq!(scaled.page_width, 2000);
    assert_eq!(scaled.page_height, 3000);
    assert_eq!(scaled.detections[0].bbox.x1, 200.0);
    assert_eq!(scaled.detections[0].bbox.y1, 400.0);
    assert_eq!(scaled.detections[0].bbox.x2, 800.0);
    assert_eq!(scaled.detections[0].bbox.y2, 600.0);
    let quad = scaled.detections[0].quad.as_ref().expect("quad scales with the bbox");
    assert_eq!(
        (quad[0].x, quad[0].y, quad[2].x, quad[2].y),
        (200.0, 400.0, 800.0, 600.0)
    );
}

/// #665: the mixed OCR route (`--ocr-scanned-pages` / `force_ocr_pages` / the per-page
/// fallback) never threaded layout detections down into per-page OCR assembly at all --
/// `extract_with_ocr_for_page`'s `layout_detections` parameter was hardcoded to `None` on
/// this route, so `--layout` alone produced byte-identical output with zero layout log
/// lines. `detection_for_mixed_route_page` is the lookup that closes that gap: given the
/// whole-document layout pass's per-page `Vec<DetectionResult>`, it returns exactly the
/// entry for a page's own document-wide 0-based index, unmodified.
///
/// Fails on unfixed code two ways: (1) `detection_for_mixed_route_page` does not exist on
/// the mixed route at all before this fix, so this fails to compile; (2) if the fix's
/// per-page alignment regresses to an off-by-one (e.g. reading `page_idx + 1` or
/// `page_idx - 1`), the middle assertion below fails because it would return page 0's or
/// page 2's very different `page_width`/`page_height`/bbox values instead of page 1's.
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn detection_for_mixed_route_page_selects_the_aligned_page_without_transforming_it() {
    let page0 = crate::layout::DetectionResult {
        page_width: 111,
        page_height: 222,
        detections: Vec::new(),
        deformation: None,
    };
    let page1 = crate::layout::DetectionResult {
        page_width: 333,
        page_height: 444,
        detections: vec![crate::layout::LayoutDetection {
            class_name: crate::layout::LayoutClass::SectionHeader,
            confidence: 0.95,
            bbox: crate::layout::BBox {
                x1: 10.0,
                y1: 20.0,
                x2: 30.0,
                y2: 40.0,
            },
            quad: None,
        }],
        deformation: None,
    };
    let page2 = crate::layout::DetectionResult {
        page_width: 555,
        page_height: 666,
        detections: Vec::new(),
        deformation: None,
    };
    let detections = vec![page0, page1, page2];

    let found = detection_for_mixed_route_page(Some(&detections), 1).expect("page index 1 must have a detection");

    // Pinned to page 1's exact pixel-space numbers -- not page 0's or page 2's, and not a
    // rescaled derivative of them. Any coordinate transform belongs downstream, inside
    // `extract_with_ocr_for_page` (`scale_detection_to_dimensions` /
    // `scale_detection_to_ocr_coordinates`), not in this lookup.
    assert_eq!(found.page_width, 333);
    assert_eq!(found.page_height, 444);
    assert_eq!(found.detections.len(), 1);
    assert_eq!(found.detections[0].bbox.x1, 10.0);
    assert_eq!(found.detections[0].bbox.y1, 20.0);
    assert_eq!(found.detections[0].bbox.x2, 30.0);
    assert_eq!(found.detections[0].bbox.y2, 40.0);

    assert!(
        detection_for_mixed_route_page(Some(&detections), 5).is_none(),
        "an out-of-range page index must not silently return a neighboring page's detection"
    );
    assert!(
        detection_for_mixed_route_page(None, 1).is_none(),
        "no whole-document layout pass ran (e.g. layout not configured) must mean no detection for any page"
    );
}

/// #665: on the mixed OCR route, layout is only reachable when the single configured
/// backend is wrapped in a one-stage pipeline and driven through `run_ocr_pipeline_for_page`
/// -- the only per-page entry point that accepts `layout_detections` at all. Before this
/// fix, `single_stage_pipeline_for_layout` did not exist, so this fails to compile on
/// unfixed code. Pins the synthesized stage's fields (particularly `backend` and
/// `language`, which the fix must copy from the real `OcrConfig` rather than defaulting)
/// and the derived quality thresholds, since a wrong backend name here would silently
/// route pages to the wrong OCR engine while still calling it "layout enabled".
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn single_stage_pipeline_for_layout_wraps_the_configured_backend() {
    let ocr_config = crate::core::config::OcrConfig {
        backend: "paddleocr".to_string(),
        language: vec!["deu".to_string()],
        ..Default::default()
    };

    let pipeline = single_stage_pipeline_for_layout(&ocr_config);

    assert_eq!(
        pipeline.stages.len(),
        1,
        "must wrap the single configured backend in exactly one stage"
    );
    assert_eq!(pipeline.stages[0].backend, "paddleocr");
    assert_eq!(pipeline.stages[0].priority, 100);
    assert_eq!(pipeline.stages[0].language, Some(vec!["deu".to_string()]));
    assert!(
        (pipeline.quality_thresholds.pipeline_min_quality - ocr_config.effective_thresholds().pipeline_min_quality)
            .abs()
            < f64::EPSILON,
        "must use the ocr config's own effective thresholds rather than an arbitrary default"
    );
}

#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn single_stage_pipeline_for_layout_leaves_an_english_alias_unset() {
    let ocr_config = crate::core::config::OcrConfig {
        language: vec!["en".to_string()],
        ..Default::default()
    };

    let pipeline = single_stage_pipeline_for_layout(&ocr_config);

    assert_eq!(pipeline.stages[0].language, None);
}

/// The pipeline runner replaces the OCR config's `vlm_config` with each stage's own, so a
/// stage built without it fails every page with "VLM OCR requires vlm_config to be set".
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn single_stage_pipeline_for_layout_keeps_the_vlm_config() {
    let vlm_config = crate::core::config::LlmConfig {
        model: "openai/gpt-4o".to_string(),
        ..Default::default()
    };
    let ocr_config = crate::core::config::OcrConfig {
        backend: "vlm".to_string(),
        vlm_config: Some(vlm_config.clone()),
        ..Default::default()
    };

    let pipeline = single_stage_pipeline_for_layout(&ocr_config);

    assert_eq!(pipeline.stages[0].vlm_config, Some(vlm_config));
}

#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
#[test]
fn ocr_detection_rotation_matches_clockwise_90_pixel_transform() {
    let metadata = rotated_ocr_metadata(200, 100, 270);
    let read = crate::types::ExtractedDocument {
        metadata,
        ..Default::default()
    };
    let scaled = scale_detection_to_ocr_coordinates(&rotation_test_detection(), &read, 100, 200);
    let bbox = scaled.detections[0].bbox;

    assert_eq!((scaled.page_width, scaled.page_height), (200, 100));
    assert_eq!((bbox.x1, bbox.y1, bbox.x2, bbox.y2), (140.0, 10.0, 180.0, 30.0));
}

#[cfg(feature = "layout-detection")]
#[test]
fn ocr_detection_rotation_matches_180_pixel_transform() {
    let metadata = rotated_ocr_metadata(100, 200, 180);
    let read = crate::types::ExtractedDocument {
        metadata,
        ..Default::default()
    };
    let scaled = scale_detection_to_ocr_coordinates(&rotation_test_detection(), &read, 100, 200);
    let bbox = scaled.detections[0].bbox;

    assert_eq!((scaled.page_width, scaled.page_height), (100, 200));
    assert_eq!((bbox.x1, bbox.y1, bbox.x2, bbox.y2), (70.0, 140.0, 90.0, 180.0));
}

#[cfg(feature = "layout-detection")]
#[test]
fn ocr_detection_rotation_matches_clockwise_270_pixel_transform() {
    let metadata = rotated_ocr_metadata(200, 100, 90);
    let read = crate::types::ExtractedDocument {
        metadata,
        ..Default::default()
    };
    let scaled = scale_detection_to_ocr_coordinates(&rotation_test_detection(), &read, 100, 200);
    let bbox = scaled.detections[0].bbox;

    assert_eq!((scaled.page_width, scaled.page_height), (200, 100));
    assert_eq!((bbox.x1, bbox.y1, bbox.x2, bbox.y2), (20.0, 70.0, 60.0, 90.0));
}

#[cfg(feature = "layout-detection")]
#[test]
fn missing_table_model_on_the_force_ocr_route_warns_once_per_cause() {
    use crate::core::config::layout::{LayoutDetectionConfig, TableModel};
    use crate::layout::{BBox, DetectionResult, LayoutClass, LayoutDetection};

    let pages = |class| {
        vec![DetectionResult {
            page_width: 100,
            page_height: 100,
            detections: vec![LayoutDetection::new(class, 0.9, BBox::new(0.0, 0.0, 50.0, 50.0))],
            deformation: None,
        }]
    };
    let config = |table_model| ExtractionConfig {
        layout: Some(LayoutDetectionConfig {
            table_model,
            ..Default::default()
        }),
        ..Default::default()
    };
    let table_pages = pages(LayoutClass::Table);

    let warning = tatr_unavailable_warning(&config(TableModel::Tatr), Some(&table_pages), false)
        .expect("a table region and no model must warn");
    assert_eq!(warning.source, "pdf_tables");
    assert!(warning.message.contains("the TATR table model is not available"));

    assert!(tatr_unavailable_warning(&config(TableModel::Tatr), Some(&table_pages), true).is_none());
    assert!(tatr_unavailable_warning(&config(TableModel::Disabled), Some(&table_pages), false).is_none());
    assert!(tatr_unavailable_warning(&config(TableModel::Tatr), Some(&pages(LayoutClass::Text)), false).is_none());
    assert!(tatr_unavailable_warning(&config(TableModel::Tatr), None, false).is_none());

    let publishable_after = |model_held| {
        use crate::core::extractor::cacheability::{can_publish_outer_result, scope};
        let (config, pages) = (config(TableModel::Tatr), table_pages.clone());
        tokio_test::block_on(scope(async move {
            let _ = tatr_unavailable_warning(&config, Some(&pages), model_held);
            can_publish_outer_result()
        }))
    };
    assert!(publishable_after(true));
    assert!(
        !publishable_after(false),
        "tables read without the model are not cached"
    );
}

#[cfg(feature = "layout-detection")]
#[test]
fn force_ocr_route_loads_the_table_model_only_for_table_regions() {
    use crate::core::config::layout::{LayoutDetectionConfig, TableModel};
    use crate::layout::{BBox, DetectionResult, LayoutClass, LayoutDetection};

    let pages = |classes: &[LayoutClass]| {
        vec![DetectionResult {
            page_width: 100,
            page_height: 100,
            detections: classes
                .iter()
                .map(|class| LayoutDetection::new(*class, 0.9, BBox::new(0.0, 0.0, 50.0, 50.0)))
                .collect(),
            deformation: None,
        }]
    };
    let config = |table_model| ExtractionConfig {
        layout: Some(LayoutDetectionConfig {
            table_model,
            ..Default::default()
        }),
        ..Default::default()
    };

    assert!(pdf_ocr_needs_table_model(
        &config(TableModel::Tatr),
        Some(&pages(&[LayoutClass::Text, LayoutClass::Table]))
    ));
    assert!(!pdf_ocr_needs_table_model(
        &config(TableModel::Tatr),
        Some(&pages(&[LayoutClass::Text, LayoutClass::Picture]))
    ));
    assert!(!pdf_ocr_needs_table_model(&config(TableModel::Tatr), Some(&pages(&[]))));
    assert!(!pdf_ocr_needs_table_model(&config(TableModel::Tatr), None));
    assert!(!pdf_ocr_needs_table_model(
        &config(TableModel::Disabled),
        Some(&pages(&[LayoutClass::Table]))
    ));
}

/// GH#1813: the force-OCR PDF route gated TATR on `layout_detections.is_some()` alone, so a
/// user who set `table_model = "disabled"` still got TATR tables. `TableModel::` was read only
/// on the native route and for standalone images.
#[cfg(feature = "layout-detection")]
#[test]
fn disabled_table_model_turns_off_tatr_on_the_force_ocr_route() {
    use crate::core::config::layout::{LayoutDetectionConfig, TableModel};

    let disabled = crate::core::config::ExtractionConfig {
        layout: Some(LayoutDetectionConfig {
            table_model: TableModel::Disabled,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(
        !pdf_ocr_table_recognition_enabled(&disabled),
        "table_model = \"disabled\" must stop the route from checking out a TATR model"
    );

    let tatr = crate::core::config::ExtractionConfig {
        layout: Some(LayoutDetectionConfig {
            table_model: TableModel::Tatr,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(
        pdf_ocr_table_recognition_enabled(&tatr),
        "the default TATR model must still run, or this gate would disable the feature outright"
    );
    assert!(
        pdf_ocr_table_recognition_enabled(&crate::core::config::ExtractionConfig::default()),
        "no layout config at all must keep today's behaviour rather than read as disabled"
    );
}

#[cfg(feature = "layout-detection")]
#[test]
fn invalid_rotation_metadata_preserves_dimension_only_fallback() {
    let metadata = rotated_ocr_metadata(200, 400, 45);
    let read = crate::types::ExtractedDocument {
        metadata,
        ..Default::default()
    };
    let scaled = scale_detection_to_ocr_coordinates(&rotation_test_detection(), &read, 100, 200);
    let bbox = scaled.detections[0].bbox;

    assert_eq!((scaled.page_width, scaled.page_height), (200, 400));
    assert_eq!((bbox.x1, bbox.y1, bbox.x2, bbox.y2), (20.0, 40.0, 60.0, 120.0));
}

#[cfg(feature = "layout-detection")]
#[test]
fn rotated_ocr_elements_transform_back_to_render_coordinates() {
    let cases = [
        (270, (140, 10, 40, 20)),
        (180, (70, 140, 20, 40)),
        (90, (20, 70, 40, 20)),
    ];

    for (orientation, (left, top, width, height)) in cases {
        let metadata = if orientation == 180 {
            rotated_ocr_metadata(100, 200, orientation)
        } else {
            rotated_ocr_metadata(200, 100, orientation)
        };
        let element = crate::types::OcrElement {
            text: "heading".to_string(),
            geometry: crate::types::OcrBoundingGeometry::Rectangle {
                left,
                top,
                width,
                height,
            },
            ..Default::default()
        };

        let transformed = transform_ocr_elements_to_render_space(&[element], &legacy_read(metadata), 100, 200)
            .expect("a usable orientation and a 1:1 scale must produce a transform");

        assert_eq!(
            transformed[0].geometry,
            crate::types::OcrBoundingGeometry::Rectangle {
                left: 10,
                top: 20,
                width: 20,
                height: 40,
            },
            "orientation {orientation}"
        );
    }
}

/// GH#1813: an unusable orientation must report that no transform exists, not hand back
/// untransformed geometry. The old passthrough was silent and destructive -- the caller fed
/// those processed-space boxes to TATR against a render-space crop, the cell-overlap filter
/// dropped every one, and the region published a table with none of the page's values.
#[cfg(feature = "layout-detection")]
#[test]
fn invalid_ocr_element_metadata_reports_no_usable_transform() {
    let metadata = rotated_ocr_metadata(200, 400, 45);
    let element = crate::types::OcrElement {
        text: "heading".to_string(),
        geometry: crate::types::OcrBoundingGeometry::Rectangle {
            left: 20,
            top: 40,
            width: 60,
            height: 80,
        },
        ..Default::default()
    };

    assert!(
        transform_ocr_elements_to_render_space(std::slice::from_ref(&element), &legacy_read(metadata), 100, 200)
            .is_none(),
        "auto_rotated with an unusable orientation must not yield a transform"
    );
}

/// GH#1813: absent processed dimensions and an aspect-ratio mismatch are both "these are not
/// the same raster", and neither may be answered with untransformed geometry. The absent-dims
/// case is the one the PDF route hit in practice; the mismatch case is the bar the
/// standalone-image route already applied and this route did not.
#[cfg(feature = "layout-detection")]
#[test]
fn untrustworthy_processed_dimensions_report_no_usable_transform() {
    let element = crate::types::OcrElement {
        text: "heading".to_string(),
        geometry: crate::types::OcrBoundingGeometry::Rectangle {
            left: 20,
            top: 40,
            width: 60,
            height: 80,
        },
        ..Default::default()
    };

    assert!(
        transform_ocr_elements_to_render_space(
            std::slice::from_ref(&element),
            &crate::types::ExtractedDocument::default(),
            100,
            200
        )
        .is_none(),
        "a backend that reported no processed dimensions must not yield a transform"
    );

    let mut mismatched = crate::types::Metadata::default();
    mismatched.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(),
        serde_json::json!(200),
    );
    mismatched.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(),
        serde_json::json!(200),
    );
    assert!(
        transform_ocr_elements_to_render_space(std::slice::from_ref(&element), &legacy_read(mismatched), 100, 200)
            .is_none(),
        "a 0.5x/1.0x scale pair is not one raster scaled to another, so no transform exists"
    );

    let mut uniform = crate::types::Metadata::default();
    uniform.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(),
        serde_json::json!(200),
    );
    uniform.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(),
        serde_json::json!(400),
    );
    let transformed =
        transform_ocr_elements_to_render_space(std::slice::from_ref(&element), &legacy_read(uniform), 100, 200)
            .expect("a uniform 0.5x downscale is exactly what this transform exists to apply");
    assert_eq!(
        transformed[0].geometry,
        crate::types::OcrBoundingGeometry::Rectangle {
            left: 10,
            top: 20,
            width: 30,
            height: 40,
        },
        "Tesseract's 300 dpi word boxes must land inside the render raster the table crop comes from"
    );
}

/// #57 — a table recognised on an OCR-replaced page must survive the merge into
/// the parent document, both as a `tables` entry and as a referencing element.
#[test]
fn should_keep_ocr_page_tables_when_page_is_replaced_by_ocr() {
    use crate::types::internal::ElementKind;

    let mut doc = native_two_page_document();
    let mut ocr_results = ahash::AHashMap::new();
    ocr_results.insert(2u32, "ocr prose".to_string());
    let mut structured = ahash::AHashMap::new();
    structured.insert(2u32, structured_ocr_page_with_table(2));

    merge_structured_ocr_pages_into_internal_document(&mut doc, &ocr_results, &structured);

    assert_eq!(doc.tables.len(), 1, "the OCR'd page's table must survive the merge");
    assert_eq!(crate::table_to_markdown(&doc.tables[0]), "| a | b |\n| --- | --- |\n");
    assert_eq!(doc.tables[0].page_number, 2);

    let table_indices: Vec<u32> = doc
        .elements
        .iter()
        .filter_map(|element| match element.kind {
            ElementKind::Table { table_index } => Some(table_index),
            _ => None,
        })
        .collect();
    assert_eq!(
        table_indices,
        vec![0],
        "exactly one table element, re-indexed into the parent's table collection"
    );
    assert!(
        doc.elements.iter().any(|element| element.text == "ocr prose"),
        "the structured OCR text must be used, not the raw-text fallback"
    );
    assert!(
        !doc.elements.iter().any(|element| element.text == "native page two"),
        "the replaced page's native prose must be gone"
    );
}

/// #59 — page assets are re-indexed against the parent's collections instead of
/// falling back to splitting raw text, so the asset-to-page association survives.
#[test]
fn should_reindex_ocr_page_assets_against_parent_collections() {
    use crate::types::internal::ElementKind;

    let mut doc = native_two_page_document();
    // Parent already owns one table and one image; the OCR page's assets must be
    // appended after them, and their references rebased accordingly.
    doc.push_table(ocr_table("| pre-existing |", 1));
    doc.push_image(crate::types::ExtractedImage {
        image_index: 0,
        page_number: Some(1),
        ..Default::default()
    });

    let mut page_doc = structured_ocr_page_with_table(2);
    let image_index = page_doc.push_image(crate::types::ExtractedImage {
        image_index: 0,
        page_number: None,
        ..Default::default()
    });
    page_doc.push_element(
        crate::types::internal::InternalElement::text(ElementKind::Image { image_index }, "", 0).with_page(2),
    );

    let mut ocr_results = ahash::AHashMap::new();
    ocr_results.insert(2u32, "ocr prose".to_string());
    let mut structured = ahash::AHashMap::new();
    structured.insert(2u32, page_doc);

    merge_structured_ocr_pages_into_internal_document(&mut doc, &ocr_results, &structured);

    assert_eq!(doc.tables.len(), 2);
    assert_eq!(crate::table_to_markdown(&doc.tables[0]), "| pre-existing |\n| --- |\n");
    assert_eq!(crate::table_to_markdown(&doc.tables[1]), "| a | b |\n| --- | --- |\n");
    assert_eq!(doc.images.len(), 2);
    assert_eq!(doc.images[1].image_index, 1, "merged image must be re-indexed to 1");
    assert_eq!(
        doc.images[1].page_number,
        Some(2),
        "merged image must stay associated with its OCR page"
    );

    let merged_table_index = doc.elements.iter().find_map(|element| match element.kind {
        ElementKind::Table { table_index } => Some(table_index),
        _ => None,
    });
    let merged_image_index = doc.elements.iter().find_map(|element| match element.kind {
        ElementKind::Image { image_index } => Some(image_index),
        _ => None,
    });
    assert_eq!(
        merged_table_index,
        Some(1),
        "table reference rebased onto parent index 1"
    );
    assert_eq!(
        merged_image_index,
        Some(1),
        "image reference rebased onto parent index 1"
    );
}

/// #59 — a page document carrying a table that its own element list never
/// references still contributes a reference, so the table is reachable.
#[test]
fn should_emit_reference_for_unreferenced_ocr_page_table() {
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    use crate::types::ocr_elements::OcrElementLevel;

    let mut page_doc = InternalDocument::new("pdf");
    page_doc.push_element(
        InternalElement::text(
            ElementKind::OcrText {
                level: OcrElementLevel::Block,
            },
            "ocr prose",
            0,
        )
        .with_page(2),
    );
    page_doc.push_table(ocr_table("| orphan |", 2));

    let mut doc = native_two_page_document();
    let mut ocr_results = ahash::AHashMap::new();
    ocr_results.insert(2u32, "ocr prose".to_string());
    let mut structured = ahash::AHashMap::new();
    structured.insert(2u32, page_doc);

    merge_structured_ocr_pages_into_internal_document(&mut doc, &ocr_results, &structured);

    assert_eq!(doc.tables.len(), 1);
    assert_eq!(crate::table_to_markdown(&doc.tables[0]), "| orphan |\n| --- |\n");
    let table_indices: Vec<u32> = doc
        .elements
        .iter()
        .filter_map(|element| match element.kind {
            ElementKind::Table { table_index } => Some(table_index),
            _ => None,
        })
        .collect();
    assert_eq!(table_indices, vec![0]);
}

/// #60 — `prebuilt_ocr_elements` carried by an OCR page reach the parent document.
#[test]
fn should_carry_ocr_page_elements_into_parent_document() {
    let mut page_doc = structured_ocr_page_with_table(2);
    page_doc.prebuilt_ocr_elements = Some(vec![crate::types::OcrElement {
        text: "word".to_string(),
        page_number: 1,
        ..Default::default()
    }]);

    let mut doc = native_two_page_document();
    let mut ocr_results = ahash::AHashMap::new();
    ocr_results.insert(2u32, "ocr prose".to_string());
    let mut structured = ahash::AHashMap::new();
    structured.insert(2u32, page_doc);

    merge_structured_ocr_pages_into_internal_document(&mut doc, &ocr_results, &structured);

    let elements = doc.prebuilt_ocr_elements.expect("OCR elements must reach the parent");
    assert_eq!(elements.len(), 1);
    assert_eq!(elements[0].text, "word");
    assert_eq!(elements[0].page_number, 2, "element must be renumbered onto its page");
}

#[test]
fn selected_automatic_ocr_merge_keeps_page_segmentation_metadata() {
    let mut page_doc = structured_ocr_page_with_table(2);
    page_doc.metadata.additional.insert(
        std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY),
        serde_json::json!([{ "page_number": 2, "psm": 6 }]),
    );
    let mut doc = native_two_page_document();
    let replacements = ahash::AHashMap::from_iter([(2u32, "ocr prose".to_string())]);
    let structured = ahash::AHashMap::from_iter([(2u32, page_doc)]);

    merge_structured_ocr_pages_into_internal_document(&mut doc, &replacements, &structured);

    assert_eq!(
        doc.metadata
            .additional
            .get(crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY),
        Some(&serde_json::json!([{ "page_number": 2, "psm": 6 }]))
    );
}

/// #60 — the single-backend mixed route must carry the backend's tables and OCR
/// elements onto the page document instead of discarding them.
#[test]
fn should_collect_backend_tables_and_elements_on_mixed_ocr_page() {
    let mut result = crate::types::ExtractedDocument {
        content: "scanned prose".to_string(),
        tables: vec![std::sync::Arc::new(ocr_table("| x | y |", 0))],
        ocr_elements: vec![crate::types::OcrElement {
            text: "word".to_string(),
            page_number: 1,
            ..Default::default()
        }],
        ..Default::default()
    };
    let public_config = crate::core::config::OcrConfig {
        element_config: Some(crate::types::OcrElementConfig {
            include_elements: true,
            ..Default::default()
        }),
        ..Default::default()
    };

    let (page_doc, _paragraphs) = build_mixed_ocr_page_document(
        &mut result,
        &public_config,
        3,
        1000,
        1000,
        1000.0,
        1000.0,
        disabled_page_margins(),
    )
    .expect("a backend result with tables must produce a page document");

    assert_eq!(page_doc.tables.len(), 1, "backend table must be kept");
    assert_eq!(
        crate::table_to_markdown(&page_doc.tables[0]),
        "| x | y |\n| --- | --- |\n"
    );
    assert_eq!(page_doc.tables[0].page_number, 3, "table renumbered onto its page");
    let elements = page_doc
        .prebuilt_ocr_elements
        .expect("backend OCR elements must be kept");
    assert_eq!(elements.len(), 1);
    assert_eq!(elements[0].text, "word");
    assert_eq!(elements[0].page_number, 3);
    assert!(
        result.tables.is_empty() && result.ocr_elements.is_empty(),
        "payload is moved, not copied"
    );
}

/// #60 — a backend result with nothing structured keeps the previous behaviour:
/// no page document, so the raw-text replacement path still applies.
#[test]
fn should_not_fabricate_page_document_when_backend_returns_only_text() {
    let mut result = crate::types::ExtractedDocument {
        content: "scanned prose".to_string(),
        ..Default::default()
    };

    assert!(
        build_mixed_ocr_page_document(
            &mut result,
            &crate::core::config::OcrConfig::default(),
            3,
            1000,
            1000,
            1000.0,
            1000.0,
            disabled_page_margins(),
        )
        .is_none()
    );
}

/// #633 — a backend that auto-rotated its input image (`OcrConfig::auto_rotate`)
/// before OCR reports `ocr_internal_document` bboxes in that ROTATED image's pixel
/// space, not the original raster the caller rendered and will rescale from
/// (`render_width`/`render_height`). `undo_auto_rotate_document_bboxes` must map
/// them back before `rescale_ocr_bboxes_to_page_points` runs, or the pixel->point
/// scale divides the rotated-space bbox by the wrong (un-swapped) axis.
///
/// This fails against the unfixed code (no call to
/// `undo_auto_rotate_document_bboxes`): skipping straight to the rescale leaves
/// the raw bbox {10, 20, 30, 60} scaled 1:1 and unchanged, not the
/// rotation-corrected {140, 10, 180, 30} asserted below.
///
/// (These expected numbers were previously {40, 10, 80, 30} — the output of
/// `undo_auto_rotate_point`'s pre-fix 270-degree arm, `(processed_width - y, x)`,
/// which used `processed_width` where the inverse rotation requires
/// `processed_height`. Forward-mapping {140, 10, 180, 30} through the actual
/// rotation PaddleOCR applies for `orientation.degrees == 90`
/// (`image::imageops::rotate270`, i.e. 90° counter-clockwise) reproduces the
/// input rectangle {10, 20}-{30, 60} exactly; forward-mapping the old {40, 10,
/// 80, 30} does not, which is how the dimension-swap bug was confirmed.)
#[test]
fn should_undo_auto_rotate_bboxes_before_rescaling_to_page_points() {
    use crate::types::extraction::BoundingBox;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    use crate::types::ocr_elements::OcrElementLevel;

    // The backend rotated a 200x100 raster 90 degrees before OCR, producing a
    // 100x200 processed image (`OCR_ORIENTATION_DEGREES_METADATA_KEY: 90`).
    let mut doc = InternalDocument::new("pdf");
    let mut element = InternalElement::text(
        ElementKind::OcrText {
            level: OcrElementLevel::Block,
        },
        "word",
        0,
    );
    // Pixel-space bbox in the ROTATED 100x200 processed image.
    element.bbox = Some(BoundingBox {
        x0: 10.0,
        y0: 20.0,
        x1: 30.0,
        y1: 60.0,
    });
    doc.push_element(element);

    let mut metadata = crate::types::Metadata::default();
    metadata.additional.insert(
        std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY),
        serde_json::Value::Bool(true),
    );
    metadata.additional.insert(
        std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_ORIENTATION_DEGREES_METADATA_KEY),
        serde_json::json!(90),
    );
    metadata.additional.insert(
        std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY),
        serde_json::json!(100),
    );
    metadata.additional.insert(
        std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY),
        serde_json::json!(200),
    );

    // Original (pre-rotation) 200x100 raster.
    undo_auto_rotate_document_bboxes(&mut doc, &legacy_read(metadata), 200, 100);

    // A 200x100pt page so the pixel->point rescale is 1:1 and does not obscure
    // the rotation fix.
    rescale_ocr_bboxes_to_page_points(Some(&mut doc), &mut [], 200, 100, 200.0, 100.0);

    let bbox = doc.elements[0].bbox.expect("element must keep its bbox");
    assert_eq!(bbox.x0, 140.0);
    assert_eq!(bbox.y0, 10.0);
    assert_eq!(bbox.x1, 180.0);
    assert_eq!(bbox.y1, 30.0);
}

/// #633 — a backend that never auto-rotated (the overwhelmingly common case,
/// including every non-PaddleOCR backend and Paddle with `auto_rotate: false`)
/// must be left completely unaffected: no `auto_rotated` metadata key at all.
#[test]
fn should_leave_bboxes_unchanged_when_backend_did_not_auto_rotate() {
    use crate::types::extraction::BoundingBox;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    use crate::types::ocr_elements::OcrElementLevel;

    let mut doc = InternalDocument::new("pdf");
    let mut element = InternalElement::text(
        ElementKind::OcrText {
            level: OcrElementLevel::Block,
        },
        "word",
        0,
    );
    element.bbox = Some(BoundingBox {
        x0: 10.0,
        y0: 20.0,
        x1: 30.0,
        y1: 60.0,
    });
    doc.push_element(element);

    let metadata = crate::types::Metadata::default();
    undo_auto_rotate_document_bboxes(&mut doc, &legacy_read(metadata), 200, 100);

    let bbox = doc.elements[0].bbox.expect("element must keep its bbox");
    assert_eq!(bbox.x0, 10.0);
    assert_eq!(bbox.y0, 20.0);
    assert_eq!(bbox.x1, 30.0);
    assert_eq!(bbox.y1, 60.0);
}

/// The words of an hOCR read hold fractions of the processed image, so a backend rotation leaves them in the
/// wrong frame and the document drops them. ~keep
#[test]
fn a_backend_rotation_drops_the_word_boxes_of_the_read() {
    use crate::types::internal::{InternalDocument, OcrWordBox};

    let mut doc = InternalDocument::new("pdf");
    doc.ocr_word_lines.push(vec![OcrWordBox {
        text: "Title".into(),
        bounds: [0.1, 0.1, 0.2, 0.2],
    }]);
    let mut metadata = crate::types::Metadata::default();
    metadata.additional.insert(
        std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY),
        serde_json::Value::Bool(true),
    );
    metadata.additional.insert(
        std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_ORIENTATION_DEGREES_METADATA_KEY),
        serde_json::json!(90),
    );
    metadata.additional.insert(
        std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY),
        serde_json::json!(100),
    );
    metadata.additional.insert(
        std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY),
        serde_json::json!(200),
    );

    undo_auto_rotate_document_bboxes(&mut doc, &legacy_read(metadata), 200, 100);

    assert!(doc.ocr_word_lines.is_empty());
}

/// A read that no backend rotated keeps the word boxes of its hOCR lines. ~keep
#[test]
fn a_read_that_was_not_rotated_keeps_the_word_boxes() {
    use crate::types::internal::{InternalDocument, OcrWordBox};

    let mut doc = InternalDocument::new("pdf");
    doc.ocr_word_lines.push(vec![OcrWordBox {
        text: "Title".into(),
        bounds: [0.1, 0.1, 0.2, 0.2],
    }]);

    undo_auto_rotate_document_bboxes(&mut doc, &crate::types::ExtractedDocument::default(), 200, 100);

    assert_eq!(doc.ocr_word_lines.len(), 1);
}

/// #1423 — element bboxes are rescaled pixel->point (still top-left) so the later
/// `pdf_block_bbox` flip (which now receives the page height in points) lands on
/// exact PDF coordinates instead of raw Tesseract raster pixels.
#[test]
fn rescale_ocr_bboxes_scales_element_bbox_without_flipping() {
    use crate::types::extraction::BoundingBox;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    use crate::types::ocr_elements::OcrElementLevel;

    let mut doc = InternalDocument::new("pdf");
    let mut element = InternalElement::text(
        ElementKind::OcrText {
            level: OcrElementLevel::Block,
        },
        "hello",
        0,
    );
    // Pixel-space, top-left origin: y0 is the box's top row, y1 its bottom row.
    element.bbox = Some(BoundingBox {
        x0: 100.0,
        y0: 200.0,
        x1: 300.0,
        y1: 400.0,
    });
    doc.push_element(element);

    // 1700x2200px raster of a 612x792pt (US Letter) page: scale_x = scale_y = 0.36.
    rescale_ocr_bboxes_to_page_points(Some(&mut doc), &mut [], 1700, 2200, 612.0, 792.0);

    let bbox = doc.elements[0].bbox.expect("bbox must survive rescale");
    assert_eq!(bbox.x0, 36.0);
    assert_eq!(bbox.y0, 72.0);
    assert_eq!(bbox.x1, 108.0);
    assert_eq!(bbox.y1, 144.0);
}

/// #4347 — paragraph-derived boxes leave the raster per page; table elements and pages already
/// in points keep theirs.
#[test]
fn assembled_ocr_bbox_scaling_skips_tables_and_pages_already_in_points() {
    use crate::types::extraction::BoundingBox;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    let raw = BoundingBox {
        x0: 100.0,
        y0: 200.0,
        x1: 300.0,
        y1: 400.0,
    };
    let mut doc = InternalDocument::new("pdf");
    for (kind, page) in [
        (ElementKind::Paragraph, 1),
        (ElementKind::Table { table_index: 0 }, 1),
        (ElementKind::Paragraph, 2),
    ] {
        let mut element = InternalElement::text(kind, "text", 0);
        element.page = Some(page);
        element.bbox = Some(raw);
        doc.push_element(element);
    }

    scale_assembled_ocr_bboxes(&mut doc, |page| (page == 1).then_some((0.5, 0.25)));

    assert_eq!(
        doc.elements[0].bbox,
        Some(BoundingBox {
            x0: 50.0,
            y0: 50.0,
            x1: 150.0,
            y1: 100.0,
        })
    );
    assert_eq!(doc.elements[1].bbox, Some(raw), "a table element is already in points");
    assert_eq!(doc.elements[2].bbox, Some(raw), "a page without a scale is left alone");
}

/// #4347 — the factor comes from the page's own size: a Letter page at 1700x2200 pixels scales by
/// 612/1700 and 792/2200, not by A4's.
#[test]
fn assembled_page_scale_takes_the_page_own_size() {
    let rasters = [Some((1700, 2200)), Some((1000, 500))];
    let sizes = [(612.0_f32, 792.0_f32), (200.0, 250.0)];

    let letter = assembled_page_scale(1, false, 0, &rasters, |index| Some(sizes[index])).expect("page 1 scales");
    assert!((letter.0 - 612.0 / 1700.0).abs() < 1e-9, "x factor {letter:?}");
    assert!((letter.1 - 792.0 / 2200.0).abs() < 1e-9, "y factor {letter:?}");

    let second = assembled_page_scale(2, false, 0, &rasters, |index| Some(sizes[index])).expect("page 2 scales");
    assert_eq!(second, (0.2, 0.5), "each page uses its own size and raster");

    let offset = assembled_page_scale(3, false, 2, &rasters, |index| Some(sizes[index])).expect("offset page scales");
    assert_eq!(offset, letter, "the run's page offset maps page 3 to index 0");
}

/// #4347 — in a document whose first page is already in points and whose second holds raster
/// pixels, only the second page's boxes are scaled.
#[test]
fn assembled_page_scale_leaves_a_page_already_in_points_alone() {
    use crate::types::extraction::BoundingBox;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    let raw = BoundingBox {
        x0: 100.0,
        y0: 200.0,
        x1: 300.0,
        y1: 400.0,
    };
    let mut doc = InternalDocument::new("pdf");
    for page in [1, 2] {
        let mut element = InternalElement::text(ElementKind::Paragraph, "text", 0);
        element.page = Some(page);
        element.bbox = Some(raw);
        doc.push_element(element);
    }
    let rasters = [Some((1000, 1000)), Some((1000, 1000))];

    scale_assembled_ocr_bboxes(&mut doc, |page| {
        assembled_page_scale(page, page == 1, 0, &rasters, |_| Some((500.0, 500.0)))
    });

    assert_eq!(doc.elements[0].bbox, Some(raw), "page 1 holds points already");
    assert_eq!(
        doc.elements[1].bbox,
        Some(BoundingBox {
            x0: 50.0,
            y0: 100.0,
            x1: 150.0,
            y1: 200.0,
        })
    );
}

/// #4347 — a page with no raster, an empty raster or no place in the run keeps its box rather
/// than dividing by zero.
#[test]
fn assembled_page_scale_skips_an_empty_or_missing_raster() {
    use crate::types::extraction::BoundingBox;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    let rasters = [Some((0, 800)), Some((600, 0)), None];
    for page in 1..=3 {
        assert_eq!(
            assembled_page_scale(page, false, 0, &rasters, |_| Some((612.0, 792.0))),
            None
        );
    }
    assert_eq!(
        assembled_page_scale(9, false, 0, &rasters, |_| Some((612.0, 792.0))),
        None
    );
    assert_eq!(
        assembled_page_scale(1, false, 1, &rasters, |_| Some((612.0, 792.0))),
        None
    );

    let raw = BoundingBox {
        x0: 10.0,
        y0: 20.0,
        x1: 30.0,
        y1: 40.0,
    };
    let mut doc = InternalDocument::new("pdf");
    let mut element = InternalElement::text(ElementKind::Paragraph, "text", 0);
    element.page = Some(1);
    element.bbox = Some(raw);
    doc.push_element(element);
    scale_assembled_ocr_bboxes(&mut doc, |page| {
        assembled_page_scale(page, false, 0, &rasters, |_| Some((612.0, 792.0)))
    });
    assert_eq!(doc.elements[0].bbox, Some(raw));
}

/// #4347 — a page whose point size cannot be resolved (no render state, no pre-rendered geometry,
/// no detached page) keeps its box rather than scaling by a fabricated page size.
#[test]
fn assembled_page_scale_skips_a_page_without_a_point_size() {
    let rasters = [Some((1700, 2200))];
    assert_eq!(assembled_page_scale(1, false, 0, &rasters, |_| None), None);
    assert_eq!(
        assembled_page_scale(1, false, 0, &rasters, |_| Some((0.0, 792.0))),
        None
    );
}

/// #1423 — table bboxes get the full pixel->point conversion *and* the top-left ->
/// bottom-left flip here, since nothing downstream flips them (`push_table_element`
/// copies `Table::bounding_box` through unchanged). The result must match the
/// bottom-left/points contract documented on `Table::bounding_box`: a box near the
/// top of the page ends up with a y1 (top) close to `page_height_pt`, not close to 0.
#[test]
fn rescale_ocr_bboxes_scales_and_flips_table_bbox() {
    use crate::types::extraction::BoundingBox;

    let mut tables = [ocr_table("| a | b |", 0)];
    // `convert_ocr_table` stores the raw pixel rect as {x0: left, y0: top, x1:
    // right, y1: bottom} — top-left origin, unscaled pixels.
    tables[0].bounding_box = Some(BoundingBox {
        x0: 100.0,
        y0: 200.0,
        x1: 300.0,
        y1: 400.0,
    });

    rescale_ocr_bboxes_to_page_points(None, &mut tables, 1700, 2200, 612.0, 792.0);

    let bbox = tables[0].bounding_box.expect("bbox must survive rescale");
    assert_eq!(bbox.x0, 36.0, "left edge scales by scale_x");
    assert_eq!(bbox.x1, 108.0, "right edge scales by scale_x");
    assert_eq!(bbox.y0, 648.0, "bottom = page_height_pt - bottom_px * scale_y");
    assert_eq!(bbox.y1, 720.0, "top = page_height_pt - top_px * scale_y");
    assert!(bbox.y0 < bbox.y1, "bottom-left origin: y0 (bottom) must be < y1 (top)");
}

/// GH#1813 — a backend table's rect is in the pixel space the backend OCR'd, not the render
/// raster's. Tesseract normalizes a 150 dpi page render to `target_dpi` (300 by default), so
/// the two differ by ~2x on the default config and the force-OCR route must resolve the pixel
/// frame from the result metadata the way the formula path already does.
///
/// Composes the two halves the call site composes. Asserting the render-dims answer as well
/// pins the magnitude of the defect: it is a 2x error in both axes, not a rounding difference.
#[cfg(feature = "ocr")]
#[test]
fn backend_table_bbox_uses_the_processed_pixel_frame_not_the_render_raster() {
    use crate::types::extraction::BoundingBox;

    let mut metadata = crate::types::Metadata::default();
    metadata.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(),
        serde_json::json!(1700),
    );
    metadata.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(),
        serde_json::json!(2200),
    );
    let pixel_rect = BoundingBox {
        x0: 100.0,
        y0: 200.0,
        x1: 300.0,
        y1: 400.0,
    };

    assert_eq!(
        resolved_ocr_layout_dimensions(&metadata, 850, 1100),
        (1700, 2200),
        "the processed dims in the metadata must win over the render raster"
    );

    let mut processed_frame = [ocr_table("| a | b |", 0)];
    processed_frame[0].bounding_box = Some(pixel_rect);
    let (px_w, px_h) = resolved_ocr_layout_dimensions(&metadata, 850, 1100);
    rescale_ocr_bboxes_to_page_points(None, &mut processed_frame, px_w, px_h, 612.0, 792.0);
    let correct = processed_frame[0].bounding_box.expect("bbox must survive rescale");
    assert_eq!((correct.x0, correct.x1), (36.0, 108.0));
    assert_eq!((correct.y0, correct.y1), (648.0, 720.0));

    let mut render_frame = [ocr_table("| a | b |", 0)];
    render_frame[0].bounding_box = Some(pixel_rect);
    rescale_ocr_bboxes_to_page_points(None, &mut render_frame, 850, 1100, 612.0, 792.0);
    let wrong = render_frame[0].bounding_box.expect("bbox must survive rescale");
    assert_eq!(
        (wrong.x0, wrong.x1),
        (72.0, 216.0),
        "the pre-fix render-dims path doubles the horizontal extent"
    );
    assert_eq!(
        (wrong.y0, wrong.y1),
        (504.0, 648.0),
        "and puts the table a quarter of a page away vertically"
    );
}

/// #1423 — zero raster dimensions (e.g. a synthetic document with no rendered page
/// behind it) must leave bboxes untouched rather than dividing by zero or
/// fabricating a scale factor.
#[test]
fn rescale_ocr_bboxes_is_a_noop_when_image_dimensions_are_zero() {
    use crate::types::extraction::BoundingBox;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    use crate::types::ocr_elements::OcrElementLevel;

    let mut doc = InternalDocument::new("pdf");
    let mut element = InternalElement::text(
        ElementKind::OcrText {
            level: OcrElementLevel::Block,
        },
        "hello",
        0,
    );
    let original = BoundingBox {
        x0: 100.0,
        y0: 200.0,
        x1: 300.0,
        y1: 400.0,
    };
    element.bbox = Some(original);
    doc.push_element(element);

    rescale_ocr_bboxes_to_page_points(Some(&mut doc), &mut [], 0, 0, 612.0, 792.0);

    assert_eq!(doc.elements[0].bbox, Some(original));
}

/// #1423 end-to-end: the single-backend mixed OCR route must hand
/// `assemble_mixed_ocr_page_document` bboxes already in the page's point space, so
/// the resulting element bbox matches what a digital (non-OCR) page would produce
/// for the same physical position — PDF points, origin bottom-left — not raw
/// Tesseract raster pixels.
/// GH#1895: a table's bbox must be converted from the frame the backend actually read, which
/// is the resampled processed image and not the page render. Preprocessing lifts a sub-300 dpi
/// render up to `target_dpi`, so dividing by the render's size overstates every table box by
/// that ratio and pushes it off the page. The element boxes were already resolved this way;
/// only the tables were not.
///
/// The second half is the pre-fix answer, asserted so this cannot pass by accident: with the
/// render's 850x1100 the same rect would come out at x1 = 1008pt on a 612pt page and
/// y0 = -504pt. ~keep
#[test]
fn build_mixed_ocr_page_document_scales_a_table_by_the_processed_frame_not_the_render() {
    use crate::types::extraction::BoundingBox;

    let mut metadata = crate::types::Metadata::default();
    metadata.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(),
        serde_json::json!(1700),
    );
    metadata.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(),
        serde_json::json!(2200),
    );

    let table = crate::types::Table {
        bounding_box: Some(BoundingBox {
            x0: 200.0,
            y0: 400.0,
            x1: 1400.0,
            y1: 1800.0,
        }),
        ..Default::default()
    };
    // No page text: a flat text paragraph would be assembled into a fresh document, and
    // `assemble_internal_document` does not carry a table that overlaps no paragraph. The
    // table is the whole subject here, so the page carries only the table. ~keep
    let mut result = crate::types::ExtractedDocument {
        content: String::new(),
        tables: vec![std::sync::Arc::new(table)],
        metadata,
        ..Default::default()
    };

    // A 850x1100px render of a 612x792pt page, resampled to 1700x2200 before recognition.
    let (page_doc, _paragraphs) = build_mixed_ocr_page_document(
        &mut result,
        &crate::core::config::OcrConfig::default(),
        1,
        850,
        1100,
        612.0,
        792.0,
        disabled_page_margins(),
    )
    .expect("a result carrying a table must produce a page document");

    let bbox = page_doc
        .tables
        .first()
        .expect("the backend table must reach the page document")
        .bounding_box
        .expect("the table must keep its bounding box");
    // scale = 612/1700 = 792/2200 = 0.36, y flipped about the 792pt page height.
    assert!((bbox.x0 - 72.0).abs() < 1e-6, "x0 = {}", bbox.x0);
    assert!((bbox.x1 - 504.0).abs() < 1e-6, "x1 = {}", bbox.x1);
    assert!((bbox.y0 - 144.0).abs() < 1e-6, "y0 = {}", bbox.y0);
    assert!((bbox.y1 - 648.0).abs() < 1e-6, "y1 = {}", bbox.y1);
    assert!(
        bbox.x1 <= 612.0 && bbox.y0 >= 0.0,
        "the table must lie inside the page: {bbox:?}"
    );
}

#[test]
fn build_mixed_ocr_page_document_rescales_element_bbox_into_page_points() {
    use crate::types::extraction::BoundingBox;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    use crate::types::ocr_elements::OcrElementLevel;

    let mut ocr_doc = InternalDocument::new("pdf");
    let mut element = InternalElement::text(
        ElementKind::OcrText {
            level: OcrElementLevel::Block,
        },
        "hello",
        0,
    );
    // A word sitting near the top-left corner of a 1700x2200px raster.
    element.bbox = Some(BoundingBox {
        x0: 100.0,
        y0: 200.0,
        x1: 300.0,
        y1: 260.0,
    });
    ocr_doc.push_element(element);

    let mut result = crate::types::ExtractedDocument {
        content: "hello".to_string(),
        ocr_internal_document: Some(ocr_doc),
        ..Default::default()
    };

    // 1700x2200px raster of a 612x792pt (US Letter) page.
    let (page_doc, _paragraphs) = build_mixed_ocr_page_document(
        &mut result,
        &crate::core::config::OcrConfig::default(),
        1,
        1700,
        2200,
        612.0,
        792.0,
        disabled_page_margins(),
    )
    .expect("an OCR document with a text element must produce a page document");

    let hello_element = page_doc
        .elements
        .iter()
        .find(|element| element.text == "hello")
        .expect("the OCR paragraph must survive assembly");
    let bbox = hello_element.bbox.expect("assembled element must carry a bbox");
    // scale_x = scale_y = 0.36; top-left pixel (100, 200)-(300, 260) scales to
    // page height in points (792, not the 2200px raster height):
    //   bottom = 792 - 93.6 = 698.4, top = 792 - 72 = 720.0
    // Tolerance of 1e-3 accounts for the f32 arithmetic `pdf_block_bbox`
    // (`crate::pdf::structure::adapters`) performs on the flip, which this test
    // deliberately exercises end-to-end rather than re-deriving in f64.
    assert!((bbox.x0 - 36.0).abs() < 1e-3, "x0 = {}", bbox.x0);
    assert!((bbox.x1 - 108.0).abs() < 1e-3, "x1 = {}", bbox.x1);
    assert!((bbox.y0 - 698.4).abs() < 1e-3, "y0 (bottom) = {}", bbox.y0);
    assert!((bbox.y1 - 720.0).abs() < 1e-3, "y1 (top) = {}", bbox.y1);
    // GH#1423's defining symptom is a bbox that does not fit on the page at all,
    // so assert containment rather than a "near the top" heuristic. This is the
    // guard that actually bites: if the conversion regressed to emitting raster
    // pixels, y1 would be 2200 - 200 = 2000 and blow the 792pt bound, whereas a
    // "y1 is in the upper half" check would pass on that same broken output.
    assert!(
        bbox.x1 <= 612.0 && bbox.y1 <= 792.0,
        "every OCR bbox must fit within the 612x792pt page, got ({}, {})-({}, {})",
        bbox.x0,
        bbox.y0,
        bbox.x1,
        bbox.y1
    );
}

/// A read that was turned back with the page raster is no longer in the frame of its word boxes: the boxes
/// are dropped. A read that was not turned keeps them. ~keep
#[test]
fn an_upright_raster_correction_drops_the_word_boxes_of_the_read() {
    use crate::types::internal::{InternalDocument, OcrWordBox};

    let read = |correction| {
        let mut doc = InternalDocument::new("pdf");
        doc.ocr_word_lines.push(vec![OcrWordBox {
            text: "Title".into(),
            bounds: [0.1, 0.1, 0.2, 0.2],
        }]);
        let mut result = crate::types::ExtractedDocument {
            ocr_internal_document: Some(doc),
            ..Default::default()
        };
        undo_upright_raster_correction(&mut result, correction, 100, 200);
        result.ocr_internal_document.map_or(0, |doc| doc.ocr_word_lines.len())
    };
    assert_eq!(read(0), 1, "the control: a read that was not turned keeps its boxes");
    assert_eq!(read(90), 0);
    assert_eq!(read(180), 0);
}

/// The same for a read that the backend turned itself and reports so in its metadata. ~keep
#[test]
fn a_backend_raster_correction_drops_the_word_boxes_of_the_read() {
    use crate::types::internal::{InternalDocument, OcrWordBox};

    let read = |degrees: Option<u32>| {
        let mut doc = InternalDocument::new("pdf");
        doc.ocr_word_lines.push(vec![OcrWordBox {
            text: "Title".into(),
            bounds: [0.1, 0.1, 0.2, 0.2],
        }]);
        let mut result = crate::types::ExtractedDocument {
            ocr_internal_document: Some(doc),
            ..Default::default()
        };
        if let Some(degrees) = degrees {
            result.metadata.additional.insert(
                std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY),
                serde_json::json!(true),
            );
            result.metadata.additional.insert(
                std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_ORIENTATION_DEGREES_METADATA_KEY),
                serde_json::json!(degrees),
            );
        }
        undo_backend_raster_correction(&mut result, 100, 200);
        result.ocr_internal_document.map_or(0, |doc| doc.ocr_word_lines.len())
    };
    assert_eq!(read(None), 1, "the control: a read with no turn keeps its boxes");
    assert_eq!(read(Some(0)), 1);
    assert_eq!(read(Some(90)), 0);
    assert_eq!(read(Some(270)), 0);
}
