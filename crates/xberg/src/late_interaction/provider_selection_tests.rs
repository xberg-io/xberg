use super::{LATE_INTERACTION_REVISION, use_cpu_for_preset};
use crate::core::config::LateInteractionModelType as Model;
use crate::core::config::acceleration::ExecutionProviderType;

#[test]
fn only_automatic_macos_requests_for_the_pinned_default_use_cpu() {
    let default = Model::default();
    let auto = ExecutionProviderType::Auto;
    assert!(use_cpu_for_preset(
        &default,
        auto.clone(),
        true,
        LATE_INTERACTION_REVISION
    ));
    assert!(!use_cpu_for_preset(
        &default,
        auto.clone(),
        false,
        LATE_INTERACTION_REVISION
    ));
    assert!(!use_cpu_for_preset(&default, auto.clone(), true, "another-revision"));
    for provider in [
        ExecutionProviderType::Cpu,
        ExecutionProviderType::CoreMl,
        ExecutionProviderType::Cuda,
        ExecutionProviderType::TensorRt,
    ] {
        assert!(!use_cpu_for_preset(&default, provider, true, LATE_INTERACTION_REVISION));
    }
    let other_preset = Model::Preset { name: "colbert".into() };
    let custom = Model::Custom {
        model_id: "xberg-io/late-interaction-models".into(),
        model_file: Some("gte-moderncolbert-v1/model.onnx".into()),
        additional_files: Vec::new(),
        max_length: None,
        revision: None,
    };
    for model in [&other_preset, &custom] {
        assert!(!use_cpu_for_preset(
            model,
            auto.clone(),
            true,
            LATE_INTERACTION_REVISION
        ));
    }
}
