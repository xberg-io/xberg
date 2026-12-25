//! #3029: a native PDF that reaches `extraction_timeout_secs` inside its text loop must return the
//! pages the loop read within the grace period, not wait the grace out and fail with `Timeout`
//! because the stages after the loop ignore the stop.
//!
//! One page carries [`HOLD_PAGE_LOOP_MARKER`], which holds the loop there. The test then moves the
//! timer past the limit, so the limit passes inside the loop however long the work ahead of it took;
//! every page after the held one is left unread.

use super::tests::build_paged_text_pdf;
use super::{HOLD_PAGE_LOOP_MARKER, PAGE_LOOP_HELD};
use crate::XbergError;
use crate::core::config::{ChunkingConfig, ExtractionConfig, PageConfig};
use crate::core::extractor::extract_bytes;
use crate::types::ExtractedDocument;
use std::sync::atomic::Ordering;
use std::time::Duration;
use web_time::Instant;

/// Far longer than the work ahead of the loop can take, the wait for a document slot included: the
/// limit passes only when [`extract_held`] moves the timer.
const LIMIT_SECS: u64 = 600;
/// Unread pages stay in the document as empty pages, so a stage after the loop that ignores the
/// stop and reworks every page has enough of them to outlast the grace.
const PAGE_COUNT: usize = 200;

fn page_mark(page: usize) -> String {
    format!("PAGEMARK{page:04}")
}

/// The fixture with the loop held after `held_page` (1-based), which it reads before the stop.
fn held_pdf(held_page: usize) -> Vec<u8> {
    let pdf = build_paged_text_pdf(PAGE_COUNT, 10);
    let held_page_token = page_mark(held_page);
    assert_eq!(
        held_page_token.len(),
        HOLD_PAGE_LOOP_MARKER.len(),
        "an equal-length swap keeps the stream lengths and xref offsets valid"
    );
    let at = pdf
        .windows(held_page_token.len())
        .position(|window| window == held_page_token.as_bytes())
        .expect("the held page opens with its page mark");
    let mut held = pdf;
    held[at..at + held_page_token.len()].copy_from_slice(HOLD_PAGE_LOOP_MARKER.as_bytes());
    held
}

fn timed_config() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        extraction_timeout_secs: LIMIT_SECS,
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(1),
            ..Default::default()
        },
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Returns once a marked page holds the text loop.
async fn page_loop_held() {
    while !PAGE_LOOP_HELD.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Extract on a current-thread runtime and end the time limit once the loop is held.
///
/// The grace is a hard timeout on the extraction future and runs on the real clock, so a result
/// that arrives at all arrived inside it; a stage after the loop that ignores the stop for longer
/// than the grace ends in `Timeout`, which this rejects. A shorter one is caught by
/// [`assert_post_loop_pass_skipped`] instead of by an elapsed-time margin. The elapsed time is only
/// reported.
async fn extract_held(held_page: usize, config: &ExtractionConfig) -> ExtractedDocument {
    let pdf = held_pdf(held_page);
    PAGE_LOOP_HELD.store(false, Ordering::SeqCst);
    let started = Instant::now();
    let mut extraction = Box::pin(extract_bytes(&pdf, "application/pdf", config));
    let outcome = tokio::select! {
        outcome = &mut extraction => outcome,
        () = page_loop_held() => {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(LIMIT_SECS)).await;
            tokio::time::resume();
            extraction.await
        }
    };
    let took = started.elapsed();
    match outcome {
        Ok(result) => result,
        Err(XbergError::Timeout { .. }) => {
            panic!("Timeout after {took:?}: the pages read before the limit were not returned")
        }
        Err(error) => panic!("unexpected error after {took:?}: {error}"),
    }
}

/// The scan grade, published as `scanned_confidence` and `scanned_pages`, is the page pass that runs
/// after the text loop and reads every page again (it also decides which pages OCR reworks). A
/// stopped loop skips it, so both stay `None`; a grade on a cut-short result means that pass ignored
/// the stop. [`native_pdf_read_to_the_end_is_scan_graded`] is the control that a finished loop grades.
fn assert_post_loop_pass_skipped(result: &ExtractedDocument) {
    let Some(crate::types::FormatMetadata::Pdf(pdf)) = &result.metadata.format else {
        panic!("a PDF result carries PDF metadata: {:?}", result.metadata.format);
    };
    assert_eq!(
        (pdf.scanned_confidence, pdf.scanned_pages.as_deref()),
        (None, None),
        "the page pass after the text loop ran on a cut-short result"
    );
}

fn assert_cut_short_after_the_first_page(result: &ExtractedDocument) {
    assert_post_loop_pass_skipped(result);
    assert!(
        result
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "timeout"
                && warning.message.contains("page 2 is the first page that was not read")),
        "the result must name page 2 as the first unread page: {:?}",
        result.processing_warnings
    );
    let pages = result.pages.as_deref().expect("page contents were requested");
    assert_eq!(pages.len(), PAGE_COUNT, "unread pages stay in place");
    assert!(pages[0].content.contains(HOLD_PAGE_LOOP_MARKER));
    assert!(
        pages[1..].iter().all(|page| page.content.trim().is_empty()),
        "only the first page was read"
    );
    assert!(result.content.contains(HOLD_PAGE_LOOP_MARKER));
}

/// Control for [`assert_post_loop_pass_skipped`]: the same document read to its end, with no page
/// holding the loop, is scan graded.
#[tokio::test(flavor = "multi_thread")]
async fn native_pdf_read_to_the_end_is_scan_graded() {
    let pdf = build_paged_text_pdf(PAGE_COUNT, 10);
    let config = ExtractionConfig {
        extraction_timeout_secs: 0,
        ..timed_config()
    };

    let result = extract_bytes(&pdf, "application/pdf", &config)
        .await
        .expect("an unlimited extraction succeeds");

    let Some(crate::types::FormatMetadata::Pdf(pdf)) = &result.metadata.format else {
        panic!("a PDF result carries PDF metadata: {:?}", result.metadata.format);
    };
    assert!(pdf.scanned_confidence.is_some(), "a finished text loop is scan graded");
    assert!(pdf.scanned_pages.is_some(), "a finished text loop is scan graded");
}

#[tokio::test]
#[serial_test::serial(held_page_loop)]
async fn native_pdf_cut_short_in_the_text_loop_returns_its_pages_without_waiting_out_the_grace() {
    let result = extract_held(1, &timed_config()).await;

    assert_cut_short_after_the_first_page(&result);
}

/// #2958: a loop stopped after several pages returns each of them, in order, and names the page after
/// the last one read.
#[tokio::test]
#[serial_test::serial(held_page_loop)]
async fn native_pdf_cut_short_after_several_pages_keeps_every_page_it_read() {
    const HELD_PAGE: usize = 3;

    let result = extract_held(HELD_PAGE, &timed_config()).await;

    assert_post_loop_pass_skipped(&result);
    assert!(
        result
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "timeout"
                && warning.message.contains("page 4 is the first page that was not read")),
        "the result must name page 4 as the first unread page: {:?}",
        result.processing_warnings
    );
    let pages = result.pages.as_deref().expect("page contents were requested");
    assert_eq!(pages.len(), PAGE_COUNT, "unread pages stay in place");
    let read_marks = [page_mark(1), page_mark(2), HOLD_PAGE_LOOP_MARKER.to_string()];
    for (page, expected) in pages[..HELD_PAGE].iter().zip(read_marks) {
        assert!(
            page.content.contains(&expected),
            "page {} must hold its own text: {:?}",
            page.page_number,
            page.content
        );
    }
    assert!(
        pages[HELD_PAGE..].iter().all(|page| page.content.trim().is_empty()),
        "no page after the held one was read"
    );
}

/// The post-processing pipeline runs inside the grace too, so a processor that reworks every page
/// must not carry a cut-short result past it.
#[tokio::test]
#[serial_test::serial(held_page_loop)]
async fn native_pdf_cut_short_with_chunking_still_returns_inside_the_grace() {
    let config = ExtractionConfig {
        chunking: Some(ChunkingConfig::default()),
        ..timed_config()
    };

    let result = extract_held(1, &config).await;

    assert_cut_short_after_the_first_page(&result);
}

/// Embedding the chunks of a cut-short document runs on the extraction's own task, so it cannot
/// be timed out once started: it must be skipped. The model is a preset that does not exist, so a
/// run that did reach the embedding stage fails at once with an `embedding` warning instead of
/// downloading a model.
#[cfg(feature = "embeddings")]
#[tokio::test]
#[serial_test::serial(held_page_loop)]
async fn native_pdf_cut_short_skips_chunk_embeddings() {
    use crate::core::config::{EmbeddingConfig, EmbeddingModelType};

    let config = ExtractionConfig {
        chunking: Some(ChunkingConfig {
            embedding: Some(EmbeddingConfig {
                model: EmbeddingModelType::Preset {
                    name: "no-such-embedding-preset".to_string(),
                },
                ..EmbeddingConfig::default()
            }),
            ..ChunkingConfig::default()
        }),
        ..timed_config()
    };

    let result = extract_held(1, &config).await;

    assert_cut_short_after_the_first_page(&result);
    assert!(
        result
            .processing_warnings
            .iter()
            .all(|warning| warning.source != "embedding"),
        "the embedding stage ran on a cut-short result: {:?}",
        result.processing_warnings
    );
    assert!(
        result
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "pdf_time_limit" && warning.message.contains("chunk embeddings")),
        "the skipped embeddings must be reported: {:?}",
        result.processing_warnings
    );
}

/// The outline-OCR search runs after the text loop, so a cut-short run reports it as skipped when the
/// default config would have run it: an automatic OCR backend is registered and the near-empty
/// fallback is not off. The layer of the cut-short document holds text, so only a search that does not
/// wait for an empty layer lists it. The run resolves its backends from a set of its own, so a test
/// that changes the default set cannot take the automatic backend away.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[tokio::test]
#[serial_test::serial(held_page_loop)]
async fn native_pdf_cut_short_reports_the_skipped_outline_search_on_a_text_layer() {
    let plugins = std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test());
    let timed_config = || timed_config().with_plugin_set(plugins.clone());
    let skipped_stages = |result: &ExtractedDocument| {
        result
            .processing_warnings
            .iter()
            .filter(|warning| warning.source == "pdf_time_limit")
            .map(|warning| warning.message.to_string())
            .collect::<Vec<_>>()
    };

    let result = extract_held(1, &timed_config()).await;
    assert!(
        crate::plugins::registry::automatic_ocr_backend_is_registered(&plugins),
        "the run needs an automatic OCR backend"
    );
    assert!(
        skipped_stages(&result)
            .iter()
            .any(|message| message.contains("outline OCR candidates")),
        "the skipped search must be reported: {:?}",
        result.processing_warnings
    );

    let refused = ExtractionConfig {
        ocr_near_empty_fallback: Some(false),
        ..timed_config()
    };
    let result = extract_held(1, &refused).await;
    assert!(
        skipped_stages(&result)
            .iter()
            .all(|message| !message.contains("outline OCR candidates")),
        "a run that refuses the automatic route has no search to skip: {:?}",
        result.processing_warnings
    );
}
