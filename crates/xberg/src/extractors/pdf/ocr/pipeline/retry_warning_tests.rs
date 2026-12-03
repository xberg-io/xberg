use super::*;
use crate::core::config::{OcrConfig, OcrQualityThresholds};
use crate::plugins::{ConfidenceSemantics, OcrBackend, OcrBackendType, Plugin};
use crate::types::ImagePreprocessingMetadata;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const PROSE: &str = "The river runs past the old mill and into the lake below the town where the farmers \
wait for the fields to dry each spring before the planting begins again";

fn preprocessing(scale_factor: f64, final_dpi: i32, dimension_clamped: bool) -> ImagePreprocessingMetadata {
    ImagePreprocessingMetadata {
        original_dimensions: (10200, 7200).into(),
        original_dpi: (300.0, 300.0).into(),
        target_dpi: 300,
        scale_factor,
        auto_adjusted: true,
        final_dpi,
        new_dimensions: None,
        resample_method: "test".to_owned(),
        dimension_clamped,
        calculated_dpi: None,
        skipped_resize: scale_factor >= 1.0,
        resize_error: None,
    }
}

/// First image: prose at a mean confidence of 40 from a dimension-clamped render. Second image:
/// twenty fragmented words from an unshrunk render.
struct ClampedThenFragmented {
    next: AtomicUsize,
}

impl Plugin for ClampedThenFragmented {
    fn name(&self) -> &str {
        "retry-warning-scripted"
    }
    fn version(&self) -> String {
        "1".to_owned()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for ClampedThenFragmented {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    fn confidence_semantics(&self) -> ConfidenceSemantics {
        ConfidenceSemantics::Legibility { scale_max: 100.0 }
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
        let first = self.next.fetch_add(1, Ordering::SeqCst) == 0;
        let mut result = crate::ExtractedDocument::default();
        if first {
            result.content = PROSE.to_owned();
            result
                .metadata
                .additional
                .insert("mean_text_conf".into(), serde_json::json!(40.0));
            result.metadata.image_preprocessing = Some(preprocessing(0.34, 72, true));
        } else {
            result.content = "ab ".repeat(20).trim().to_owned();
            result.metadata.image_preprocessing = Some(preprocessing(1.0, 300, false));
        }
        Ok(result)
    }
}

/// The whole-document collection never reads the page-level gate, so it keeps the read the gate
/// flags as noise and must keep the warning that says its text was retained.
#[tokio::test]
async fn the_whole_document_collection_keeps_the_retained_warning_of_the_read_it_keeps() {
    let images = (0..2)
        .map(|index| {
            let mut image = crate::pdf::native::images::PageFallbackImage::placeholder_jpeg(index);
            image.source_dpi = Some(300.0);
            image
        })
        .collect::<Vec<_>>();
    let backend: Arc<dyn OcrBackend> = Arc::new(ClampedThenFragmented {
        next: AtomicUsize::new(0),
    });
    let mut budget = crate::extractors::security::SecurityBudget::from_limits(&Default::default());
    let thresholds = OcrQualityThresholds::default();
    let mut context = XObjectRecoveryContext::with_budget(&mut budget, None);
    context.proven_read = Some(ProvenReadPolicy {
        thresholds: &thresholds,
        warn_when_kept: true,
    });
    let recovered =
        super::super::rendering::recover_image_xobjects(&backend, &images, 0, 1, &OcrConfig::default(), context)
            .await
            .unwrap();
    assert!(
        recovered.read_is_noise,
        "the gate flags the clamped, low-confidence read"
    );

    let mut outcome = PipelineXObjectRecoveryOutcome::new(1);
    append_pipeline_xobject_page(&mut outcome, recovered, 0, 0, false);
    assert!(outcome.page_texts[0].contains("ab ab"), "{:?}", outcome.page_texts);
    assert!(
        outcome
            .warnings
            .iter()
            .any(|warning| warning.message.contains("its text was retained")),
        "{:?}",
        outcome.warnings
    );
}
