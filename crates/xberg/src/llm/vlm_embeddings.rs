//! Provider-hosted embeddings via liter-llm.
//!
//! Generates text embeddings using cloud-hosted models (e.g., OpenAI
//! `text-embedding-3-small`, Cohere `embed-english-v3.0`) through the
//! liter-llm client.  This is an alternative to local ONNX-based embeddings
//! and is useful when a provider-hosted model is preferred or when ONNX
//! Runtime is not available.

// ~keep Module is already gated on `liter-llm` by `llm/mod.rs`. `tokio-runtime` and
// ~keep `not(wasm32)` match `embed_texts`'s Llm dispatch arm, this module's only
// ~keep caller: that arm drives `tokio::runtime::Handle`/`block_in_place`/
// ~keep `global_runtime` directly, and `liter-llm`'s own feature definition does not
// ~keep imply `tokio-runtime` (unlike `embeddings`, which always does) — so a
// ~keep `static-embeddings + liter-llm` build without `tokio-runtime` must not
// ~keep compile this module in, or it goes dead-code (the caller falls back to the
// ~keep MissingDependency arm instead). wasm32 has no LLM-hosted embedding transport
// ~keep wired up yet (see the wasm-llm notes at each call site).
#[cfg(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings"),
    not(target_arch = "wasm32")
))]
use crate::engine::seams::EmbedRequest;

#[cfg(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings"),
    not(target_arch = "wasm32")
))]
use crate::core::config::LlmConfig;

/// Generate embeddings using a provider-hosted model via liter-llm.
///
/// Sends the input texts to a remote embedding model, `batch_size` texts per request, and returns
/// one embedding vector per input text, in the same order as the input.
///
/// # Arguments
///
/// * `texts` - Slice of strings to embed (must all be non-empty)
/// * `config` - LLM provider/model configuration
/// * `normalize` - Whether to L2-normalize the resulting vectors
/// * `dimensions` - Vector size asked of the provider; a longer reply is left to the caller to cut
/// * `batch_size` - Texts per request; zero takes the embedding default
/// * `usages` - Receives the usage of each answered request as it arrives, so it is kept when a
///   later request fails
///
/// # Returns
///
/// `Vec<Vec<f32>>` with one embedding per input text.
///
/// # Errors
///
/// - `XbergError::Embedding` if an API call fails or returns unexpected data
/// - `XbergError::MissingDependency` if the default client cannot be created
///
/// `failure_kind()` on the error is `Transport`, `RateLimited`, `Rejected` or `Timeout` for a
/// failed request and `Decode` for an unusable response.
#[cfg(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings"),
    not(target_arch = "wasm32")
))]
pub(crate) async fn embed_via_llm<T: AsRef<str>>(
    texts: &[T],
    config: &LlmConfig,
    normalize: bool,
    dimensions: Option<usize>,
    batch_size: usize,
    usages: &mut Vec<crate::types::LlmUsage>,
) -> crate::Result<Vec<Vec<f32>>> {
    let mut embeddings = Vec::with_capacity(texts.len());
    for window in texts.chunks(crate::embeddings::effective_batch_size(batch_size)) {
        embeddings.extend(embed_request(window, config, dimensions, usages).await?);
    }

    if normalize {
        for embedding in &mut embeddings {
            normalize_l2(embedding);
        }
    }

    Ok(embeddings)
}

/// One embedding request, its vectors in the order of `texts`.
#[cfg(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings"),
    not(target_arch = "wasm32")
))]
async fn embed_request<T: AsRef<str>>(
    texts: &[T],
    config: &LlmConfig,
    dimensions: Option<usize>,
    usages: &mut Vec<crate::types::LlmUsage>,
) -> crate::Result<Vec<Vec<f32>>> {
    let inputs: Vec<String> = texts.iter().map(|t| t.as_ref().to_string()).collect();
    let mut request = EmbedRequest::new(inputs, "embeddings");
    request.dimensions = dimensions;

    let (response, usage) = super::transport::embed(config, request).await.map_err(|error| {
        super::transport::rewrap_provider_error(error, |message, cause| {
            crate::XbergError::embedding_with_source(
                format!("LLM embedding request failed (model={}): {message}", config.model),
                cause,
            )
        })
    })?;
    usages.extend(usage);

    let mut data = response.embeddings;
    data.sort_by_key(|(index, _)| *index);

    let sorted_indices: Vec<u32> = data.iter().map(|(index, _)| *index).collect();
    validate_contiguous_indices(&sorted_indices, texts.len(), &config.model)?;

    Ok(data.into_iter().map(|(_, embedding)| embedding).collect())
}

/// Verify that a sorted list of provider-returned embedding indices exactly covers
/// `0..expected_len` with no gaps, duplicates, or out-of-range entries.
///
/// The response is re-sorted by `index` and then mapped positionally
/// onto the input texts. A provider that omits an object or numbers the response
/// with a gap would otherwise shift every embedding after the gap by one
/// position, silently attaching the wrong vector to the wrong text. This check
/// makes that failure explicit instead of letting it through as `Ok`.
///
/// # Errors
///
/// - `XbergError::Embedding` if `sorted_indices.len() != expected_len`, or if any
///   `sorted_indices[i] != i` (indicating a gap, a duplicate, or an out-of-range index).
#[cfg(any(
    all(
        feature = "tokio-runtime",
        any(feature = "embeddings", feature = "static-embeddings"),
        not(target_arch = "wasm32")
    ),
    test
))]
fn validate_contiguous_indices(sorted_indices: &[u32], expected_len: usize, model: &str) -> crate::Result<()> {
    let is_contiguous = sorted_indices.len() == expected_len
        && sorted_indices
            .iter()
            .enumerate()
            .all(|(position, &index)| position as u64 == u64::from(index));

    if is_contiguous {
        return Ok(());
    }

    let message = format!(
        "LLM embedding response incomplete or non-contiguous (model={model}): expected indices 0..{expected_len} \
         (one per input text), got {got} objects with indices {sorted_indices:?}",
        got = sorted_indices.len(),
    );
    let cause = crate::error::ClassifiedFailure::new(crate::error::FailureKind::Decode, message.clone(), None);
    Err(crate::XbergError::embedding_with_source(message, cause))
}

/// L2-normalize an embedding vector in-place.
#[cfg(any(
    all(
        feature = "tokio-runtime",
        any(feature = "embeddings", feature = "static-embeddings"),
        not(target_arch = "wasm32")
    ),
    test
))]
fn normalize_l2(embedding: &mut [f32]) {
    let magnitude: f32 = embedding.iter().map(|x| x * x).sum::<f32>().sqrt();
    if magnitude > f32::EPSILON {
        let inv_mag = 1.0 / magnitude;
        embedding.iter_mut().for_each(|x| *x *= inv_mag);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_l2_unit_vector() {
        let mut v = vec![1.0f32, 0.0, 0.0];
        normalize_l2(&mut v);
        assert!((v[0] - 1.0).abs() < f32::EPSILON);
        assert!((v[1]).abs() < f32::EPSILON);
    }

    #[test]
    fn test_normalize_l2_arbitrary_vector() {
        let mut v = vec![3.0f32, 4.0];
        normalize_l2(&mut v);
        let magnitude: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((magnitude - 1.0).abs() < 1e-6);
    }

    #[test]
    fn test_normalize_l2_zero_vector() {
        let mut v = vec![0.0f32, 0.0, 0.0];
        normalize_l2(&mut v);
        assert!(v.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn should_accept_complete_contiguous_indices() {
        let sorted_indices = vec![0u32, 1, 2, 3];
        let result = validate_contiguous_indices(&sorted_indices, 4, "test-model");
        assert!(result.is_ok());
    }

    #[test]
    fn should_reject_short_index_set_missing_last_entry() {
        let sorted_indices = vec![0u32, 1, 2];
        let result = validate_contiguous_indices(&sorted_indices, 4, "test-model");
        let err = result.expect_err("short index set must be rejected");
        let message = err.to_string();
        assert!(message.contains("test-model"), "error should name the model: {message}");
        assert!(
            message.contains("0..4"),
            "error should state the expected range: {message}"
        );
    }

    #[test]
    fn should_reject_index_set_with_gap() {
        let sorted_indices = vec![0u32, 1, 3];
        let result = validate_contiguous_indices(&sorted_indices, 4, "test-model");
        assert!(result.is_err(), "a gap in indices must be rejected");
    }

    #[test]
    fn should_reject_index_set_with_duplicate() {
        let sorted_indices = vec![0u32, 1, 1, 2];
        let result = validate_contiguous_indices(&sorted_indices, 4, "test-model");
        assert!(result.is_err(), "a duplicate index must be rejected");
    }

    /// Confirms that a base64-encoded provider response (the shape requested by
    /// `encoding_format: Some(EmbeddingFormat::Base64)` in `LiterLlmClient::embed`) decodes
    /// through `liter_llm::EmbeddingObject` to the exact same floats as an equivalent
    /// JSON float array response. This is the deserialization path
    /// `LiterLlmClient::embed` relies on; if the request built the wrong
    /// `encoding_format` variant (or a provider only understands one shape), this
    /// test would not itself catch a request-side regression, but it pins the
    /// contract that both response shapes must keep producing bit-identical vectors.
    #[test]
    fn base64_embedding_response_matches_float_response_bit_exact() {
        use base64::Engine as _;

        let floats: [f32; 5] = [1.0, -2.5, 12.375, 0.0, f32::MIN_POSITIVE];

        let mut bytes = Vec::with_capacity(floats.len() * 4);
        for value in floats {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);

        let base64_body = format!(r#"{{"object":"embedding","index":0,"embedding":{encoded:?}}}"#);
        let float_body = format!(
            r#"{{"object":"embedding","index":0,"embedding":{floats}}}"#,
            floats = serde_json::to_string(&floats.to_vec()).expect("serialize float array")
        );

        let base64_object: liter_llm::EmbeddingObject =
            serde_json::from_str(&base64_body).expect("base64 embedding response should deserialize");
        let float_object: liter_llm::EmbeddingObject =
            serde_json::from_str(&float_body).expect("float array embedding response should deserialize");

        assert_eq!(
            base64_object.embedding, floats,
            "base64-decoded floats must match the source bit-exactly"
        );
        assert_eq!(
            base64_object.embedding, float_object.embedding,
            "base64 and float-array response shapes must decode to identical vectors"
        );
    }
}

#[cfg(all(
    test,
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings"),
    not(target_arch = "wasm32")
))]
mod request_tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn should_forward_embedding_extra_body_only_when_configured() {
        for extra_body in [None, Some(json!({"input_type": "search_document"}))] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/embeddings"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "object": "list", "model": "text-embedding-3-small",
                    "data": [{"object": "embedding", "index": 0, "embedding": [1.0, 0.0]}],
                    "usage": {"prompt_tokens": 2, "total_tokens": 2}
                })))
                .expect(1)
                .mount(&server)
                .await;
            let config = LlmConfig {
                model: "openai/text-embedding-3-small".to_owned(),
                api_key: Some("test-key".to_owned()),
                base_url: Some(server.uri()),
                load_env: Some(false),
                max_retries: Some(0),
                extra_body: extra_body.clone(),
                ..Default::default()
            };
            let vectors = embed_via_llm(&["document"], &config, false, None, 0, &mut Vec::new())
                .await
                .expect("embedding succeeds");
            assert_eq!(vectors, vec![vec![1.0, 0.0]]);
            let requests = server.received_requests().await.expect("wire requests available");
            assert_eq!(requests.len(), 1);
            let body: serde_json::Value = requests[0].body_json().expect("JSON request");
            assert_eq!(
                body.get("input_type"),
                extra_body.as_ref().and_then(|value| value.get("input_type"))
            );
            assert!(
                body.get("extra_body").is_none(),
                "extra body must merge into the wire object"
            );
        }
    }

    #[tokio::test]
    async fn should_ask_the_provider_for_the_configured_dimensions() {
        for (dimensions, expected) in [(None, None), (Some(2), Some(json!(2)))] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/embeddings"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "object": "list", "model": "text-embedding-3-small",
                    "data": [{"object": "embedding", "index": 0, "embedding": [1.0, 0.0]}],
                    "usage": {"prompt_tokens": 2, "total_tokens": 2}
                })))
                .expect(1)
                .mount(&server)
                .await;
            let config = LlmConfig {
                model: "openai/text-embedding-3-small".to_owned(),
                api_key: Some("test-key".to_owned()),
                base_url: Some(server.uri()),
                load_env: Some(false),
                max_retries: Some(0),
                ..Default::default()
            };
            embed_via_llm(&["document"], &config, false, dimensions, 0, &mut Vec::new())
                .await
                .expect("embedding succeeds");
            let requests = server.received_requests().await.expect("wire requests available");
            let body: serde_json::Value = requests[0].body_json().expect("JSON request");
            assert_eq!(body.get("dimensions"), expected.as_ref());
        }
    }
}
