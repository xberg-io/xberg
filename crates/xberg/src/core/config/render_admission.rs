//! Per-page admission control before automatic mixed PDF OCR page rasterization.

/// A page about to be rasterized for OCR, with its planned raster size.
///
/// `page_index` is zero-based, matching the PDF page render API. `planned_width` and
/// `planned_height` are the pixel dimensions of the raster the OCR route would allocate
/// before any security-budget reduction; a skipped page allocates nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(alef, alef(skip))]
pub struct RenderAdmissionRequest {
    /// Zero-based PDF page index.
    pub page_index: usize,
    /// Planned raster width in pixels.
    pub planned_width: u32,
    /// Planned raster height in pixels.
    pub planned_height: u32,
}

/// Whether an OCR route may rasterize a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(alef, alef(skip))]
pub enum RenderAdmissionDecision {
    /// Rasterize and OCR the page.
    #[default]
    Admit,
    /// Do not rasterize or OCR the page; its native text (if any) is kept.
    Skip,
}

type RenderAdmissionFn = dyn Fn(RenderAdmissionRequest) -> RenderAdmissionDecision + Send + Sync;

/// Rust-only callback invoked with each page's planned raster dimensions before the automatic
/// mixed PDF OCR route allocates its raster.
///
/// Return [`RenderAdmissionDecision::Skip`] to leave the page unrendered and un-OCR'd. Callers
/// that budget memory can reserve the planned raster bytes in the callback and reject a page
/// that does not fit.
///
/// The callback runs during extraction and must be thread-safe. It is not serialized and does not
/// appear in language bindings.
#[derive(Clone)]
#[cfg_attr(alef, alef(skip))]
pub struct RenderAdmissionHook {
    callback: std::sync::Arc<RenderAdmissionFn>,
}

#[cfg_attr(alef, alef(skip))]
impl RenderAdmissionHook {
    /// Create a hook from a function or closure.
    pub fn new(callback: impl Fn(RenderAdmissionRequest) -> RenderAdmissionDecision + Send + Sync + 'static) -> Self {
        Self {
            callback: std::sync::Arc::new(callback),
        }
    }

    /// Ask the hook whether `request` may be rasterized.
    #[must_use]
    pub fn admit(&self, request: RenderAdmissionRequest) -> RenderAdmissionDecision {
        (self.callback)(request)
    }
}

impl std::fmt::Debug for RenderAdmissionHook {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("RenderAdmissionHook")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_is_runtime_state_and_not_serialized_on_extraction_config() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_in_hook = std::sync::Arc::clone(&calls);
        let hook = RenderAdmissionHook::new(move |_| {
            calls_in_hook.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            RenderAdmissionDecision::Skip
        });
        let config = crate::core::config::ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime {
                render_admission_hook: Some(hook),
                ..Default::default()
            },
            ..Default::default()
        };
        let value = serde_json::to_value(&config).expect("config serializes");
        assert!(value.get("runtime").is_none());
        let parsed: crate::core::config::ExtractionConfig = serde_json::from_value(value).expect("config deserializes");
        assert!(parsed.runtime.render_admission_hook.is_none());
        let clone = config.clone();
        assert_eq!(
            clone
                .runtime
                .render_admission_hook
                .expect("clone keeps the hook")
                .admit(RenderAdmissionRequest {
                    page_index: 0,
                    planned_width: 10,
                    planned_height: 10,
                }),
            RenderAdmissionDecision::Skip
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
