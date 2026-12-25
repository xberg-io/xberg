//! Compiled with and without `tokio-runtime`: the context travels in a task-local with it and in
//! a thread-local installed around each poll without it.

use super::*;
use crate::XbergError;

const GLOBAL_REGISTRY_CHILD_ROOT: &str = "XBERG_STAGE_FAILURE_REGISTRY_CHILD";

fn run_global_registry_child(child: &str) {
    let module = module_path!().split_once("::").expect("crate module prefix").1;
    let qualified = format!("{module}::{child}");
    crate::utils::test_support::run_child_test(&qualified, GLOBAL_REGISTRY_CHILD_ROOT, child, |_| {});
}

fn in_global_registry_child() -> bool {
    crate::utils::test_support::child_test_root(GLOBAL_REGISTRY_CHILD_ROOT).is_some()
}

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
async fn a_missing_dependency_keeps_the_result_out_of_the_cache() {
    assert!(!publishable_after(XbergError::MissingDependency("onnxruntime".to_string())).await);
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

#[cfg(feature = "liter-llm")]
#[tokio::test]
async fn a_permanent_provider_rejection_still_caches_and_a_transient_one_does_not() {
    use crate::llm::provider_failure::ProviderCallFailure;
    use liter_llm::LiterLlmError;

    let rejected = |error| XbergError::parsing_with_source("LLM request failed", ProviderCallFailure::new(error));
    assert!(
        publishable_after(rejected(LiterLlmError::BadRequest {
            message: "too large".to_string(),
            status: 413,
            upstream: None,
        }))
        .await
    );
    assert!(
        !publishable_after(rejected(LiterLlmError::ServerError {
            message: "boom".to_string(),
            status: 500,
            upstream: None,
        }))
        .await
    );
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

/// Sequential items run in their own scope instead of a spawned task.
#[tokio::test]
async fn a_failed_scoped_batch_item_marks_the_batch_but_not_its_sibling() {
    scope(async {
        let failed = scope_batch_item(async {
            block_publication_after_untyped_stage_failure();
            can_publish_outer_result()
        })
        .await;
        assert!(!failed, "the failed item is not published");
        let sibling = scope_batch_item(async { can_publish_outer_result() }).await;
        assert!(sibling, "a sibling is still published");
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

/// Fails on the first batch item and records whether the second one may still be cached.
struct FailsOnFirstItem(std::sync::Mutex<Option<bool>>);

impl crate::plugins::Plugin for FailsOnFirstItem {
    fn name(&self) -> &str {
        "stage-failure-first-batch-item"
    }
}

#[async_trait::async_trait]
impl crate::plugins::PostProcessor for FailsOnFirstItem {
    async fn process(
        &self,
        result: &mut crate::types::ExtractedDocument,
        _: &crate::core::config::ExtractionConfig,
    ) -> crate::Result<()> {
        if result.content.contains("stage failure item one") {
            return Err(XbergError::Other("provider down".to_string()));
        }
        if result.content.contains("stage failure item two") {
            *self.0.lock().unwrap() = Some(can_publish_outer_result());
        }
        Ok(())
    }

    fn processing_stage(&self) -> crate::plugins::ProcessingStage {
        crate::plugins::ProcessingStage::Late
    }
}

/// Runs the batch path of this build: concurrent with `tokio-runtime`, sequential without it.
#[test]
fn a_failed_item_does_not_mark_the_next_item_of_its_batch() {
    run_global_registry_child("a_failed_item_does_not_mark_the_next_item_of_its_batch_child");
}

#[tokio::test]
#[ignore = "run in an isolated subprocess by a_failed_item_does_not_mark_the_next_item_of_its_batch"]
async fn a_failed_item_does_not_mark_the_next_item_of_its_batch_child() {
    use crate::core::config::{ExtractInput, ExtractionConfig};

    if !in_global_registry_child() {
        return;
    }
    let processor = Arc::new(FailsOnFirstItem(std::sync::Mutex::default()));
    crate::plugins::register_post_processor(processor.clone()).unwrap();
    let inputs = ["stage failure item one", "stage failure item two"]
        .map(|text| ExtractInput::from_bytes(text.as_bytes().to_vec(), "text/plain", None))
        .to_vec();
    let config = ExtractionConfig {
        use_cache: false,
        max_concurrent_extractions: Some(1),
        ..Default::default()
    };
    let batch = crate::engine::Engine::builder()
        .build()
        .extract_batch(inputs, &config, &Default::default())
        .await;
    crate::plugins::unregister_post_processor("stage-failure-first-batch-item").unwrap();

    let results = batch.unwrap().results;
    assert_eq!(results.len(), 2);
    assert!(
        results[0]
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains("provider down")),
        "{:?}",
        results[0].processing_warnings
    );
    assert_eq!(*processor.0.lock().unwrap(), Some(true));
}
