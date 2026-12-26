// What each phase reads and writes differs per feature leg, and with it which bindings need `mut`
// and which imports are read at all. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;

/// The original and effective configs of a page's primary read, and the handle its observations come
/// back on. The observer and the orientation retry's capture are for that read alone, so the inputs
/// stay unmarked. `retry` comes with the config the capture is judged by.
#[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
pub(super) fn primary_read_configs(
    original: &crate::core::config::OcrConfig,
    effective: &crate::core::config::OcrConfig,
    retry: Option<(
        &super::orientation_retry::OrientationRetry,
        &crate::core::config::OcrConfig,
    )>,
    word_inventory: bool,
    geometry_only: bool,
) -> (
    crate::core::config::OcrConfig,
    crate::core::config::OcrConfig,
    Option<crate::ocr::preprocessing::geometry_evidence::GeometryEvidence>,
) {
    use crate::ocr::preprocessing::geometry_evidence::GeometryEvidence;

    let geometry = if word_inventory {
        Some(GeometryEvidence::with_word_inventory())
    } else {
        geometry_only.then(GeometryEvidence::of_geometry)
    };
    let mut configs = (original.clone(), effective.clone());
    configs.0.read_runtime.geometry.clone_from(&geometry);
    configs.1.read_runtime.geometry.clone_from(&geometry);
    if let Some((retry, config)) = retry {
        retry.capture_primary(config, [&mut configs.0, &mut configs.1]);
    }
    (configs.0, configs.1, geometry)
}

impl PageOcrContext<'_> {
    /// Read every page of one rendered batch, in parallel where OS threads exist.
    pub(super) async fn read_batch(
        mut self,
        batch_start: usize,
        rendered: &RenderedBatch<'_>,
    ) -> OcrRunResult<(Self, BatchReads)> {
        let batch_count = rendered.encoded.len();
        let mut reads = BatchReads {
            band_redrawn_rows: ahash::AHashMap::new(),
            // (correction_degrees, upright_width, upright_height) applied by
            // `upright_raster_for_backend` before this page's backend call, so the matching
            // `undo_upright_raster_correction` below maps the result back correctly (#643).
            upright_correction: vec![(0, 0, 0); batch_count],
            results: vec![None; batch_count],
            // Backend error and its display text for a page whose OCR call failed, if any (#1444). The
            // page's entry in `results` is an empty document in that case, so the blank-page
            // image-XObject fallback gets its chance before the failure is reported.
            errors: (0..batch_count).map(|_| None).collect(),
            unrecovered_at_limit: Vec::new(),
            #[cfg(all(
                feature = "ocr",
                feature = "layout-detection",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            column_orders: (0..batch_count).map(|_| None).collect(),
            #[cfg(all(
                feature = "pdf",
                feature = "ocr",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            detached_frames: vec![false; batch_count],
            #[cfg(all(
                feature = "pdf",
                feature = "ocr",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            number_frames: vec![false; batch_count],
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            paint_frames: vec![false; batch_count],
        };

        // See the sibling JoinSet block above: `Send` futures aren't available on wasm32. ~keep
        #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
        self.read_pages_in_parallel(batch_start, rendered, &mut reads).await?;
        #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
        self.read_pages_in_order(batch_start, rendered, &mut reads).await?;
        Ok((self, reads))
    }
}

#[cfg(all(test, feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
mod tests {
    use super::super::orientation_retry::OrientationRetry;
    use super::primary_read_configs;
    use crate::core::config::{ExtractionConfig, OcrConfig};
    use crate::ocr::preprocessing::{ReadObservations, geometry_evidence::WordInventory};

    #[test]
    fn a_primary_page_read_carries_the_observer_and_capture_on_copies() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), Default::default());
        let original = OcrConfig::default();
        let effective = OcrConfig::default();

        for (word_inventory, geometry_only) in [(true, false), (true, true), (false, true)] {
            for copy in 0..2 {
                let (original_read, effective_read, geometry) = primary_read_configs(
                    &original,
                    &effective,
                    Some((&retry, &effective)),
                    word_inventory,
                    geometry_only,
                );
                let geometry = geometry.expect("a condition asks for an observer");
                let reads = [original_read, effective_read];
                reads[copy]
                    .read_runtime
                    .geometry
                    .as_ref()
                    .expect("the read carries the observer")
                    .absorb(&ReadObservations {
                        deskews: vec![true],
                        word_inventories: vec![(7, 0)],
                    });
                assert!(geometry.scale_only(), "the read reports to the returned observer");
                assert_eq!(
                    geometry
                        .word_inventory()
                        .map(|WordInventory { count, skipped }| (count, skipped)),
                    word_inventory.then_some((7, 0))
                );
                #[cfg(auto_rotate)]
                for read in &reads {
                    assert!(matches!(
                        read.read_runtime.orientation_capture,
                        Some(crate::ocr::tesseract_backend::orientation_evidence::Capture::Primary)
                    ));
                }
            }
        }

        let (original_read, effective_read, geometry) = primary_read_configs(&original, &effective, None, false, false);
        assert!(geometry.is_none());
        for read in [&original_read, &effective_read, &original, &effective] {
            assert!(read.read_runtime.geometry.is_none());
            #[cfg(auto_rotate)]
            assert!(read.read_runtime.orientation_capture.is_none());
        }
    }
}
