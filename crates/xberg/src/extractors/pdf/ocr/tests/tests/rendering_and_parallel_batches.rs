use super::*;

#[cfg(feature = "ocr")]
#[test]
fn should_preserve_public_ocr_elements_when_page_height_is_unknown() {
    use crate::core::config::OcrConfig;
    use crate::types::{OcrBoundingGeometry, OcrElement, OcrElementConfig};

    let mut elements = vec![OcrElement {
        text: "unknown position".to_string(),
        geometry: OcrBoundingGeometry::Rectangle {
            left: 10,
            top: 10,
            width: 100,
            height: 20,
        },
        ..Default::default()
    }];
    let config = OcrConfig {
        element_config: Some(OcrElementConfig {
            include_elements: true,
            ..Default::default()
        }),
        ..Default::default()
    };

    let (elements, outcome) = public_ocr_elements_for_pdf_page(
        &mut elements,
        &config,
        1,
        0,
        crate::pdf::native::text::PageMarginFractions {
            top: 0.10,
            bottom: 0.10,
        },
    );

    assert_eq!(elements.len(), 1);
    assert_eq!(elements[0].text, "unknown position");
    assert!(!outcome.removed);
    assert!(outcome.missing_geometry);
}

#[cfg(feature = "ocr")]
#[test]
fn should_use_per_page_ocr_only_when_effective_margins_are_nonzero() {
    // #1574: default margins are now 0.0/0.0, so a default-config document takes
    // the whole-document route again, matching pre-1.1.0 behaviour. ~keep
    assert!(should_use_document_processing(
        true,
        true,
        crate::pdf::native::text::PageMarginFractions::default(),
    ));
    assert!(should_use_document_processing(
        true,
        true,
        crate::pdf::native::text::PageMarginFractions { top: 0.0, bottom: 0.0 },
    ));
    assert!(!should_use_document_processing(
        true,
        true,
        crate::pdf::native::text::PageMarginFractions { top: 0.06, bottom: 0.0 },
    ));
    assert!(!should_use_document_processing(
        true,
        false,
        crate::pdf::native::text::PageMarginFractions { top: 0.0, bottom: 0.0 },
    ));
}

/// Verifies that `llm_usage` entries returned by a VLM OCR backend are
/// accumulated per-page and returned from `extract_with_ocr`.
#[cfg(feature = "ocr")]
#[tokio::test]
async fn test_llm_usage_propagated_through_extract_with_ocr() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;

    struct VlmMockBackend;

    #[async_trait::async_trait]
    impl OcrBackend for VlmMockBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(xobject_test_payload("page text"))
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for VlmMockBackend {
        fn name(&self) -> &str {
            "vlm-mock"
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

    let backend = Arc::new(VlmMockBackend);
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "vlm-mock".to_string(),
            ..Default::default()
        }),
        ..Default::default()
    };

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([backend]);
    let config = config.with_plugin_set(plugins.clone());

    let tiny_png = {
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
    let images = vec![tiny_png.clone(), tiny_png];

    let result = extract_with_ocr(
        None,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    let (_, _, tables, _, _, llm_usage, _, _, formulas, preprocessing, _) =
        result.expect("extract_with_ocr should succeed");
    assert_eq!(
        llm_usage.len(),
        2,
        "should have one LlmUsage entry per page, got {}",
        llm_usage.len()
    );
    assert_eq!(llm_usage[0].model, "recovery-model");
    assert_eq!(llm_usage[0].source, "vlm_ocr");
    assert_eq!(llm_usage[0].total_tokens, Some(150));
    assert_eq!(tables.iter().map(|table| table.page_number).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(
        formulas.iter().map(|formula| formula.page).collect::<Vec<_>>(),
        [Some(1), Some(2)]
    );
    assert_eq!(preprocessing.len(), 2);
    assert_eq!(preprocessing[&1].target_dpi, 321);
    assert_eq!(preprocessing[&2].target_dpi, 321);
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[tokio::test]
async fn accepted_fallback_retains_prior_stage_diagnostics() {
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;

    const FAILED_BACKEND: &str = "accepted-fallback-primary-failure";
    const FALLBACK_BACKEND: &str = "accepted-fallback-success";
    const UNAVAILABLE_BACKEND: &str = "accepted-fallback-unavailable";
    const FALLBACK_TEXT: &str =
        "This readable fallback result contains enough natural language words to clear the OCR quality threshold.";

    struct FailedPrimaryBackend;
    struct AcceptedFallbackBackend;

    #[async_trait::async_trait]
    impl OcrBackend for FailedPrimaryBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }

        fn supports_language(&self, _: &str) -> bool {
            true
        }

        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Err(crate::XbergError::Parsing {
                message: "synthetic primary failure".to_string(),
                source: None,
            })
        }
    }

    impl Plugin for FailedPrimaryBackend {
        fn name(&self) -> &str {
            FAILED_BACKEND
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

    #[async_trait::async_trait]
    impl OcrBackend for AcceptedFallbackBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }

        fn supports_language(&self, _: &str) -> bool {
            true
        }

        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(ExtractedDocument {
                content: FALLBACK_TEXT.to_string(),
                ..Default::default()
            })
        }
    }

    impl Plugin for AcceptedFallbackBackend {
        fn name(&self) -> &str {
            FALLBACK_BACKEND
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

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([
        Arc::new(FailedPrimaryBackend),
        Arc::new(AcceptedFallbackBackend),
    ]);

    let pipeline = OcrPipelineConfig {
        stages: vec![
            OcrPipelineStage {
                backend: FAILED_BACKEND.to_string(),
                priority: 120,
                language: None,
                preprocessing: None,
                tesseract_config: None,
                paddle_ocr_settings: None,
                vlm_config: None,
                backend_options: None,
            },
            OcrPipelineStage {
                backend: UNAVAILABLE_BACKEND.to_string(),
                priority: 110,
                language: None,
                preprocessing: None,
                tesseract_config: None,
                paddle_ocr_settings: None,
                vlm_config: None,
                backend_options: None,
            },
            OcrPipelineStage {
                backend: FALLBACK_BACKEND.to_string(),
                priority: 100,
                language: None,
                preprocessing: None,
                tesseract_config: None,
                paddle_ocr_settings: None,
                vlm_config: None,
                backend_options: None,
            },
        ],
        quality_thresholds: OcrQualityThresholds {
            pipeline_min_quality: 0.05,
            ..Default::default()
        },
    };
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            pipeline: Some(pipeline.clone()),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    let images = vec![image::DynamicImage::new_rgb8(16, 16)];

    let result = run_ocr_pipeline(
        None,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        &pipeline,
        None,
        None,
    )
    .await;

    let (text, _, _, doc, _, _, _, _, _, _) = result.expect("fallback stage must be accepted");
    assert_eq!(text, FALLBACK_TEXT);
    let warnings = doc
        .expect("accepted fallback diagnostics require an internal document")
        .processing_warnings;
    assert!(
        warnings
            .iter()
            .any(|warning| warning.message.contains(FAILED_BACKEND) && warning.message.contains("failed")),
        "primary-stage failure must survive accepted fallback: {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|warning| warning.message.contains(UNAVAILABLE_BACKEND) && warning.message.contains("unavailable")),
        "unavailable requested stage must be surfaced: {warnings:?}"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_build_page_raster_image_fields() {
    let png_bytes = bytes::Bytes::from_static(b"\x89PNG\r\n\x1a\n");
    let img = build_page_raster_image(0, png_bytes.clone(), 800, 600);

    assert_eq!(img.page_number, Some(1), "page_number must be 1-indexed");
    assert_eq!(img.width, Some(800));
    assert_eq!(img.height, Some(600));
    assert_eq!(img.format.as_ref(), "png");
    assert_eq!(img.image_kind, Some(crate::types::ImageKind::PageRaster));
    assert_eq!(img.colorspace.as_deref(), Some("RGB"));
    assert_eq!(img.bits_per_component, Some(8));
    assert!(!img.is_mask);
    assert!(img.bounding_box.is_none());
    assert!(img.ocr_result.is_none());
    assert_eq!(img.data, png_bytes);
    assert_eq!(img.image_index, 0, "image_index is a placeholder; caller must reindex");
}

#[cfg(feature = "ocr")]
#[test]
fn test_build_page_raster_image_page_idx_to_page_number() {
    for page_idx in 0usize..5 {
        let img = build_page_raster_image(page_idx, bytes::Bytes::new(), 100, 100);
        assert_eq!(
            img.page_number,
            Some((page_idx + 1) as u32),
            "page_number must be page_idx + 1"
        );
    }
}

// The cgroup and `/proc/meminfo` parsers these tests covered now live beside
// the one reader in `core::config::concurrency`, and their coverage moved
// with them. `get_available_memory` here is a thin delegation. ~keep

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn shared_rendered_pages_preserve_order_content_and_backing_buffers() {
    let first = image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(2, 1, vec![1, 2, 3, 4, 5, 6]).unwrap());
    let second = image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(1, 1, vec![7, 8, 9]).unwrap());
    let first_pixels = first.as_bytes().as_ptr();
    let second_pixels = second.as_bytes().as_ptr();

    let shared = share_rendered_page_images(vec![(4, first), (1, second)]);

    assert_eq!(
        shared.iter().map(|(page_idx, _)| *page_idx).collect::<Vec<_>>(),
        vec![4, 1]
    );
    assert_eq!(shared[0].1.as_bytes(), &[1, 2, 3, 4, 5, 6]);
    assert_eq!(shared[1].1.as_bytes(), &[7, 8, 9]);
    assert_eq!(shared[0].1.as_bytes().as_ptr(), first_pixels);
    assert_eq!(shared[1].1.as_bytes().as_ptr(), second_pixels);

    let task_image = std::sync::Arc::clone(&shared[0].1);
    assert!(std::sync::Arc::ptr_eq(&task_image, &shared[0].1));
}

/// Pipeline-level test for the actual bug path in #1078 (force_ocr_pages / mixed
/// path uses render_selected_pages_for_ocr; full force_ocr uses similar batch
/// render in extract_with_ocr).
/// This proves the wide PDF no longer hard-fails through the OCR render path
/// that was crashing in production.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn test_render_selected_pages_for_ocr_wide_pdf_does_not_fail() {
    let wide_pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(20000.0, 300.0);
    let result = render_selected_pages_for_ocr(&bytes::Bytes::copy_from_slice(&wide_pdf), &[0]);
    assert!(
        result.is_ok(),
        "render_selected_pages_for_ocr on wide page (the #1078 bug path) should succeed via safeguard, got: {:?}",
        result.err()
    );
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn mixed_ocr_keeps_successful_pages_when_one_backend_call_fails() {
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::{ExtractedDocument, PageBoundary};
    use std::sync::Arc;

    const BACKEND_NAME: &str = "mixed-page-failure-test-backend";
    const OCR_TEXT: &str = "Successful OCR page text repeated enough times to bypass the short-text raster probe. \
            Successful OCR page text repeated enough times to bypass the short-text raster probe. \
            Successful OCR page text repeated enough times to bypass the short-text raster probe.";

    struct FailSquarePageBackend;

    #[async_trait::async_trait]
    impl OcrBackend for FailSquarePageBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, data: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let image = image::load_from_memory(data).map_err(|error| crate::XbergError::Ocr {
                message: format!("test backend could not decode page: {error}"),
                source: None,
            })?;
            if image.width() == image.height() {
                return Err(crate::XbergError::Ocr {
                    message: "mock backend failure for square page".to_string(),
                    source: None,
                });
            }
            Ok(ExtractedDocument {
                content: OCR_TEXT.to_string(),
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

    impl Plugin for FailSquarePageBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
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

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(FailSquarePageBackend)]);

    let pdf = build_minimal_pdf_with_media_boxes(&[(612, 792), (504, 504), (612, 792)]);
    let native_pages = ["native page one", "native page two", "native page three"];
    let native_text = native_pages.join("\n");
    let mut offset = 0;
    let boundaries: Vec<PageBoundary> = native_pages
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let boundary = PageBoundary {
                byte_start: offset,
                byte_end: offset + text.len(),
                page_number: (index + 1) as u32,
            };
            offset = boundary.byte_end + usize::from(index + 1 < native_pages.len());
            boundary
        })
        .collect();
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::ForcePages { pages: vec![1, 2, 3] },
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_mixed_ocr_native(
        &native_text,
        &boundaries,
        &[1, 2, 3],
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
    .await;

    let result = result.expect("one failed page must not discard the two successful OCR pages");
    assert_eq!(result.results_map.len(), 2);
    assert_eq!(result.results_map.get(&1).map(String::as_str), Some(OCR_TEXT));
    assert_eq!(result.results_map.get(&3).map(String::as_str), Some(OCR_TEXT));
    assert_eq!(result.results_map.get(&2), None);
    assert!(result.text.contains("native page two"));
    assert_eq!(
        result
            .warnings
            .iter()
            .filter(|warning| warning.message.contains("OCR of page 2 failed"))
            .count(),
        1
    );
    assert_eq!(
        result.page_failures,
        vec![crate::types::OcrPageFailure {
            page: 2,
            error: "OCR error: mock backend failure for square page".to_string(),
            recovered: true,
        }]
    );

    let pipeline_config = ExtractionConfig {
        ocr_mode: crate::OcrMode::ForcePages { pages: vec![1, 2, 3] },
        ocr: Some(OcrConfig {
            pipeline: Some(OcrPipelineConfig {
                stages: vec![OcrPipelineStage {
                    backend: BACKEND_NAME.to_string(),
                    priority: 100,
                    language: None,
                    preprocessing: None,
                    tesseract_config: None,
                    paddle_ocr_settings: None,
                    vlm_config: None,
                    backend_options: None,
                }],
                quality_thresholds: OcrQualityThresholds {
                    pipeline_min_quality: 0.0,
                    ..Default::default()
                },
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    let pipeline_result = extract_mixed_ocr_native(
        &native_text,
        &boundaries,
        &[1, 2, 3],
        &bytes::Bytes::copy_from_slice(&pdf),
        &pipeline_config,
        None,
    )
    .await
    .expect("the pipeline loop must isolate the same middle-page failure");
    assert_eq!(pipeline_result.results_map.len(), 2);
    assert_eq!(pipeline_result.results_map.get(&2), None);
    assert_eq!(
        pipeline_result
            .warnings
            .iter()
            .filter(|warning| warning.message.contains("OCR of page 2 failed"))
            .count(),
        1
    );
    assert_eq!(pipeline_result.page_failures.len(), 1);
    assert_eq!(pipeline_result.page_failures[0].page, 2);
    assert!(pipeline_result.page_failures[0].recovered);

    let blank_native = "native page one\n";
    let blank_boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: "native page one".len(),
            page_number: 1,
        },
        PageBoundary {
            byte_start: blank_native.len(),
            byte_end: blank_native.len(),
            page_number: 2,
        },
    ];
    let blank_native_result = extract_mixed_ocr_native(
        blank_native,
        &blank_boundaries,
        &[1, 2],
        &bytes::Bytes::copy_from_slice(&build_minimal_pdf_with_media_boxes(&[(612, 792), (504, 504)])),
        &config,
        None,
    )
    .await
    .expect("the successful first page must keep the partial extraction available");
    assert_eq!(
        blank_native_result.page_failures,
        vec![crate::types::OcrPageFailure {
            page: 2,
            error: "OCR error: mock backend failure for square page".to_string(),
            recovered: false,
        }]
    );
    assert!(blank_native_result.warnings.iter().any(|warning| {
        warning.message
            == "OCR of page 2 failed (OCR error: mock backend failure for square page); the page had no native text to retain."
    }));

    let square_pdf = build_minimal_pdf_with_media_boxes(&[(504, 504), (504, 504)]);
    let square_native = "first native\nsecond native";
    let square_boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: 12,
            page_number: 1,
        },
        PageBoundary {
            byte_start: 13,
            byte_end: square_native.len(),
            page_number: 2,
        },
    ];
    let all_explicit_failed = extract_mixed_ocr_native(
        square_native,
        &square_boundaries,
        &[1, 2],
        &bytes::Bytes::copy_from_slice(&square_pdf),
        &ExtractionConfig {
            ocr_mode: crate::OcrMode::ForcePages { pages: vec![1, 2] },
            ocr: config.ocr.clone(),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone()),
        None,
    )
    .await
    .expect_err("force_ocr_pages must fail when every requested page fails");
    assert!(
        all_explicit_failed
            .to_string()
            .contains("mock backend failure for square page")
    );

    let automatic_result = extract_mixed_ocr_native(
        square_native,
        &square_boundaries,
        &[1, 2],
        &bytes::Bytes::copy_from_slice(&square_pdf),
        &ExtractionConfig {
            ocr: config.ocr.clone(),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone()),
        None,
    )
    .await
    .expect("an automatic per-page route must preserve native text when every OCR page fails");
    assert_eq!(automatic_result.text, square_native);
    assert_eq!(automatic_result.warnings.len(), 2);
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
#[serial_test::serial]
fn parallel_render_dispatches_across_more_than_one_thread() {
    clear_render_call_thread_ids();

    let page_count = 20;
    let pdf = build_minimal_multi_page_pdf(page_count);
    let page_indices: Vec<usize> = (0..page_count).collect();

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .thread_name(|index| format!("{RENDER_POOL_PREFIX}-{index}"))
        .build()
        .expect("building a dedicated 4-thread pool must succeed");
    // Warm every worker before the measured dispatch; see the doc comment above. ~keep
    pool.broadcast(|_| ());
    let result = pool.install(|| render_selected_pages_for_ocr(&bytes::Bytes::copy_from_slice(&pdf), &page_indices));
    assert!(result.is_ok(), "rendering the fixture must succeed: {:?}", result.err());
    assert_eq!(result.unwrap().len(), page_count, "every requested page must come back");

    let recorded = RENDER_CALL_THREAD_NAMES.get().unwrap().lock().unwrap().clone();
    let observed: std::collections::BTreeSet<&String> = recorded
        .iter()
        .filter(|name| name.starts_with(RENDER_POOL_PREFIX))
        .collect();
    assert!(
        observed.len() > 1,
        "expected page renders to be observed on more than one of this pool's own named \
             threads (mechanism proof that rendering dispatched in parallel), got {} of the \
             pool's threads: {:?}; every thread recorded in this process: {:?}",
        observed.len(),
        observed,
        recorded
    );
}

/// #1747 control: an extraction running on a *different*, unnamed pool in the same
/// process must not be able to satisfy the scoped guard above. Recording every thread
/// unscoped would let this foreign pool's activity paper over a sequential regression
/// in the guard's own pool; scoping to `RENDER_POOL_PREFIX` must still fail and must
/// name the foreign thread it correctly ignored.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
#[serial_test::serial]
fn parallel_render_guard_ignores_a_foreign_pools_thread() {
    clear_render_call_thread_ids();

    let page_count = 4;
    let pdf = build_minimal_multi_page_pdf(page_count);
    let page_indices: Vec<usize> = (0..page_count).collect();

    // Deliberately does not start with `RENDER_POOL_PREFIX`: a name sharing that prefix
    // would satisfy the guard's own `starts_with` filter below and defeat this control. ~keep
    const FOREIGN_PREFIX: &str = "xberg-foreign-control-pool";
    let foreign_pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .thread_name(|index| format!("{FOREIGN_PREFIX}-{index}"))
        .build()
        .expect("building the foreign single-thread pool must succeed");
    foreign_pool.broadcast(|_| ());
    let result =
        foreign_pool.install(|| render_selected_pages_for_ocr(&bytes::Bytes::copy_from_slice(&pdf), &page_indices));
    assert!(
        result.is_ok(),
        "rendering on the foreign pool must succeed: {:?}",
        result.err()
    );

    let recorded = RENDER_CALL_THREAD_NAMES.get().unwrap().lock().unwrap().clone();
    assert!(
        recorded.iter().any(|name| name.starts_with(FOREIGN_PREFIX)),
        "the foreign pool's thread must have been recorded (unscoped) at all: {:?}",
        recorded
    );
    let observed_for_guard: std::collections::BTreeSet<&String> = recorded
        .iter()
        .filter(|name| name.starts_with(RENDER_POOL_PREFIX))
        .collect();
    assert!(
        observed_for_guard.is_empty(),
        "the render guard's own pool never ran here, so scoping to {RENDER_POOL_PREFIX} must \
             see nothing; got {:?} out of every recorded thread {:?}",
        observed_for_guard,
        recorded
    );
}

/// #1747 control: the guard's own mechanism must fail, not merely pass vacuously, when
/// the render pass genuinely runs on one thread. A pool of one is the same shape a
/// sequential regression in `render_selected_pages_from_document` would produce.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
#[serial_test::serial]
fn parallel_render_guard_fails_on_a_single_threaded_pool() {
    clear_render_call_thread_ids();

    let page_count = 20;
    let pdf = build_minimal_multi_page_pdf(page_count);
    let page_indices: Vec<usize> = (0..page_count).collect();

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .thread_name(|index| format!("{RENDER_POOL_PREFIX}-{index}"))
        .build()
        .expect("building a dedicated single-thread pool must succeed");
    pool.broadcast(|_| ());
    let result = pool.install(|| render_selected_pages_for_ocr(&bytes::Bytes::copy_from_slice(&pdf), &page_indices));
    assert!(result.is_ok(), "rendering the fixture must succeed: {:?}", result.err());

    let recorded = RENDER_CALL_THREAD_NAMES.get().unwrap().lock().unwrap().clone();
    let observed: std::collections::BTreeSet<&String> = recorded
        .iter()
        .filter(|name| name.starts_with(RENDER_POOL_PREFIX))
        .collect();
    assert_eq!(
        observed.len(),
        1,
        "a one-thread pool must render on exactly its single named thread, not the {} the \
             wide-pool guard requires; the guard's `> 1` assertion correctly fails on this shape: {:?}",
        observed.len(),
        observed
    );
}

/// GH#1796: `render_full_pdf_ocr_batch` (the `force_ocr` whole-document route) rendered
/// every batch with a plain sequential `for` loop, unlike its sibling
/// `render_selected_pages_from_document` above (the `force_ocr_pages` route), fixed for
/// #1666 to dispatch across the thread pool via `.par_iter()`. Same mechanism-proof shape
/// as `parallel_render_dispatches_across_more_than_one_thread`: a dedicated, pre-warmed
/// 4-thread named pool, page renders recorded by OS thread name and scoped to this pool's
/// own prefix (#1747), asserting more than one of the pool's own threads actually rendered
/// a page rather than inferring parallelism from wall-clock duration. Fails against the
/// unfixed sequential loop: every page renders on the single thread that called
/// `pool.install`, so `observed.len() == 1`. ~keep
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
#[serial_test::serial]
fn parallel_full_ocr_batch_render_dispatches_across_more_than_one_thread() {
    clear_render_call_thread_ids();

    let page_count = 20;
    let pdf = build_minimal_multi_page_pdf(page_count);
    let (doc, discovered_page_count, page_rotations) = open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf))
        .expect("opening the fixture for full-document OCR must succeed");
    assert_eq!(discovered_page_count, page_count, "the fixture must report every page");

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .thread_name(|index| format!("{RENDER_POOL_PREFIX}-{index}"))
        .build()
        .expect("building a dedicated 4-thread pool must succeed");
    pool.broadcast(|_| ());
    let result = pool.install(|| {
        render_full_pdf_ocr_batch(
            &doc,
            &page_rotations,
            0..page_count,
            &crate::extractors::security::SecurityLimits::default(),
            None,
        )
    });
    assert!(result.is_ok(), "rendering the fixture must succeed: {:?}", result.err());
    assert_eq!(result.unwrap().len(), page_count, "every requested page must come back");

    let recorded = RENDER_CALL_THREAD_NAMES.get().unwrap().lock().unwrap().clone();
    let observed: std::collections::BTreeSet<&String> = recorded
        .iter()
        .filter(|name| name.starts_with(RENDER_POOL_PREFIX))
        .collect();
    assert!(
        observed.len() > 1,
        "expected force_ocr's whole-document batch render to be observed on more than one \
             of this pool's own named threads (mechanism proof that rendering dispatched in \
             parallel), got {} of the pool's threads: {:?}; every thread recorded in this \
             process: {:?}",
        observed.len(),
        observed,
        recorded
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn estimate_png_encode_page_peak_bytes_matches_hand_computed_accounting() {
    // 100x50 px: source = conversion = 100*50*3 = 15,000; output = 100*50*4 + 262,144 = 282,144.
    let bytes = estimate_png_encode_page_peak_bytes(100, 50).expect("small dimensions must not overflow");

    assert_eq!(bytes, 15_000 + 15_000 + 282_144);
}

/// An `images` block that sets no render DPI field renders like no block (#4346), so it reserves
/// the same working set; a set field still raises it.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn working_set_ignores_an_images_block_that_sets_no_render_dpi() {
    let unset = crate::core::config::ImageExtractionConfig {
        inject_placeholders: false,
        ..Default::default()
    };
    let set = crate::core::config::ImageExtractionConfig {
        target_dpi: Some(300),
        ..Default::default()
    };
    let none = ocr_page_working_set_bytes(612.0, 792.0, None);
    assert_eq!(ocr_page_working_set_bytes(612.0, 792.0, Some(&unset)), none);
    assert!(ocr_page_working_set_bytes(612.0, 792.0, Some(&set)) > none);
}

/// #1666 review: the batch bound has to follow what a page actually costs. A fixed
/// per-page figure under-reserves by several times on a high-DPI page, and the batch
/// width is the only thing between a wide thread budget and that peak.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn batch_width_shrinks_for_pages_that_cost_more_to_render() {
    let images_config = crate::core::config::ImageExtractionConfig {
        target_dpi: Some(600),
        auto_adjust_dpi: Some(false),
        min_dpi: Some(72),
        max_dpi: Some(600),
        ..Default::default()
    };
    let letter_at_default_dpi = ocr_page_working_set_bytes(612.0, 792.0, None);
    let letter_at_600_dpi = ocr_page_working_set_bytes(612.0, 792.0, Some(&images_config));

    assert!(
        letter_at_600_dpi > letter_at_default_dpi * 8,
        "a 600 DPI page must cost far more than the same page at 150 DPI, got {letter_at_600_dpi} against \
             {letter_at_default_dpi}"
    );

    // Two gibibytes free, a small document, and a 32-thread budget.
    const AVAILABLE: usize = 2 * 1024 * 1024 * 1024;
    let wide = adapt_batch_size_to_memory_inner(32, 1024, letter_at_default_dpi, Some(AVAILABLE));
    let narrow = adapt_batch_size_to_memory_inner(32, 1024, letter_at_600_dpi, Some(AVAILABLE));

    assert_eq!(
        wide, 32,
        "an ordinary page must not shrink a 32-page batch on a 2 GiB host"
    );
    assert!(
        narrow < wide,
        "a 600 DPI page must shrink the batch on the same host, got {narrow} against {wide}"
    );
    assert!(narrow >= 1, "a shrunk batch must still carry one page");
}

/// #1724 review: the pipeline route's `include_page_rasters` branch validated the whole
/// batch against `max_content_size`, the accounting the single-backend path below stopped
/// doing. That limit bounds what one page costs to render and encode, so summing a batch
/// against it makes the ceiling a function of the thread budget. `target_dpi: 300` renders
/// a Letter page at 300 DPI, which is 2550x3300: one such page fits the 100 MiB default and
/// two do not, so every thread budget of two or more failed the whole extraction with a
/// validation error instead of returning pages.
#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[serial_test::serial]
async fn mixed_ocr_pipeline_route_captures_rasters_for_a_batch_wider_than_one_page() {
    // One stage over a no-op backend, which is what puts this call on the pipeline route
    // rather than the single-backend one.
    let pipeline = crate::core::config::OcrPipelineConfig {
        stages: vec![crate::core::config::OcrPipelineStage {
            backend: RASTER_PROBE_BACKEND.to_string(),
            priority: 100,
            language: None,
            preprocessing: None,
            tesseract_config: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: None,
        }],
        quality_thresholds: OcrQualityThresholds {
            pipeline_min_quality: 0.0,
            ..Default::default()
        },
    };

    assert_eq!(captured_raster_geometry(Some(pipeline)).await, TWO_LETTER_RASTERS);
}

#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[serial_test::serial]
async fn mixed_ocr_single_backend_route_captures_rasters_for_a_batch_wider_than_one_page() {
    assert_eq!(captured_raster_geometry(None).await, TWO_LETTER_RASTERS);
}

#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
const RASTER_PROBE_BACKEND: &str = "mixed-ocr-raster-batch-probe-backend";

/// Page number, width and height of two Letter pages rendered at 300 DPI.
#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
const TWO_LETTER_RASTERS: [(Option<u32>, Option<u32>, Option<u32>); 2] =
    [(Some(1), Some(2550), Some(3300)), (Some(2), Some(2550), Some(3300))];

/// The page rasters that a mixed read of two Letter pages returns under a thread budget of two.
#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
async fn captured_raster_geometry(
    pipeline: Option<crate::core::config::OcrPipelineConfig>,
) -> Vec<(Option<u32>, Option<u32>, Option<u32>)> {
    use std::sync::Arc;

    const PAGES: usize = 2;
    const BUDGET: usize = 2;

    struct NoOpPipelineBackend;

    impl crate::plugins::Plugin for NoOpPipelineBackend {
        fn name(&self) -> &str {
            RASTER_PROBE_BACKEND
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

    #[async_trait::async_trait]
    impl crate::plugins::OcrBackend for NoOpPipelineBackend {
        async fn process_image(
            &self,
            _image_bytes: &[u8],
            _config: &crate::core::config::OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            Ok(crate::types::ExtractedDocument {
                content: "recognised page text with enough real words on it to clear the noise gate".to_string(),
                ..Default::default()
            })
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(NoOpPipelineBackend)]);

    // Far above the bound, so the batch width is the thread budget and this test asserts
    // the validation rather than how much memory the machine running it has free.
    let _memory = PinnedAvailableMemory::set(8 * 1024 * 1024 * 1024);

    let pdf = build_minimal_multi_page_pdf_with_media_box(PAGES, 612, 792);
    let ocr_pages: Vec<u32> = (1..=PAGES as u32).collect();
    let config = ExtractionConfig {
        ocr: Some(crate::core::config::OcrConfig {
            backend: RASTER_PROBE_BACKEND.to_string(),
            pipeline,
            ..Default::default()
        }),
        images: Some(crate::core::config::ImageExtractionConfig {
            include_page_rasters: true,
            target_dpi: Some(300),
            ..Default::default()
        }),
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(BUDGET),
            ..Default::default()
        },
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let rasters = extract_mixed_ocr_native(
        "native",
        &[],
        &ocr_pages,
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
    .await
    .expect(
        "a two-page raster batch must not be rejected wholesale against max_content_size; \
                 a Validation error here means the batch is summed against that limit again",
    )
    .page_rasters
    .expect("include_page_rasters must return the captured rasters");

    rasters
        .iter()
        .map(|raster| (raster.page_number, raster.width, raster.height))
        .collect()
}

/// #1724 review: a memory reading of zero and a reading that failed are the same value here,
/// and the sizer turns zero into the full configured width. `memory.current` counts page
/// cache, so a container reporting no headroom is routine, and that host is exactly the one
/// handed the widest batch: one byte of headroom gives one page, no bytes gives eight.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn batch_width_treats_a_measured_zero_as_one_page() {
    const PER_PAGE: usize = 21 * 1024 * 1024;

    assert_eq!(
        adapt_batch_size_to_memory_inner(8, 0, PER_PAGE, Some(0)),
        1,
        "a host with no headroom must get a one-page batch, not the full configured width"
    );
    assert_eq!(
        adapt_batch_size_to_memory_inner(8, 0, PER_PAGE, Some(1)),
        1,
        "one byte of headroom must give the same one-page batch as none"
    );
}

/// The other half of the same distinction: a reading that failed says nothing about the
/// host, so the configured width stands.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn batch_width_keeps_the_configured_width_when_free_memory_is_unknown() {
    const PER_PAGE: usize = 21 * 1024 * 1024;

    assert_eq!(
        adapt_batch_size_to_memory_inner(8, 0, PER_PAGE, None),
        8,
        "an unreadable memory figure must leave the configured width alone"
    );
}

/// #1666/#1716: the per-page OCR route must keep as many pages in flight as the thread
/// budget allows. The batch width used to come from `security_limits.max_content_size`,
/// which pinned it at four pages for an ordinary 150 DPI document, so every stage of the
/// route -- render, PNG encode and recognition -- ran four wide whatever the budget said
/// and wall clock did not move between a budget of 4 and a budget of 32.
///
/// This counts concurrent backend calls rather than wall clock. It states the mechanism,
/// so it cannot flake under load: the route either had eight pages in flight at once or
/// it did not, however long each one took. The free-memory figure the batch width is
/// computed from is pinned rather than read from the host, so a constrained runner narrows
/// the batch for a reason this assertion would have reported as a regression.
#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[serial_test::serial]
async fn mixed_ocr_keeps_as_many_pages_in_flight_as_the_thread_budget() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BACKEND: &str = "mixed-ocr-in-flight-probe-backend";
    const PAGES: usize = 16;
    const BUDGET: usize = 8;

    struct InFlightProbeBackend {
        in_flight: Arc<AtomicUsize>,
        peak: Arc<AtomicUsize>,
        barrier: tokio::sync::Barrier,
    }

    impl InFlightProbeBackend {
        async fn probe_read(&self) -> crate::Result<crate::types::ExtractedDocument> {
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now, Ordering::SeqCst);
            // The batch is wide enough only if every page of it reaches the read before any
            // leaves. A shorter sleep lets one slow raster conversion hide a narrowed batch.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(10), self.barrier.wait()).await;
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            Ok(crate::types::ExtractedDocument::default())
        }
    }

    impl crate::plugins::Plugin for InFlightProbeBackend {
        fn name(&self) -> &str {
            BACKEND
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

    #[async_trait::async_trait]
    impl crate::plugins::OcrBackend for InFlightProbeBackend {
        async fn process_image(
            &self,
            _image_bytes: &[u8],
            _config: &crate::core::config::OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            self.probe_read().await
        }

        async fn process_rgb_pixels(
            &self,
            _raster: std::sync::Arc<crate::plugins::OcrRaster>,
            _config: &crate::core::config::OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            self.probe_read().await
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }
    }

    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(InFlightProbeBackend {
        in_flight: Arc::clone(&in_flight),
        peak: Arc::clone(&peak),
        barrier: tokio::sync::Barrier::new(BUDGET),
    })]);

    // Pin the free-memory figure the batch width is computed from. Letter pages cost about
    // 29 MB each here, and the route reserves the document plus 512 MB, so a runner with
    // less than roughly 750 MB free would size the batch below the budget and fail this on
    // its host size rather than on the behaviour under test. 8 GB is far above the bound,
    // so the width is decided by the thread budget, which is the thing being asserted.
    let _memory = PinnedAvailableMemory::set(8 * 1024 * 1024 * 1024);

    // Letter, so each page costs about 21 MB to render and encode at the default 150 DPI.
    // The batch ceiling this fix deleted divided the 100 MiB default `max_content_size`
    // by that figure and got four, so an unfixed tree reports four pages in flight here
    // and fails. A 200pt square costs 2 MB, where that ceiling computed 52 and never bit.
    let pdf = build_minimal_multi_page_pdf_with_media_box(PAGES, 612, 792);
    let ocr_pages: Vec<u32> = (1..=PAGES as u32).collect();
    let mut config = ExtractionConfig::default().with_plugin_set(plugins.clone());
    config.ocr = Some(crate::core::config::OcrConfig {
        backend: BACKEND.to_string(),
        ..Default::default()
    });
    config.runtime.max_threads = Some(BUDGET);

    extract_mixed_ocr_native(
        "native",
        &[],
        &ocr_pages,
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
    .await
    .expect("the per-page OCR route must complete");

    let observed = peak.load(Ordering::SeqCst);
    assert_eq!(
        observed, BUDGET,
        "expected {BUDGET} pages in flight at once for a {BUDGET}-thread budget over {PAGES} pages, \
             saw {observed}; a width of 4 means the batch is sized by max_content_size again"
    );
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn pipeline_batch_is_bounded_only_when_every_stage_is_tesseract() {
    let stage = |backend: &str| crate::core::config::OcrPipelineStage {
        backend: backend.to_string(),
        priority: 100,
        language: None,
        preprocessing: None,
        tesseract_config: None,
        paddle_ocr_settings: None,
        vlm_config: None,
        backend_options: None,
    };
    let pipeline = |backends: &[&str]| crate::core::config::OcrPipelineConfig {
        stages: backends.iter().map(|backend| stage(backend)).collect(),
        quality_thresholds: Default::default(),
    };
    let is_tesseract = |name: &str| name == "tesseract";

    assert!(pipeline_stages_all_match(&pipeline(&["tesseract"]), is_tesseract));
    assert!(pipeline_stages_all_match(
        &pipeline(&["tesseract", "tesseract"]),
        is_tesseract
    ));
    assert!(
        !pipeline_stages_all_match(&pipeline(&["tesseract", "vlm"]), is_tesseract),
        "a stage that no recognition session gates leaves the batch width alone"
    );
    assert!(
        !pipeline_stages_all_match(&pipeline(&[]), is_tesseract),
        "a pipeline without stages has nothing to bound"
    );
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn batch_width_follows_the_recognition_sessions_that_read_it() {
    assert_eq!(
        bound_batch_to_recognition(8, None),
        8,
        "no admission limit keeps the width"
    );
    assert_eq!(bound_batch_to_recognition(8, Some(1)), 1);
    assert_eq!(bound_batch_to_recognition(8, Some(3)), 3);
    assert_eq!(
        bound_batch_to_recognition(8, Some(0)),
        1,
        "a zero session count still reads one page per batch"
    );
    assert_eq!(
        bound_batch_to_recognition(2, Some(8)),
        2,
        "more sessions than pages must not widen a batch memory or the thread budget narrowed"
    );
}

/// The renderer's RGBA bitmap is resident beside the decoded RGB raster, the encoder's RGB
/// clone and the PNG buffer: 4 + 3 + 3 + 4 bytes a pixel plus the encoder's fixed buffer.
/// Leaving the RGBA bitmap out read 87 MB for a 300 DPI A4 scan whose render wave measured
/// about 115 MB a page.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn page_working_set_counts_the_rgba_render_bitmap() {
    let images_config = crate::core::config::ImageExtractionConfig {
        target_dpi: Some(300),
        auto_adjust_dpi: Some(false),
        min_dpi: Some(72),
        max_dpi: Some(300),
        ..Default::default()
    };
    // Letter at 300 DPI is 2550x3300.
    let pixels: usize = 2550 * 3300;

    assert_eq!(
        ocr_page_working_set_bytes(612.0, 792.0, Some(&images_config)),
        pixels * (4 + 3 + 3 + 4) + 256 * 1024
    );
}

#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
#[test]
#[serial_test::serial]
fn recognition_sessions_bound_only_the_direct_route() {
    let probe: std::sync::Arc<dyn crate::plugins::OcrBackend> = std::sync::Arc::new(RasterWidthProbeBackend {
        name: "recognition-session-gate-probe-backend",
        in_flight: Default::default(),
        peak: Default::default(),
        calls: Default::default(),
        hold_until: None,
    });
    let pipeline = crate::core::config::OcrPipelineConfig {
        stages: Vec::new(),
        quality_thresholds: Default::default(),
    };

    assert_eq!(
        direct_route_recognition_sessions(crate::plugins::set::default_plugin_set(), None, Some(&probe)),
        None,
        "a custom backend has no admission limit, so its batch keeps the thread budget's width"
    );
    assert_eq!(
        direct_route_recognition_sessions(crate::plugins::set::default_plugin_set(), None, None),
        None
    );

    let _pin = PinnedRecognitionSessions::set(2);
    assert_eq!(
        direct_route_recognition_sessions(crate::plugins::set::default_plugin_set(), None, Some(&probe)),
        Some(2)
    );
    assert_eq!(
        direct_route_recognition_sessions(crate::plugins::set::default_plugin_set(), Some(&pipeline), Some(&probe)),
        None,
        "the pipeline route reads through its stages' backends, so no one admission limit bounds it"
    );
}

#[cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
#[test]
#[serial_test::serial]
fn builtin_tesseract_batch_follows_the_process_recognition_limit() {
    crate::plugins::ensure_ocr_backends_initialized(crate::plugins::set::default_plugin_set());
    let tesseract = crate::plugins::registry::get_ocr_backend_registry()
        .read()
        .get("tesseract")
        .expect("the built-in Tesseract backend must be registered");

    assert_eq!(
        direct_route_recognition_sessions(crate::plugins::set::default_plugin_set(), None, Some(&tesseract)),
        Some(crate::core::config::concurrency::recognition_concurrency())
    );
}

/// The stages decide the pipeline route's bound through the registry: only a pipeline whose
/// every stage resolves to the built-in Tesseract backend is bounded, and the direct backend
/// plays no part once a pipeline is in effect.
#[cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
#[test]
#[serial_test::serial]
fn pipeline_route_is_bounded_only_by_builtin_tesseract_stages() {
    use std::sync::Arc;

    const PROBE: &str = "pipeline-recognition-session-probe-backend";
    let probe: Arc<dyn crate::plugins::OcrBackend> = Arc::new(RasterWidthProbeBackend {
        name: PROBE,
        in_flight: Default::default(),
        peak: Default::default(),
        calls: Default::default(),
        hold_until: None,
    });
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::clone(&probe)]);
    let tesseract = plugins
        .ocr()
        .read()
        .get("tesseract")
        .expect("the built-in Tesseract backend must be registered");
    let sessions = Some(crate::core::config::concurrency::recognition_concurrency());
    let stage = |backend: &str| crate::core::config::OcrPipelineStage {
        backend: backend.to_string(),
        priority: 100,
        language: None,
        preprocessing: None,
        tesseract_config: None,
        paddle_ocr_settings: None,
        vlm_config: None,
        backend_options: None,
    };
    let pipeline = |backends: &[&str]| crate::core::config::OcrPipelineConfig {
        stages: backends.iter().map(|backend| stage(backend)).collect(),
        quality_thresholds: Default::default(),
    };

    assert_eq!(
        route_recognition_sessions(&plugins, Some(&pipeline(&["tesseract"])), None),
        sessions,
        "a Tesseract-only pipeline waits on the recognition sessions, so its batch is bounded by them"
    );
    assert_eq!(
        route_recognition_sessions(&plugins, Some(&pipeline(&["tesseract", "tesseract"])), Some(&probe)),
        sessions,
        "the pipeline's stages, not the direct backend, decide the pipeline route's bound"
    );
    assert_eq!(
        route_recognition_sessions(&plugins, Some(&pipeline(&["tesseract", PROBE])), Some(&tesseract)),
        None,
        "a custom stage reads pages no recognition session gates"
    );
    assert_eq!(
        route_recognition_sessions(&plugins, Some(&pipeline(&[PROBE])), Some(&tesseract)),
        None
    );
    assert_eq!(
        route_recognition_sessions(
            &plugins,
            Some(&pipeline(&["tesseract", "unregistered-pipeline-stage-backend"])),
            Some(&tesseract)
        ),
        None,
        "a stage whose backend is not registered is not the built-in Tesseract"
    );
    assert_eq!(route_recognition_sessions(&plugins, None, Some(&tesseract)), sessions);
    assert_eq!(route_recognition_sessions(&plugins, None, Some(&probe)), None);
}

/// Batch sizing runs before any stage dispatch re-seeds the registry, so after the public
/// `clear_ocr_backends()` a Tesseract-only pipeline must still read as bounded rather than
/// keep the full thread-budget batch.
#[cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
#[test]
#[serial_test::serial]
fn pipeline_route_bound_survives_cleared_registry() {
    crate::plugins::clear_ocr_backends().expect("clearing the global OCR registry must succeed");
    let pipeline = crate::core::config::OcrPipelineConfig {
        stages: vec![crate::core::config::OcrPipelineStage {
            backend: "tesseract".to_string(),
            priority: 100,
            language: None,
            preprocessing: None,
            tesseract_config: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: None,
        }],
        quality_thresholds: Default::default(),
    };

    let bound = route_recognition_sessions(crate::plugins::set::default_plugin_set(), Some(&pipeline), None);
    crate::plugins::ensure_ocr_backends_initialized(crate::plugins::set::default_plugin_set());

    assert_eq!(
        bound,
        Some(crate::core::config::concurrency::recognition_concurrency()),
        "a cleared registry must be re-seeded before the pipeline's stages are resolved"
    );
}

/// A batch renders all of its pages before any is read and keeps every raster until the
/// batch's last read finishes, so the reads in flight at once are the rasters the route holds
/// at once. With recognition admitting two pages, an eight-page batch rendered six pages only
/// to wait. The unbounded run is the control: the same probe must see the full thread budget
/// there, or the bound assertion would pass on a route that never went wide. Both widths must
/// return the same text, per-page reads, warnings and failures, and each page must carry the
/// read of its own raster.
#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[serial_test::serial]
async fn mixed_ocr_holds_no_more_rasters_than_recognition_reads() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BACKEND: &str = "mixed-ocr-recognition-width-probe-backend";
    const PAGES: usize = 16;
    const BUDGET: usize = 8;
    const SESSIONS: usize = 2;

    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let hold_until = Arc::new(AtomicUsize::new(0));
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(RasterWidthProbeBackend {
        name: BACKEND,
        in_flight: Arc::clone(&in_flight),
        peak: Arc::clone(&peak),
        calls: Arc::clone(&calls),
        hold_until: Some(Arc::clone(&hold_until)),
    })]);
    let _memory = PinnedAvailableMemory::set(8 * 1024 * 1024 * 1024);

    // Every page is 8pt wider than the one before, so each renders to a distinct width.
    let media_boxes: Vec<(u32, u32)> = (0..PAGES as u32).map(|page| (200 + 8 * page, 200)).collect();
    let pdf = build_minimal_pdf_with_media_boxes(&media_boxes);
    let ocr_pages: Vec<u32> = (1..=PAGES as u32).collect();
    // Forced pages with a native boundary each, as in
    // `mixed_ocr_keeps_successful_pages_when_one_backend_call_fails`: the route then keeps
    // every page's read in the per-page map instead of judging it against the native text.
    let native_pages: Vec<String> = ocr_pages.iter().map(|page| format!("native page {page}")).collect();
    let native_text = native_pages.join("\n");
    let mut offset = 0;
    let boundaries: Vec<crate::types::PageBoundary> = native_pages
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let boundary = crate::types::PageBoundary {
                byte_start: offset,
                byte_end: offset + text.len(),
                page_number: (index + 1) as u32,
            };
            offset = boundary.byte_end + usize::from(index + 1 < native_pages.len());
            boundary
        })
        .collect();
    let mut config = ExtractionConfig {
        ocr_mode: crate::OcrMode::ForcePages {
            pages: ocr_pages.clone(),
        },
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    config.ocr = Some(crate::core::config::OcrConfig {
        backend: BACKEND.to_string(),
        ..Default::default()
    });
    config.runtime.max_threads = Some(BUDGET);

    let bounded = {
        let _sessions = PinnedRecognitionSessions::set(SESSIONS);
        extract_mixed_ocr_native(
            &native_text,
            &boundaries,
            &ocr_pages,
            &bytes::Bytes::copy_from_slice(&pdf),
            &config,
            None,
        )
        .await
        .expect("the bounded per-page OCR route must complete")
    };
    let bounded_peak = peak.swap(0, Ordering::SeqCst);
    let bounded_calls = calls.swap(0, Ordering::SeqCst);

    hold_until.store(BUDGET, Ordering::SeqCst);
    let unbounded = extract_mixed_ocr_native(
        &native_text,
        &boundaries,
        &ocr_pages,
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
    .await
    .expect("the unbounded per-page OCR route must complete");
    let unbounded_peak = peak.load(Ordering::SeqCst);
    let unbounded_calls = calls.load(Ordering::SeqCst);

    assert_eq!(
        unbounded_peak, BUDGET,
        "control: without a recognition bound the probe must see the {BUDGET}-page batch"
    );
    assert_eq!(
        bounded_peak, SESSIONS,
        "with {SESSIONS} recognition sessions the route must hold {SESSIONS} rasters at once, saw {bounded_peak}"
    );
    assert_eq!(
        (bounded_calls, unbounded_calls),
        (PAGES, PAGES),
        "every page is read once"
    );

    assert_eq!(
        bounded.text, unbounded.text,
        "the combined text must not depend on batch width"
    );
    let sorted = |reads: &ahash::AHashMap<u32, String>| -> std::collections::BTreeMap<u32, String> {
        reads.iter().map(|(page, text)| (*page, text.clone())).collect()
    };
    assert_eq!(sorted(&bounded.results_map), sorted(&unbounded.results_map));
    assert_eq!(
        format!("{:?}", bounded.warnings),
        format!("{:?}", unbounded.warnings),
        "warnings"
    );
    assert_eq!(
        format!("{:?}", bounded.page_failures),
        format!("{:?}", unbounded.page_failures),
        "page failures"
    );

    let widths: Vec<u32> = sorted(&bounded.results_map)
        .into_iter()
        .map(|(page, text)| {
            text.rsplit(' ')
                .next()
                .and_then(|width| width.trim().parse().ok())
                .unwrap_or_else(|| panic!("page {page} must carry its raster width, got {text:?}"))
        })
        .collect();
    assert_eq!(widths.len(), PAGES, "every page must have a read: {widths:?}");
    assert!(
        widths.windows(2).all(|pair| pair[0] < pair[1]),
        "each page must carry the read of its own raster, in page order: {widths:?}"
    );
}
