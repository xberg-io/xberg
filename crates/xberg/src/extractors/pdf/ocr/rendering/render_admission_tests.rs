use super::*;
use crate::core::config::{RenderAdmissionDecision, RenderAdmissionHook, RenderAdmissionRequest};
use std::sync::{Arc, Mutex};

/// #3791: the hook is called with the planned raster dimensions before any raster is allocated,
/// can skip a page without a render failure, and leaving it unset keeps the existing render.
#[test]
fn render_admission_hook_receives_planned_dimensions_and_can_skip_before_rendering() {
    let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0);
    let (doc, _page_count, rotations) =
        open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).expect("fixture opens");
    let limits = crate::extractors::security::SecurityLimits::default();

    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_in_hook = Arc::clone(&seen);
    let hook = RenderAdmissionHook::new(move |request| {
        seen_in_hook.lock().expect("capture lock").push(request);
        RenderAdmissionDecision::Skip
    });
    let admitted = admit_render_pages(&doc, &[0], &limits, |_| None, None, Some(&hook));
    assert!(admitted.is_empty(), "a skipped page must not be rasterized");
    assert_eq!(
        *seen.lock().expect("capture lock"),
        vec![RenderAdmissionRequest {
            page_index: 0,
            planned_width: 1275,
            planned_height: 1650,
        }],
        "the hook must see the page index and the Letter page's planned 150 DPI raster"
    );
    let (pages, failures, dpis) = render_selected_pages_with_image_config(
        &doc,
        &rotations,
        &admitted,
        &limits,
        |_| PageLook {
            images_config: None,
            text_ink: true,
        },
        None,
        &mut Vec::new(),
    );
    assert!(pages.is_empty());
    assert!(failures.is_empty(), "a skipped page is not a render failure");
    assert!(dpis.is_empty());

    // Negative control: with no hook the same page still renders at those planned dimensions.
    let admitted = admit_render_pages(&doc, &[0], &limits, |_| None, None, None);
    assert_eq!(admitted, [0]);
    let (pages, failures, _) = render_selected_pages_with_image_config(
        &doc,
        &rotations,
        &admitted,
        &limits,
        |_| PageLook {
            images_config: None,
            text_ink: true,
        },
        None,
        &mut Vec::new(),
    );
    assert!(failures.is_empty());
    assert_eq!(pages.len(), 1);
    assert_eq!(
        (pages[0].1.width(), pages[0].1.height()),
        (1275, 1650),
        "the planned dimensions must match the raster the renderer allocates"
    );
}

#[test]
fn render_admission_hook_admit_keeps_the_page() {
    let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0);
    let (doc, _page_count, rotations) =
        open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).expect("fixture opens");
    let limits = crate::extractors::security::SecurityLimits::default();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_in_hook = Arc::clone(&calls);
    let hook = RenderAdmissionHook::new(move |_| {
        calls_in_hook.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        RenderAdmissionDecision::Admit
    });
    let admitted = admit_render_pages(&doc, &[0], &limits, |_| None, None, Some(&hook));
    assert_eq!(admitted, [0]);
    let (pages, failures, _) = render_selected_pages_with_image_config(
        &doc,
        &rotations,
        &admitted,
        &limits,
        |_| PageLook {
            images_config: None,
            text_ink: true,
        },
        None,
        &mut Vec::new(),
    );
    assert!(failures.is_empty());
    assert_eq!(pages.len(), 1);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// The hook's decisions are part of no cache key, so a result with a skipped page must not be
/// served to a call without the hook.
#[tokio::test]
async fn only_a_skipped_page_keeps_the_result_out_of_the_cache() {
    use crate::core::extractor::cacheability;

    let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0);
    let (doc, _page_count, _rotations) =
        open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).expect("fixture opens");
    let limits = crate::extractors::security::SecurityLimits::default();

    for (decision, publishable) in [
        (RenderAdmissionDecision::Admit, true),
        (RenderAdmissionDecision::Skip, false),
    ] {
        let hook = RenderAdmissionHook::new(move |_| decision);
        cacheability::scope(async {
            admit_render_pages(&doc, &[0], &limits, |_| None, None, Some(&hook));
            assert_eq!(cacheability::can_publish_outer_result(), publishable, "{decision:?}");
        })
        .await;
    }
}
