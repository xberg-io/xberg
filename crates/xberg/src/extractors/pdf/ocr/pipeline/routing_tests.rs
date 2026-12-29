#[cfg(all(test, not(target_arch = "wasm32"), feature = "ocr-pipeline"))]
mod mixed_ltr_recovery_config_tests {
    use super::super::ocr_config_for_page_extraction;

    #[test]
    fn should_capture_pdf_word_elements_only_for_recovery_eligible_mixed_rtl_config() {
        let ordinary = crate::core::config::ocr::OcrConfig::default();
        let mixed_rtl = crate::core::config::ocr::OcrConfig {
            language: vec!["ara".to_string(), "eng".to_string()],
            ..Default::default()
        };
        let mut explicit_psm = mixed_rtl.clone();
        explicit_psm.tesseract_config.get_or_insert_default().psm = Some(6);

        assert!(
            ocr_config_for_page_extraction(crate::plugins::set::default_plugin_set(), &ordinary)
                .element_config
                .is_none()
        );
        assert!(
            ocr_config_for_page_extraction(crate::plugins::set::default_plugin_set(), &mixed_rtl)
                .element_config
                .is_some_and(|elements| elements.include_elements)
        );
        assert!(
            ocr_config_for_page_extraction(crate::plugins::set::default_plugin_set(), &explicit_psm)
                .element_config
                .is_none()
        );
    }
}

#[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod matched_layer_evidence_tests {
    use super::super::captures_matched_layer_occurrences;

    #[test]
    fn matched_layer_occurrences_stay_empty_without_scale_only_geometry() {
        assert!(!captures_matched_layer_occurrences(false, false));
        assert!(!captures_matched_layer_occurrences(false, true));
        assert!(captures_matched_layer_occurrences(true, false));
        assert!(!captures_matched_layer_occurrences(true, true));
    }
}

#[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
mod geometry_evidence_tests {
    use super::super::GeometryEvidence;

    #[test]
    fn only_the_concurrent_route_runs_the_geometry_and_language_passes() {
        assert!(GeometryEvidence::concurrent().runs());
        assert!(!GeometryEvidence::sequential().runs());
    }
}

#[cfg(all(test, feature = "ocr-pipeline"))]
mod markdown_backend_output_format_tests {
    use super::super::wants_vlm_output_format;
    use crate::core::config::{OcrConfig, OutputFormat};

    #[test]
    fn markdown_answering_backends_are_told_the_output_format_unless_the_caller_set_one() {
        let unset = OcrConfig::default();
        for backend in ["vlm", "candle-glm-ocr", "Candle-PaddleOCR-VL", "candle-deepseek-ocr"] {
            assert!(wants_vlm_output_format(&unset, backend), "{backend}");
        }
        for backend in ["tesseract", "paddle-ocr", "candle-trocr"] {
            assert!(!wants_vlm_output_format(&unset, backend), "{backend}");
        }
        let set = OcrConfig {
            output_format: Some(OutputFormat::Plain),
            ..Default::default()
        };
        assert!(!wants_vlm_output_format(&set, "candle-glm-ocr"));
    }
}

#[cfg(all(test, feature = "ocr", feature = "layout-detection"))]
#[test]
fn a_detached_page_gets_its_own_frame_flag() {
    use super::detached_page_frame;

    let frames = Some([false, true].as_slice());
    assert_eq!(detached_page_frame(frames, 0).as_deref(), Some([false].as_slice()));
    assert_eq!(detached_page_frame(frames, 1).as_deref(), Some([true].as_slice()));
    assert_eq!(detached_page_frame(frames, 2), None);
    assert_eq!(detached_page_frame(None, 0), None);
}

// ~keep Without PaddleOCR the default config has no pipeline, and only a pipeline takes this retry.
#[cfg(all(test, paddle_ocr, auto_rotate, feature = "ocr", not(target_arch = "wasm32")))]
#[test]
fn layout_pages_get_an_orientation_retry_only_when_their_frames_are_known() {
    use super::ExtractionConfig;
    use super::resolve_mixed_ocr_routing;

    let config = ExtractionConfig::default();
    let pages = std::collections::HashSet::from([1]);
    let has_retry = |layout_active, frames_known| {
        resolve_mixed_ocr_routing(&config, &pages, 1, false, layout_active, frames_known, None)
            .expect("the default route resolves")
            .orientation_retry
            .is_some()
    };
    assert!(has_retry(false, false));
    assert!(has_retry(true, true));
    assert!(!has_retry(true, false));
}

#[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[test]
fn layout_orientation_retry_uses_each_siblings_frame() {
    use super::orientation_retry_page_eligible;

    let frames = Some([false, true, false].as_slice());
    let eligible: Vec<_> = (0..4)
        .filter(|&page| orientation_retry_page_eligible(true, true, frames, page))
        .collect();
    assert_eq!(eligible, [1]);
    assert!(!orientation_retry_page_eligible(false, true, frames, 1));
    assert!(!orientation_retry_page_eligible(true, true, None, 1));
    assert!(orientation_retry_page_eligible(true, false, None, 1));
}
