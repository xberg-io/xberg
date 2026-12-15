#![allow(deprecated)] // some cases cover the deprecated `ExtractionConfig::cancel_token`

use xberg::ExtractionConfig;
use xberg::cancellation::CancellationToken;
#[cfg(feature = "tokio-runtime")]
use xberg::{ExtractInput, XbergError, extract, extract_batch};

#[test]
fn rust_callers_can_request_and_observe_cooperative_cancellation() {
    let caller_token = CancellationToken::new();
    let extraction_token = caller_token.clone();

    let config = ExtractionConfig {
        cancel_token: Some(extraction_token),
        ..Default::default()
    };

    assert!(
        !caller_token.is_cancelled(),
        "a newly created token must not contain a cancellation request"
    );

    caller_token.cancel();

    assert!(
        caller_token.is_cancelled(),
        "the caller's token must observe its cancellation request"
    );
    assert!(
        config
            .cancel_token
            .as_ref()
            .expect("the extraction config should retain its token")
            .is_cancelled(),
        "the token stored in ExtractionConfig must share the same cancellation state"
    );
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn pre_cancelled_extraction_returns_cancelled_error() {
    let token = CancellationToken::new();
    token.cancel();
    let config = ExtractionConfig {
        cancel_token: Some(token),
        extraction_timeout_secs: None,
        ..Default::default()
    };

    let input = ExtractInput::from_bytes(b"cancel me".to_vec(), "text/plain", None);
    let result = extract(input, &config).await;

    assert!(
        matches!(result, Err(XbergError::Cancelled)),
        "a pre-cancelled extraction must return XbergError::Cancelled, got {result:?}"
    );
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn pre_cancelled_batch_returns_cancelled_error() {
    let token = CancellationToken::new();
    token.cancel();
    let config = ExtractionConfig {
        cancel_token: Some(token),
        extraction_timeout_secs: None,
        ..Default::default()
    };
    let inputs = vec![ExtractInput::from_bytes(b"cancel me".to_vec(), "text/plain", None)];

    let result = extract_batch(inputs, &config).await;

    assert!(
        matches!(result, Err(XbergError::Cancelled)),
        "a pre-cancelled batch must return XbergError::Cancelled, got {result:?}"
    );
}

/// Every entry point that takes `ExtractOptions`, or a request that carries a token, stops on a
/// cancelled one. The configuration holds no token, so an entry point that drops the options succeeds.
#[cfg(feature = "tokio-runtime")]
mod per_call {
    use xberg::cancellation::{CancellationToken, ExtractOptions};
    use xberg::engine::Engine;
    use xberg::{ExtractInput, ExtractInputWithOptions, ExtractionConfig, XbergError};

    fn cancelled_token() -> CancellationToken {
        let token = CancellationToken::new();
        token.cancel();
        token
    }

    fn cancelled() -> ExtractOptions {
        ExtractOptions::new().with_cancel(cancelled_token())
    }

    fn input() -> ExtractInput {
        ExtractInput::from_bytes(b"cancel me".to_vec(), "text/plain", None)
    }

    fn with_input_options() -> ExtractInputWithOptions {
        ExtractInputWithOptions::new(input())
    }

    fn assert_cancelled<T: std::fmt::Debug>(entry_point: &str, result: xberg::Result<T>) {
        assert!(
            matches!(result, Err(XbergError::Cancelled)),
            "{entry_point}: expected Cancelled, got {result:?}"
        );
    }

    #[tokio::test]
    async fn root_functions() {
        let config = ExtractionConfig::default();
        let options = cancelled();

        assert_cancelled(
            "extract_with_options",
            xberg::extract_with_options(input(), &config, &options).await,
        );
        assert_cancelled(
            "extract_batch_with_options",
            xberg::extract_batch_with_options(vec![input()], &config, &options).await,
        );
        assert_cancelled(
            "extract_with_input_options_and_call_options",
            xberg::extract_with_input_options_and_call_options(with_input_options(), &config, &options).await,
        );
        assert_cancelled(
            "extract_batch_with_input_options_and_call_options",
            xberg::extract_batch_with_input_options_and_call_options(vec![with_input_options()], &config, &options)
                .await,
        );
        let json = r#"[{"input":{"kind":"bytes","bytes":[97],"mime_type":"text/plain"}}]"#;
        assert_cancelled(
            "extract_batch_with_input_options_json_and_call_options",
            xberg::extract_batch_with_input_options_json_and_call_options(json, &config, &options).await,
        );
    }

    #[tokio::test]
    async fn engine_methods() {
        let engine = Engine::new_default();
        let config = ExtractionConfig::default();
        let options = cancelled();

        assert_cancelled(
            "Engine::extract_with_options",
            engine.extract_with_options(input(), &config, &options).await,
        );
        assert_cancelled(
            "Engine::extract_batch_with_options",
            engine
                .extract_batch_with_options(vec![input()], &config, &options)
                .await,
        );
        assert_cancelled(
            "Engine::extract_batch_with_input_options_and_call_options",
            engine
                .extract_batch_with_input_options_and_call_options(vec![with_input_options()], &config, &options)
                .await,
        );
    }

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    #[tokio::test]
    async fn layout_page_entry_points() {
        let config = ExtractionConfig::default();
        let options = cancelled();
        let pdf = || ExtractInput::from_bytes(b"%PDF-1.7".to_vec(), "application/pdf", None);
        let engine = Engine::new_default();

        assert_cancelled(
            "extract_with_layout_pages_and_call_options",
            xberg::extract_with_layout_pages_and_call_options(pdf(), &config, vec![1], &options).await,
        );
        assert_cancelled(
            "Engine::extract_with_layout_pages_and_call_options",
            engine
                .extract_with_layout_pages_and_call_options(pdf(), &config, vec![1], &options)
                .await,
        );
        assert_cancelled(
            "Engine::extract_with_layout_region_text_and_call_options",
            engine
                .extract_with_layout_region_text_and_call_options(pdf(), &config, vec![1], &options)
                .await,
        );
    }

    #[cfg(feature = "redaction")]
    #[tokio::test]
    async fn external_redaction_entry_points() {
        let config = ExtractionConfig::default();
        let options = cancelled();

        assert_cancelled(
            "extract_with_external_redaction_and_call_options",
            xberg::extract_with_external_redaction_and_call_options(input(), &config, "[]", None, None, &options).await,
        );
        assert_cancelled(
            "Engine::extract_with_external_redaction_and_call_options",
            Engine::new_default()
                .extract_with_external_redaction_and_call_options(
                    input(),
                    &config,
                    Vec::new(),
                    xberg::RedactionOffsetEncoding::UnicodeCodePoints,
                    None,
                    &options,
                )
                .await,
        );
    }

    #[cfg(feature = "pdf")]
    #[tokio::test]
    async fn split_and_extract() {
        let result = xberg::split_and_extract_with_options(b"%PDF-1.7", &Default::default(), &cancelled()).await;

        assert_cancelled("split_and_extract_with_options", result);
    }
}
