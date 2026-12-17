//! Compiled with and without `tokio-runtime`: the context travels in a task-local with it and in
//! a thread-local installed around each poll without it.

use super::*;
use crate::XbergError;

async fn publishable_after(error: XbergError) -> bool {
    scope(async {
        assert!(can_publish_outer_result());
        block_publication_after_stage_failure(&error);
        tokio::task::yield_now().await;
        can_publish_outer_result()
    })
    .await
}

#[tokio::test]
async fn a_missing_dependency_still_caches() {
    assert!(publishable_after(XbergError::MissingDependency("feature".to_string())).await);
}

/// `Validation` is not evidence of a permanent failure: a failed tokenizer download has that type.
#[tokio::test]
async fn any_other_stage_error_keeps_the_result_out_of_the_cache() {
    for error in [
        XbergError::Other("unknown".to_string()),
        XbergError::validation("Failed to resolve tokenizer"),
        XbergError::UnsupportedFormat("from a custom processor".to_string()),
        XbergError::parsing("LLM request failed"),
    ] {
        let shown = error.to_string();
        assert!(!publishable_after(error).await, "{shown}");
    }
}

#[tokio::test]
async fn a_stage_failure_ends_with_its_operation() {
    scope(async { block_publication_after_untyped_stage_failure() }).await;
    assert!(current().is_none(), "the context must not outlive the scope");
    scope(async { assert!(can_publish_outer_result()) }).await;
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[tokio::test]
async fn a_failed_batch_item_marks_the_batch_but_not_its_siblings() {
    scope(async {
        let failed = tokio::spawn(inherit_batch_item(scope(async {
            block_publication_after_untyped_stage_failure();
            can_publish_outer_result()
        })));
        assert!(!failed.await.unwrap(), "the failed item is not published");
        let sibling = tokio::spawn(inherit_batch_item(scope(async { can_publish_outer_result() })));
        assert!(sibling.await.unwrap(), "a sibling is still published");
        assert!(!can_publish_outer_result(), "the batch holds the failed item");
    })
    .await;
}

/// A page task of one document shares that document's flag, unlike a batch item.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[tokio::test]
async fn an_inherited_task_marks_the_document_that_spawned_it() {
    scope(async {
        tokio::spawn(inherit(async { block_publication_after_untyped_stage_failure() }))
            .await
            .unwrap();
        assert!(!can_publish_outer_result());
    })
    .await;
}
