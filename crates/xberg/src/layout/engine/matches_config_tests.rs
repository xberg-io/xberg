#![cfg(any(feature = "onnx-runtime", all(inference_ort, model_download, unix)))]

use super::*;

struct StubModel;

impl LayoutModel for StubModel {
    fn detect(&mut self, _img: &RgbImage) -> Result<Vec<crate::layout::types::LayoutDetection>, LayoutError> {
        unreachable!("matches_config never runs inference")
    }

    fn detect_with_threshold(
        &mut self,
        _img: &RgbImage,
        _threshold: f32,
    ) -> Result<Vec<crate::layout::types::LayoutDetection>, LayoutError> {
        unreachable!("matches_config never runs inference")
    }

    fn name(&self) -> &str {
        "stub"
    }
}

#[test]
fn shared_pool_matches_config_across_thread_budgets() {
    let name = "shared_pool_matches_config_across_thread_budgets";
    if crate::inference::discovery::test_ort_environment(name).is_none() {
        return;
    }
    let config = LayoutEngineConfig::default();
    let engine = LayoutEngine {
        model: Box::new(StubModel),
        config: config.clone(),
        thread_budget: 1,
    };
    assert!(engine.matches_config(&config, 1));
    // `sceptre-ocr-ort` supplies the environment, which has no shared pool. ~keep
    assert_eq!(
        engine.matches_config(&config, 8),
        cfg!(not(feature = "sceptre-ocr-ort")),
        "only under the shared pool may a different thread budget reuse the cached engine"
    );
    let different = LayoutEngineConfig {
        confidence_threshold: Some(0.5),
        ..config
    };
    assert!(!engine.matches_config(&different, 8));
}
