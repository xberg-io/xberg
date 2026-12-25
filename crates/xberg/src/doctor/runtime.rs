//! Native runtime libraries the configuration needs: ONNX Runtime and pdfium.

use super::DoctorCheck;
use crate::core::config::{
    EmbeddingModelType, ExtractionConfig, LateInteractionModelType, NerBackendKind, PdfBackend,
    SparseEmbeddingModelType,
};

/// Outcome of binding a runtime library; `None` when this build has no such runtime.
type Binding = Option<Result<(), String>>;

pub(super) fn check_onnxruntime(config: &ExtractionConfig, probe: &dyn Fn() -> Binding) -> Vec<DoctorCheck> {
    const NAME: &str = "runtime.onnxruntime";
    if !uses_onnxruntime(config) {
        return vec![DoctorCheck::skip(
            NAME,
            "no configured feature runs a model on ONNX Runtime",
        )];
    }
    vec![match probe() {
        Some(Ok(())) => DoctorCheck::pass(NAME, "ONNX Runtime is available"),
        Some(Err(error)) => DoctorCheck::fail(NAME, error),
        None => DoctorCheck::skip(NAME, "this build links no ONNX Runtime"),
    }]
}

pub(super) fn check_pdfium(config: &ExtractionConfig, probe: &dyn Fn() -> Binding) -> Vec<DoctorCheck> {
    const NAME: &str = "runtime.pdfium";
    if !config
        .pdf_options
        .as_ref()
        .is_some_and(|pdf| pdf.backend == PdfBackend::Pdfium)
    {
        return vec![DoctorCheck::skip(NAME, "the pdfium backend is not selected")];
    }
    vec![match probe() {
        Some(Ok(())) => DoctorCheck::pass(NAME, "pdfium is bound"),
        Some(Err(error)) => DoctorCheck::fail(NAME, error),
        None => DoctorCheck::skip(NAME, "the pdfium backend is not compiled into this build"),
    }]
}

fn uses_onnxruntime(config: &ExtractionConfig) -> bool {
    let ocr = config
        .ocr
        .as_ref()
        .filter(|_| !config.effective_disable_ocr())
        .is_some_and(|ocr| {
            let ort_backend = |name: &str| {
                matches!(
                    crate::plugins::registry::canonical_ocr_backend_name(name).as_str(),
                    "paddle-ocr" | "sceptre"
                )
            };
            // An unset `ocr.auto_rotate` leaves the Tesseract preprocessing flag in effect. ~keep
            let auto_rotate = ocr.auto_rotate.unwrap_or_else(|| {
                let stage_configs = ocr
                    .pipeline
                    .iter()
                    .flat_map(|pipeline| &pipeline.stages)
                    .map(|stage| stage.tesseract_config.as_ref());
                std::iter::once(ocr.tesseract_config.as_ref())
                    .chain(stage_configs)
                    .flatten()
                    .any(|tesseract| {
                        tesseract
                            .preprocessing
                            .as_ref()
                            .is_some_and(|preprocessing| preprocessing.auto_rotate)
                    })
            });
            auto_rotate
                || ort_backend(&ocr.backend)
                || ocr
                    .pipeline
                    .as_ref()
                    .is_some_and(|pipeline| pipeline.stages.iter().any(|stage| ort_backend(&stage.backend)))
        });
    let chunking = config.chunking.as_ref().is_some_and(|chunking| {
        chunking.embedding.as_ref().is_some_and(|embedding| {
            matches!(
                embedding.model,
                EmbeddingModelType::Preset { .. } | EmbeddingModelType::Custom { .. }
            )
        }) || chunking
            .sparse_embedding
            .as_ref()
            .is_some_and(|sparse| !matches!(sparse.model, SparseEmbeddingModelType::Plugin { .. }))
            || chunking
                .late_interaction
                .as_ref()
                .is_some_and(|late| !matches!(late.model, LateInteractionModelType::Plugin { .. }))
    });
    let ner = [
        config.ner.as_ref(),
        config.redaction.as_ref().and_then(|redaction| redaction.ner.as_ref()),
    ]
    .into_iter()
    .flatten()
    .any(|ner| ner.backend == NerBackendKind::Onnx);
    let transcription = config
        .transcription
        .as_ref()
        .is_some_and(|transcription| transcription.enabled);

    config.layout.is_some() || ocr || chunking || ner || transcription
}

#[cfg(ort_dynamic_discovery)]
pub(super) fn bind_onnxruntime() -> Binding {
    Some(crate::ort_discovery::preload_ort_runtime().map_err(|error| error.to_string()))
}

#[cfg(all(not(ort_dynamic_discovery), feature = "ort-bundled"))]
pub(super) fn bind_onnxruntime() -> Binding {
    Some(Ok(()))
}

#[cfg(all(not(ort_dynamic_discovery), not(feature = "ort-bundled")))]
pub(super) fn bind_onnxruntime() -> Binding {
    None
}

#[cfg(all(feature = "pdf", feature = "pdf-pdfium", not(target_arch = "wasm32")))]
pub(super) fn bind_pdfium() -> Binding {
    Some(crate::extractors::pdf::probe_pdfium_binding())
}

#[cfg(not(all(feature = "pdf", feature = "pdf-pdfium", not(target_arch = "wasm32"))))]
pub(super) fn bind_pdfium() -> Binding {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::{LayoutDetectionConfig, PdfConfig};
    use crate::doctor::ProbeStatus;

    fn only(checks: Vec<DoctorCheck>) -> (String, ProbeStatus, String) {
        assert_eq!(checks.len(), 1);
        let check = &checks[0];
        (check.name.clone(), check.status, check.message.clone())
    }

    #[test]
    fn onnxruntime_is_probed_only_for_a_configuration_that_uses_it() {
        let unused = only(check_onnxruntime(&ExtractionConfig::default(), &|| {
            panic!("an unused runtime must not be loaded")
        }));
        assert_eq!(unused.1, ProbeStatus::Skip);

        let config = ExtractionConfig {
            layout: Some(LayoutDetectionConfig::default()),
            ..Default::default()
        };
        assert_eq!(
            only(check_onnxruntime(&config, &|| Some(Ok(())))),
            (
                "runtime.onnxruntime".to_string(),
                ProbeStatus::Pass,
                "ONNX Runtime is available".to_string()
            )
        );
        let failed = only(check_onnxruntime(&config, &|| Some(Err("not loadable".to_string()))));
        assert_eq!((failed.1, failed.2), (ProbeStatus::Fail, "not loadable".to_string()));
        assert_eq!(only(check_onnxruntime(&config, &|| None)).1, ProbeStatus::Skip);
    }

    #[test]
    fn preprocessing_auto_rotate_needs_onnxruntime_unless_overridden() {
        let rotating = serde_json::json!({"preprocessing": {"auto_rotate": true}});
        let status = |ocr: serde_json::Value| {
            let config: ExtractionConfig = serde_json::from_value(serde_json::json!({ "ocr": ocr })).unwrap();
            only(check_onnxruntime(&config, &|| Some(Ok(())))).1
        };

        assert_eq!(status(serde_json::json!({})), ProbeStatus::Skip);
        assert_eq!(
            status(serde_json::json!({"tesseract_config": rotating})),
            ProbeStatus::Pass
        );
        assert_eq!(
            status(serde_json::json!({
                "pipeline": {"stages": [{"backend": "tesseract", "tesseract_config": rotating}]}
            })),
            ProbeStatus::Pass
        );
        assert_eq!(
            status(serde_json::json!({"auto_rotate": false, "tesseract_config": rotating})),
            ProbeStatus::Skip
        );
    }

    #[test]
    fn onnxruntime_backend_names_match_in_any_case() {
        let status = |ocr: serde_json::Value| {
            let config: ExtractionConfig = serde_json::from_value(serde_json::json!({ "ocr": ocr })).unwrap();
            only(check_onnxruntime(&config, &|| Some(Ok(())))).1
        };

        for backend in ["PaddleOCR", "Paddle-OCR", "Sceptre"] {
            assert_eq!(status(serde_json::json!({"backend": backend})), ProbeStatus::Pass);
            assert_eq!(
                status(serde_json::json!({"pipeline": {"stages": [{"backend": backend}]}})),
                ProbeStatus::Pass
            );
        }
        assert_eq!(status(serde_json::json!({"backend": "Tesseract"})), ProbeStatus::Skip);
    }

    #[test]
    fn pdfium_is_probed_only_when_selected() {
        let unused = only(check_pdfium(&ExtractionConfig::default(), &|| {
            panic!("an unselected backend must not be bound")
        }));
        assert_eq!(unused.1, ProbeStatus::Skip);

        let config = ExtractionConfig {
            pdf_options: Some(PdfConfig {
                backend: PdfBackend::Pdfium,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            only(check_pdfium(&config, &|| Some(Ok(())))),
            (
                "runtime.pdfium".to_string(),
                ProbeStatus::Pass,
                "pdfium is bound".to_string()
            )
        );
        assert_eq!(
            only(check_pdfium(&config, &|| Some(Err("missing".to_string())))).1,
            ProbeStatus::Fail
        );
        assert_eq!(only(check_pdfium(&config, &|| None)).1, ProbeStatus::Skip);
    }
}
