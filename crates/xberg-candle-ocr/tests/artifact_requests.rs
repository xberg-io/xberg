//! The engines ask their caller for pinned files before touching anything else.

#![cfg(all(any(feature = "trocr", feature = "glm-ocr"), not(target_arch = "wasm32")))]

use std::cell::RefCell;
use std::path::PathBuf;

use candle_core::Device;
use xberg_candle_ocr::artifacts::{ArtifactRequest, ResolveError};

type Seen = (String, String, String, String);

fn record(seen: &RefCell<Vec<Seen>>, request: &ArtifactRequest<'_>) -> Result<PathBuf, ResolveError> {
    seen.borrow_mut().push((
        request.repo_id.to_string(),
        request.filename.to_string(),
        request.revision.to_string(),
        request.sha256.to_string(),
    ));
    Err("stop".into())
}

#[cfg(feature = "trocr")]
#[test]
fn trocr_asks_for_the_pinned_weights_first_and_reports_the_resolver_error() {
    use xberg_candle_ocr::models::{TrocrEngine, TrocrVariant};

    let seen = RefCell::new(Vec::new());

    let error = TrocrEngine::load(TrocrVariant::BasePrinted, Device::Cpu, None, &|request| {
        record(&seen, request)
    })
    .err()
    .expect("a failing resolver fails the load");

    assert!(error.to_string().contains("stop"), "{error}");
    assert_eq!(
        seen.into_inner(),
        vec![(
            "microsoft/trocr-base-printed".to_string(),
            "model.safetensors".to_string(),
            "24216f24cd78fe1a9c8b4e6e4565aec5c9220e63".to_string(),
            "1cf4a6eedab26afaaf505f1c7f73d9634944924dbd1ed049d569db98039cd596".to_string(),
        )]
    );
}

#[cfg(feature = "glm-ocr")]
#[test]
fn glm_ocr_asks_for_the_pinned_config_first_and_reports_the_resolver_error() {
    use xberg_candle_ocr::models::glm_ocr::{GlmOcrEngine, GlmOcrTask};

    let seen = RefCell::new(Vec::new());

    let error = GlmOcrEngine::load(
        GlmOcrTask::Ocr,
        Device::Cpu,
        xberg_candle_ocr::DType::F32,
        None,
        &|request| record(&seen, request),
    )
    .err()
    .expect("a failing resolver fails the load");

    assert!(error.to_string().contains("stop"), "{error}");
    assert_eq!(
        seen.into_inner(),
        vec![(
            "zai-org/GLM-OCR".to_string(),
            "config.json".to_string(),
            "ca5d8b3e287e52589e37c28385d9655ee4372f9d".to_string(),
            "4e1daf0d8a3f63e58960ac14bcb58b7be96758cad231fb7a1e5fec60f42dcd8c".to_string(),
        )]
    );
}
