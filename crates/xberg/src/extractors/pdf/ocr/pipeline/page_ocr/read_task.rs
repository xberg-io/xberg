//! The backend read of one page, run as its own task.

// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
#[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
use super::reads::primary_read_configs;
use super::*;

#[cfg(all(feature = "pdf", feature = "ocr"))]
type OrderedProof = super::tall_source::augmentation::PrimaryProof;
#[cfg(not(all(feature = "pdf", feature = "ocr")))]
type OrderedProof = ();
#[cfg(feature = "ocr")]
type CaptionProof = super::caption_conversion::CaptionRewrite;
#[cfg(not(feature = "ocr"))]
type CaptionProof = ();

/// What one page's read task hands back to the batch.
pub(super) type FinishedPageRead = PageRead<OrderedProof, CaptionProof>;

/// Read one page with the backend and every recognition retry that applies to it.
pub(super) async fn read_page(task: PageReadTask) -> FinishedPageRead {
    let PageReadTask {
        idx,
        correction_degrees,
        upright_width,
        upright_height,
        cancel_token,
        plugins,
        backend_clone,
        original_config,
        config_clone,
        retained_source_bytes,
        upright_data,
        whole_page_raster,
        page_index_offset,
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        retry,
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        recognition_recovery,
        #[cfg(feature = "ocr")]
        caption_raster,
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        ordered_raster,
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        observe_detached_frame,
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        observe_paint_frame,
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        observe_number_frame,
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        probe_reads,
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        certified_background,
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "layout-detection",
            not(target_arch = "wasm32")
        ))]
        column_raster,
    } = task;
    if cancel_token.as_ref().is_some_and(|t| t.is_cancelled()) {
        return PageRead::failed(
            idx,
            correction_degrees,
            (upright_width, upright_height),
            crate::XbergError::Cancelled,
        );
    }
    let (original_config, config_clone) = match crate::extractors::image::reserve_retained_ocr_raster(
        &plugins,
        &backend_clone,
        (original_config, config_clone),
        retained_source_bytes,
    ) {
        Ok(configs) => configs,
        Err(error) => {
            return PageRead::failed(idx, correction_degrees, (upright_width, upright_height), error);
        }
    };
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    let primary_config = retry
        .as_ref()
        .and_then(|(retry, _)| retry.primary_config(&config_clone));
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    let read_config = primary_config.as_ref().unwrap_or(&config_clone);
    #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
    let read_config = &config_clone;
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    let (original_read, effective_read, geometry) = primary_read_configs(
        &original_config,
        read_config,
        retry.as_ref().map(|(retry, _)| (&**retry, &config_clone)),
        caption_raster.is_some(),
        ordered_raster.is_some() || observe_detached_frame || observe_number_frame || observe_paint_frame,
    );
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    let read = super::read_reuse::read(
        probe_reads.as_ref().filter(|_| primary_config.is_none()),
        super::read_reuse::ReadIdentity {
            plugins: &plugins,
            page: (page_index_offset + idx + 1) as u32,
            backend: &backend_clone,
            configs: (&original_read, &effective_read),
            whole_page_raster,
            correction_degrees,
        },
        upright_data.ocr_page(),
        cancel_token.as_ref(),
        |data| {
            crate::extractors::image::process_whole_page_ocr_with_sparse_retry(
                &plugins,
                &backend_clone,
                data,
                &original_read,
                &effective_read,
                crate::extractors::image::SparseRetryPolicy {
                    whole_page_raster,
                    allow_standard_retry: false,
                },
                cancel_token.as_ref(),
            )
        },
    );
    #[cfg(not(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32"))))]
    let read = crate::extractors::image::process_whole_page_ocr_with_sparse_retry(
        &plugins,
        &backend_clone,
        upright_data.ocr_page(),
        &original_config,
        read_config,
        crate::extractors::image::SparseRetryPolicy {
            whole_page_raster,
            allow_standard_retry: false,
        },
        cancel_token.as_ref(),
    );
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    let (result, scale_only, inventory) = {
        let result = read.await;
        let scale_only = geometry.as_ref().is_some_and(|evidence| evidence.scale_only());
        let inventory = geometry.as_ref().and_then(|evidence| evidence.word_inventory());
        (result, scale_only, inventory)
    };
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    let paint_read = (observe_paint_frame && scale_only)
        .then(|| result.as_ref().ok().map(|read| blake3::hash(read.content.as_bytes())))
        .flatten();
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let background = (certified_background && scale_only && observe_paint_frame)
        .then(|| super::symbol_noise_background::Evidence::capture(result.as_ref().ok()?, page_index_offset + idx))
        .flatten();
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    let number_proof = observe_number_frame
        .then(|| {
            result
                .as_ref()
                .ok()
                .and_then(|read| super::number_recovery::ReadProof::capture(read, scale_only))
        })
        .flatten();
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    let detached_frame_read =
        observe_detached_frame && scale_only && result.as_ref().is_ok_and(detached_mixed_frame::stock_mixed_read);
    #[cfg(not(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32"))))]
    let detached_frame_read = false;
    // Stock orientation preserves table-bearing primaries but later restores
    // the caller's public element policy. Capture the complete internal read here.
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    let ordered_proof = ordered_raster
        .filter(|_| scale_only)
        .zip(result.as_ref().ok())
        .and_then(|(raster, document)| {
            super::tall_source::augmentation::PrimaryProof::capture(
                document,
                Some(document.ocr_elements.as_slice()).filter(|items| !items.is_empty())?,
                raster,
            )
        });
    #[cfg(not(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32"))))]
    let (result, ordered_proof) = (read.await, None::<()>);
    // ~keep A table makes the recognition retry keep the original attempt.
    #[cfg(feature = "ocr")]
    let captured_caption = if let Some((raster, mut limits)) = caption_raster
        && primary_config.is_some()
        && scale_only
    {
        let candidate = inventory.zip(result.as_ref().ok()).and_then(|(inventory, result)| {
            super::caption_conversion::capture(result, (upright_width, upright_height), &mut limits, inventory)
        });
        super::caption_conversion::verify_paint(candidate, raster, retained_source_bytes, limits, cancel_token.clone())
            .await
    } else {
        None
    };
    #[cfg(not(feature = "ocr"))]
    let captured_caption = None::<()>;
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    let result = if let Some((retry, raster)) = retry {
        retry
            .after_ocr(
                &backend_clone,
                raster,
                (&original_config, &config_clone),
                result,
                cancel_token.as_ref(),
                recognition_recovery,
            )
            .await
    } else {
        result
    };
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "layout-detection",
        not(target_arch = "wasm32")
    ))]
    let (result, column_order) = match (column_raster, result) {
        (Some(raster), Ok(baseline)) if !detached_frame_read => super::column_retry::retry(
            &plugins,
            baseline,
            &backend_clone,
            raster,
            &config_clone,
            cancel_token.as_ref(),
        )
        .await
        .map_or_else(|error| (Err(error), None), |(primary, order)| (Ok(primary), order)),
        (_, result) => (result, None),
    };
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    let number_frame = number_proof.is_some_and(|proof| result.as_ref().is_ok_and(|read| proof.matches(read)));
    #[cfg(not(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32"))))]
    let number_frame = false;
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    let ordered_proof = ordered_proof.filter(|proof| result.as_ref().is_ok_and(|selected| proof.matches(selected)));
    #[cfg(feature = "ocr")]
    let captured_caption =
        captured_caption.filter(|proof| result.as_ref().is_ok_and(|selected| proof.matches_selected(selected)));
    #[cfg(feature = "ocr")]
    let paint_frame = paint_read.is_some_and(|hash| {
        result
            .as_ref()
            .is_ok_and(|read| hash == blake3::hash(read.content.as_bytes()))
    });
    PageRead {
        page_idx: idx,
        correction_degrees,
        upright_width,
        upright_height,
        #[cfg(all(
            feature = "ocr",
            feature = "layout-detection",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        column_order,
        result,
        ordered_proof,
        detached_frame_read,
        captured_caption,
        number_frame,
        #[cfg(feature = "ocr")]
        paint_frame,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        background,
    }
}
