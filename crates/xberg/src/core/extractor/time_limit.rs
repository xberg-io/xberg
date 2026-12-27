//! The `extraction_timeout_secs` handling shared by the file and bytes routes.
//!
//! The wrapper that applies these is `deadline::run_with_time_limit`. It takes an already
//! type-erased future, not a generic one: the callers' future types are deep enough that another
//! generic async layer overflows rustc's auto-trait recursion limit (E0275) when `extract` is
//! type-erased to `dyn Future + Send`. ~keep

use crate::cancellation::CancellationToken;
use crate::types::ExtractedDocument;
use crate::{Result, XbergError};
use std::time::Duration;
use web_time::Instant;

/// How long extraction may keep running after the limit, to finish its page in hand and return
/// the pages it holds. A stuck backend cannot hold the caller past it.
///
/// Ten seconds covers one OCR batch (a page costs 1 to 2 s, and a batch is at most the thread
/// budget wide) plus the assembly of the finished pages, while keeping the overrun of the
/// caller's limit short. An extraction that needs longer gets the `Timeout` error as before.
pub(crate) const PARTIAL_RESULT_GRACE: Duration = Duration::from_secs(10);

const WARNING_SOURCE: &str = "timeout";

/// The wait of a server job's timer around a whole extraction call. Paced page reads
/// end by themselves at the limit, so that the text they keep is returned; the outer timer gives
/// them [`PARTIAL_RESULT_GRACE`] to do it. Any other work gets no time beyond `limit`.
#[cfg(feature = "api")]
pub(crate) async fn await_outer<F>(
    future: &mut F,
    limit: Duration,
    token: Option<&CancellationToken>,
) -> std::result::Result<F::Output, tokio::time::error::Elapsed>
where
    F: std::future::Future + Unpin,
{
    match tokio::time::timeout(limit, &mut *future).await {
        Err(_elapsed) if token.is_some_and(CancellationToken::has_paced_reads) => {
            tokio::time::timeout(PARTIAL_RESULT_GRACE, future).await
        }
        outcome => outcome,
    }
}

/// Starts the limit on `token`: records its deadline for the post-processing stages that check it
/// between batches (a model call that never yields keeps the timeout future from firing).
pub(super) fn arm(token: Option<&CancellationToken>, secs: u64) {
    if let Some(token) = token {
        token.set_deadline(crate::core::clock::now() + Duration::from_secs(secs));
    }
}

/// Build the per-call timed config before an entry point waits for its document slot.
///
/// The caller's token gets its own soft-stop state, and the deadline is armed before queueing so
/// the slot wait counts toward `extraction_timeout_secs` instead of starting after acquisition.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(super) fn for_entry_point(
    config: &crate::core::config::ExtractionConfig,
) -> Option<Box<crate::core::config::ExtractionConfig>> {
    let secs = config.extraction_timeout_secs;
    (secs > 0).then(|| {
        let mut owned = Box::new(config.clone());
        owned.ensure_cancel_token();
        // Each timed extraction gets its own soft-stop state, so a caller's token that is
        // reused for another extraction never starts out stopped.
        owned.runtime.cancel_token = owned
            .runtime
            .cancel_token
            .as_ref()
            .map(crate::cancellation::CancellationToken::scoped);
        arm(owned.runtime.cancel_token.as_ref(), secs);
        owned
    })
}

/// The limit passed. Asks an extraction whose page loop is running on `token`, or whose page reads
/// are paced, to stop at the
/// next page boundary and returns the token to await the extraction for [`PARTIAL_RESULT_GRACE`]
/// more. Any other extraction is cancelled and gets the timeout error at once.
pub(super) fn begin_grace(
    token: Option<&CancellationToken>,
    secs: u64,
    started: Instant,
) -> std::result::Result<&CancellationToken, XbergError> {
    if token.is_some_and(CancellationToken::is_cancelled) {
        return Err(XbergError::Cancelled);
    }
    match token.filter(|token| token.keeps_partial_result()) {
        Some(token) => {
            token.request_stop();
            Ok(token)
        }
        None => Err(hard_timeout(token, secs, started)),
    }
}

/// The outcome of awaiting an extraction through its grace period. A stopped extraction returns
/// the pages it finished with a warning naming the first page it did not read, and one with the
/// number and the first page of the pictures it did not read; one that did not return in time is
/// cancelled and gets the timeout error.
pub(super) fn finish_grace(
    outcome: std::result::Result<Result<ExtractedDocument>, tokio::time::error::Elapsed>,
    token: &CancellationToken,
    secs: u64,
    started: Instant,
) -> Result<ExtractedDocument> {
    if token.is_cancelled() {
        return Err(XbergError::Cancelled);
    }
    match outcome {
        Ok(Ok(_)) if token.lost_text_to_time_limit() => {
            super::cacheability::invalidate_current();
            Err(timed_out(secs, started))
        }
        Ok(Ok(mut document)) => {
            if token.result_is_partial() {
                // The operation-wide caches must not keep a partial document.
                super::cacheability::invalidate_current();
            }
            if let Some(page) = token.first_unread_page() {
                crate::core::diagnostics::push_warning(
                    &mut document.processing_warnings,
                    WARNING_SOURCE,
                    format!(
                        "Extraction reached extraction_timeout_secs ({secs}s) and returned the pages it finished: \
                         page {page} is the first page that was not read."
                    ),
                );
            }
            let unread = token.unread_pictures();
            if unread > 0 {
                let pictures = if unread == 1 { "picture was" } else { "pictures were" };
                let place = token
                    .first_page_with_an_unread_picture()
                    .map(|page| format!(" (the first on page {page})"))
                    .unwrap_or_default();
                crate::core::diagnostics::push_warning(
                    &mut document.processing_warnings,
                    WARNING_SOURCE,
                    format!(
                        "Extraction reached extraction_timeout_secs ({secs}s): {unread} {pictures} not read{place}, \
                         so the text of the result is not complete."
                    ),
                );
            }
            Ok(document)
        }
        // A stopped run that read nothing reports the limit with the caller's numbers.
        Ok(Err(XbergError::Timeout { .. })) => Err(timed_out(secs, started)),
        Ok(Err(error)) => Err(error),
        Err(_elapsed) => Err(hard_timeout(Some(token), secs, started)),
    }
}

fn hard_timeout(token: Option<&CancellationToken>, secs: u64, started: Instant) -> XbergError {
    if token.is_some_and(|token| !token.cancel_for_timeout()) {
        XbergError::Cancelled
    } else {
        timed_out(secs, started)
    }
}

fn timed_out(secs: u64, started: Instant) -> XbergError {
    XbergError::Timeout {
        elapsed_ms: started.elapsed().as_millis() as u64,
        limit_ms: secs * 1000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn elapsed() -> tokio::time::error::Elapsed {
        tokio::time::timeout(Duration::ZERO, std::future::pending::<()>())
            .await
            .expect_err("a pending future must time out")
    }

    #[test]
    fn cancellation_at_the_deadline_takes_precedence_over_starting_grace() {
        let token = CancellationToken::new();
        let _guard = token.enter_page_loop();
        token.cancel();

        let result = begin_grace(Some(&token), 3, Instant::now());

        assert!(matches!(result, Err(XbergError::Cancelled)));
        assert!(!token.stop_requested());
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_during_grace_takes_precedence_when_extraction_never_returns() {
        let token = CancellationToken::new();
        let _guard = token.enter_page_loop();
        let started = Instant::now();
        let grace_token = begin_grace(Some(&token), 3, started).unwrap();
        let caller = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(PARTIAL_RESULT_GRACE / 2).await;
            caller.cancel();
        });

        let outcome = tokio::time::timeout(PARTIAL_RESULT_GRACE, std::future::pending()).await;
        assert!(outcome.is_err());
        let result = finish_grace(outcome, grace_token, 3, started);

        assert!(matches!(result, Err(XbergError::Cancelled)));
    }

    #[test]
    fn begin_grace_cancels_an_extraction_without_a_page_loop() {
        let token = CancellationToken::new();

        let outcome = begin_grace(Some(&token), 3, Instant::now());

        assert!(matches!(outcome, Err(XbergError::Timeout { limit_ms: 3000, .. })));
        assert!(token.is_cancelled());
        assert!(!token.stop_requested());
    }

    #[test]
    fn begin_grace_asks_a_page_loop_to_stop_without_cancelling() {
        let token = CancellationToken::new();
        let _guard = token.enter_page_loop();

        let outcome = begin_grace(Some(&token), 3, Instant::now());

        assert!(outcome.is_ok());
        assert!(token.stop_requested());
        assert!(!token.is_cancelled());
    }

    #[test]
    fn begin_grace_skips_the_grace_once_the_page_loop_is_over() {
        let token = CancellationToken::new();
        drop(token.enter_page_loop());

        let outcome = begin_grace(Some(&token), 3, Instant::now());

        assert!(matches!(outcome, Err(XbergError::Timeout { limit_ms: 3000, .. })));
        assert!(token.is_cancelled(), "a timeout after the loops is a hard timeout");
        assert!(!token.stop_requested());
    }

    #[test]
    fn begin_grace_waits_for_a_document_a_stage_was_cut_from() {
        let token = CancellationToken::new();
        let stage = token.enter_page_loop();
        token.note_stage_cut();
        drop(stage);

        let outcome = begin_grace(Some(&token), 3, Instant::now());

        assert!(outcome.is_ok(), "the finished text must not be discarded");
        assert!(!token.is_cancelled());
    }

    /// A page loop that sees the deadline first ends by itself, before anything asked it to stop.
    #[test]
    fn begin_grace_waits_for_the_pages_of_a_loop_that_the_limit_ended() {
        let token = CancellationToken::new();
        let pages = token.enter_page_loop();
        token.note_unread_page(3);
        drop(pages);

        let outcome = begin_grace(Some(&token), 3, Instant::now());

        assert!(outcome.is_ok(), "the pages that were read must not be discarded");
        assert!(!token.is_cancelled());
    }

    #[test]
    fn finish_grace_names_the_first_unread_page_of_a_partial_result() {
        let token = CancellationToken::new();
        token.note_unread_page(7);
        token.note_unread_page(4);

        let document = finish_grace(Ok(Ok(ExtractedDocument::default())), &token, 3, Instant::now())
            .expect("a stopped page loop must return its pages");

        let warning = document
            .processing_warnings
            .iter()
            .find(|warning| warning.source == WARNING_SOURCE)
            .expect("a partial result must carry the timeout warning");
        assert!(warning.message.contains("page 4 is the first page that was not read"));
        assert!(!token.is_cancelled());
    }

    #[tokio::test]
    async fn finish_grace_names_no_unread_page_when_only_a_table_pass_was_cut() {
        let token = CancellationToken::new();
        token.request_stop();
        token.note_page_pass_cut();
        assert!(token.cut_short_by_time_limit());

        super::super::cacheability::scope(async {
            let document = finish_grace(Ok(Ok(ExtractedDocument::default())), &token, 3, Instant::now())
                .expect("a table cut still returns its document");
            assert!(
                document.processing_warnings.is_empty(),
                "{:?}",
                document.processing_warnings
            );
            assert!(!super::super::cacheability::is_cacheable());
        })
        .await;
    }

    #[tokio::test]
    async fn finish_grace_keeps_the_operation_caches_off_when_only_a_stage_was_cut() {
        let token = CancellationToken::new();
        token.note_stage_cut();
        assert!(token.first_unread_page().is_none());

        super::super::cacheability::scope(async {
            finish_grace(Ok(Ok(ExtractedDocument::default())), &token, 3, Instant::now())
                .expect("a stage cut still returns its document");
            assert!(!super::super::cacheability::is_cacheable());
        })
        .await;
    }

    /// The limit falls in an added read of a picture, so the stages after it are skipped. All text was
    /// read: the document is returned with it and is not cached.
    #[tokio::test]
    async fn finish_grace_keeps_the_text_when_a_stage_is_cut_after_a_dropped_read() {
        let token = CancellationToken::new();
        let added_read = token.enter_page_loop();
        begin_grace(Some(&token), 3, Instant::now()).expect("the added read opens the grace period");
        drop(added_read);
        token.note_background_read_overtaken();
        token.note_stage_cut();
        let read = ExtractedDocument {
            content: "FIRSTREAD".to_string(),
            ..Default::default()
        };

        super::super::cacheability::scope(async {
            let document = finish_grace(Ok(Ok(read)), &token, 3, Instant::now())
                .expect("a cut stage must not cost the text that was read");
            assert_eq!(document.content, "FIRSTREAD");
            assert!(!super::super::cacheability::is_cacheable());
        })
        .await;
    }

    #[tokio::test]
    async fn finish_grace_leaves_the_operation_caches_on_when_nothing_was_cut() {
        let token = CancellationToken::new();

        super::super::cacheability::scope(async {
            finish_grace(Ok(Ok(ExtractedDocument::default())), &token, 3, Instant::now())
                .expect("a finished run is returned as it is");
            assert!(super::super::cacheability::is_cacheable());
        })
        .await;
    }

    /// The embedded pictures of a document are read before the pages that are paced. The limit falls in
    /// an added read of the first picture, and the engine then refuses the other pictures.
    #[cfg(all(
        any(feature = "ocr", feature = "ocr-pipeline"),
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    #[tokio::test]
    async fn finish_grace_names_the_unread_pictures_when_the_pacing_starts_after_the_limit() {
        for unread_page in [None, Some(2)] {
            let token = CancellationToken::new();
            arm(Some(&token), 3);
            let added_read = token.enter_page_loop();
            begin_grace(Some(&token), 3, Instant::now()).expect("the added read opens the grace period");
            drop(added_read);
            token.note_background_read_overtaken();
            for page in [Some(5), None, Some(4)] {
                token.note_unread_picture(page);
            }
            token.pace_page_reads();
            if let Some(page) = unread_page {
                token.note_unread_page(page);
            }

            let document = super::super::cacheability::scope(async {
                let document = finish_grace(Ok(Ok(ExtractedDocument::default())), &token, 3, Instant::now())
                    .expect("the paced pages are kept");
                assert!(!super::super::cacheability::is_cacheable());
                document
            })
            .await;
            assert!(token.result_is_partial(), "the document must not be cached");

            let named = |text: &str| document.processing_warnings.iter().any(|w| w.message.contains(text));
            assert!(
                named("3 pictures were not read (the first on page 4)"),
                "{:?}",
                document.processing_warnings
            );
            assert_eq!(
                named("page 2 is the first page that was not read"),
                unread_page.is_some()
            );
        }
    }

    /// The limit cut an added read and then a first read. The document that lost the text of a picture
    /// is refused, and nothing of the run is cached.
    #[cfg(all(
        any(feature = "ocr", feature = "ocr-pipeline"),
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    #[tokio::test]
    async fn finish_grace_keeps_a_run_that_lost_text_out_of_the_cache() {
        let token = CancellationToken::new();
        let added_read = token.enter_page_loop();
        begin_grace(Some(&token), 3, Instant::now()).expect("the added read opens the grace period");
        drop(added_read);
        token.note_background_read_overtaken();
        token.note_unread_picture(Some(1));

        super::super::cacheability::scope(async {
            assert!(super::super::cacheability::is_cacheable());
            let result = finish_grace(Ok(Ok(ExtractedDocument::default())), &token, 3, Instant::now());
            assert!(matches!(result, Err(XbergError::Timeout { .. })), "{result:?}");
            assert!(!super::super::cacheability::is_cacheable());
        })
        .await;
    }

    #[test]
    fn finish_grace_adds_no_warning_when_the_run_read_every_page() {
        let token = CancellationToken::new();

        let document = finish_grace(Ok(Ok(ExtractedDocument::default())), &token, 3, Instant::now())
            .expect("a finished run is returned as it is");

        assert!(document.processing_warnings.is_empty());
    }

    #[test]
    fn finish_grace_reports_the_callers_limit_when_nothing_was_read() {
        let token = CancellationToken::new();
        let nothing_read = Err(XbergError::Timeout {
            elapsed_ms: 0,
            limit_ms: 0,
        });

        let outcome = finish_grace(Ok(nothing_read), &token, 3, Instant::now());

        assert!(matches!(outcome, Err(XbergError::Timeout { limit_ms: 3000, .. })));
    }

    #[tokio::test]
    async fn finish_grace_cancels_an_extraction_that_outlives_the_grace() {
        let token = CancellationToken::new();
        let outcome = elapsed().await;

        let result = finish_grace(Err(outcome), &token, 3, Instant::now());

        assert!(matches!(result, Err(XbergError::Timeout { limit_ms: 3000, .. })));
        assert!(token.is_cancelled(), "the hard bound must cancel the token");
    }
}

#[cfg(test)]
mod entry_point_deadline_tests;

#[cfg(all(test, feature = "ocr", feature = "pdf", feature = "bundle-tessdata-eng"))]
mod ocr_worker_deadline_tests;
