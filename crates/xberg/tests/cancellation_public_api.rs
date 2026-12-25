use xberg::cancellation::{CancellationToken, ExtractOptions};
#[cfg(feature = "tokio-runtime")]
use xberg::{ExtractInput, ExtractionConfig, XbergError, extract_batch_with_options, extract_with_options};

#[test]
fn rust_callers_can_request_and_observe_cooperative_cancellation() {
    let caller_token = CancellationToken::new();
    let options = ExtractOptions::new().with_cancel(caller_token.clone());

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
        options
            .cancel
            .as_ref()
            .expect("the options should retain their token")
            .is_cancelled(),
        "the token stored in ExtractOptions must share the same cancellation state"
    );
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn pre_cancelled_extraction_returns_cancelled_error() {
    let token = CancellationToken::new();
    token.cancel();
    let options = ExtractOptions::new().with_cancel(token);
    let config = ExtractionConfig {
        extraction_timeout_secs: 0,
        ..Default::default()
    };

    let input = ExtractInput::from_bytes(b"cancel me".to_vec(), "text/plain", None);
    let result = extract_with_options(input, &config, &options).await;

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
    let options = ExtractOptions::new().with_cancel(token);
    let config = ExtractionConfig {
        extraction_timeout_secs: 0,
        ..Default::default()
    };
    let inputs = vec![ExtractInput::from_bytes(b"cancel me".to_vec(), "text/plain", None)];

    let result = extract_batch_with_options(inputs, &config, &options).await;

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
    use xberg::{ExtractInput, ExtractionConfig, XbergError};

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

    fn assert_cancelled<T: std::fmt::Debug>(entry_point: &str, result: xberg::Result<T>) {
        assert!(
            matches!(result, Err(XbergError::Cancelled)),
            "{entry_point}: expected Cancelled, got {result:?}"
        );
    }

    /// One test per entry point, so a dropped token names the call that dropped it.
    macro_rules! entry_point {
        ($name:ident, |$engine:ident, $config:ident, $options:ident| $call:expr) => {
            #[tokio::test]
            async fn $name() {
                let $engine = &Engine::new_default();
                let $config = &ExtractionConfig::default();
                let $options = &cancelled();
                assert_cancelled(stringify!($name), $call.await);
            }
        };
    }

    entry_point!(extract_with_options, |_e, c, o| xberg::extract_with_options(
        input(),
        c,
        o
    ));
    entry_point!(
        extract_batch_with_options,
        |_e, c, o| xberg::extract_batch_with_options(vec![input()], c, o)
    );
    entry_point!(extract_batch_json_with_options, |_e, c, o| {
        let json = r#"[{"kind":"bytes","bytes":[97],"mime_type":"text/plain"}]"#;
        xberg::extract_batch_json_with_options(json, c, o)
    });
    #[cfg(not(target_arch = "wasm32"))]
    entry_point!(extract_batch_streaming, |_e, c, o| {
        xberg::core::extract::extract_batch_streaming(vec![input()], c, |_| {}, o)
    });
    #[cfg(not(target_arch = "wasm32"))]
    entry_point!(engine_extract_batch_streaming, |e, c, o| {
        e.extract_batch_streaming(vec![input()], c, |_| {}, o)
    });
    entry_point!(engine_extract_with_options, |e, c, o| e.extract_with_options(
        input(),
        c,
        o
    ));
    entry_point!(engine_extract_batch_with_options, |e, c, o| e
        .extract_batch_with_options(vec![input()], c, o));

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    fn pdf() -> ExtractInput {
        ExtractInput::from_bytes(b"%PDF-1.7".to_vec(), "application/pdf", None)
    }

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    entry_point!(extract_with_layout_pages_with_options, |_e, c, o| {
        xberg::extract_with_layout_pages_with_options(pdf(), c, vec![1], o)
    });
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    entry_point!(engine_extract_with_layout_pages_with_options, |e, c, o| {
        e.extract_with_layout_pages_with_options(pdf(), c, vec![1], o)
    });
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    entry_point!(engine_extract_with_layout_region_text, |e, c, o| {
        e.extract_with_layout_region_text(pdf(), c, vec![1], o)
    });

    #[cfg(feature = "redaction")]
    entry_point!(extract_with_external_redaction_with_options, |_e, c, o| {
        xberg::extract_with_external_redaction_with_options(input(), c, "[]", None, None, o)
    });
    #[cfg(feature = "redaction")]
    entry_point!(engine_extract_with_external_redaction_with_options, |e, c, o| {
        e.extract_with_external_redaction_with_options(
            input(),
            c,
            Vec::new(),
            xberg::RedactionOffsetEncoding::UnicodeCodePoints,
            None,
            o,
        )
    });
    #[cfg(feature = "pdf")]
    entry_point!(split_and_extract_with_options, |_e, _c, o| {
        async {
            let split = xberg::SplitConfig::default();
            xberg::split_and_extract_with_options(b"%PDF-1.7", &split, o).await
        }
    });
}
