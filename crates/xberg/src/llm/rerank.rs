//! Provider-hosted reranking via liter-llm.
//!
//! Sends `(query, documents)` to a provider-hosted rerank endpoint (e.g.
//! Cohere `rerank-english-v3.0`, Jina, Voyage) and returns scored documents
//! through the engine's LLM client.

#[cfg(feature = "reranker")]
use crate::core::config::LlmConfig;
#[cfg(feature = "reranker")]
use crate::engine::seams::RerankRequest;
#[cfg(feature = "reranker")]
use crate::reranking::RerankedDocument;

/// Rerank documents using a provider-hosted model via liter-llm.
///
/// Returns results sorted by descending score with `top_k` truncation applied
/// if provided.
///
/// # Arguments
///
/// * `query` - The search query.
/// * `documents` - Document texts to rerank (must be non-empty).
/// * `config` - LLM provider/model configuration. The model ID must be a
///   rerank-capable model (e.g. `"cohere/rerank-english-v3.0"`).
/// * `top_k` - Optional truncation applied after sorting.
///
/// # Returns
///
/// `(results, usage)` where `results` is sorted descending by relevance score.
///
/// # Errors
///
/// - `XbergError::Reranking` if the API call fails or returns unexpected data.
/// - `XbergError::MissingDependency` if the default client cannot be created.
///
/// `failure_kind()` on the error is `Transport`, `RateLimited`, `Rejected` or `Timeout` for a
/// failed request and `Decode` for an unusable response.
#[cfg(feature = "reranker")]
pub(crate) async fn rerank_via_llm(
    query: &str,
    documents: &[String],
    config: &LlmConfig,
    top_k: Option<usize>,
) -> crate::Result<(Vec<RerankedDocument>, Option<crate::types::LlmUsage>)> {
    if documents.is_empty() {
        return Ok((Vec::new(), None));
    }

    let mut request = RerankRequest::new(query, documents.to_vec(), "reranking");
    request.top_n = top_k;

    let (response, usage) = super::transport::rerank(config, request).await.map_err(|error| {
        super::transport::rewrap_provider_error(error, |message, cause| {
            crate::XbergError::reranking_with_source(
                format!("LLM rerank request failed (model={}): {message}", config.model),
                cause,
            )
        })
    })?;

    let mut results_raw = response.scores;
    results_raw.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    if let Some(k) = top_k {
        results_raw.truncate(k);
    }

    let results: Vec<RerankedDocument> = results_raw
        .into_iter()
        .map(|(index, relevance)| {
            let index = index as usize;
            let doc_text = documents.get(index).cloned().ok_or_else(|| {
                let message = format!(
                    "LLM reranker returned out-of-range index {index} for a batch of {} documents \
                     (model={}). This is a provider bug.",
                    documents.len(),
                    config.model,
                );
                let cause =
                    crate::error::ClassifiedFailure::new(crate::error::FailureKind::Decode, message.clone(), None);
                crate::XbergError::reranking_with_source(message, cause)
            })?;
            Ok(RerankedDocument {
                index,
                score: relevance as f32,
                document: doc_text,
            })
        })
        .collect::<crate::Result<Vec<_>>>()?;

    Ok((results, usage))
}

/// Extract usage metadata from a rerank response.
///
/// liter-llm's `RerankResponse` stores usage in `meta` as an opaque JSON value.
/// We attempt a best-effort parse; failures produce `None` rather than an error.
#[cfg(feature = "reranker")]
pub(crate) fn extract_rerank_usage(
    response: &liter_llm::RerankResponse,
    model: &str,
) -> Option<crate::types::LlmUsage> {
    let (input_tokens, total_tokens) = response
        .meta
        .as_ref()
        .and_then(|meta| {
            let billed = meta.get("billed_units").or_else(|| meta.get("usage"))?;
            let input = billed.get("input_tokens").and_then(|v| v.as_u64());
            let total = billed.get("total_tokens").and_then(|v| v.as_u64());
            Some((input, total))
        })
        .unwrap_or((None, None));

    Some(crate::types::LlmUsage {
        model: model.to_string(),
        source: "reranking".to_string(),
        input_tokens,
        output_tokens: None,
        total_tokens,
        estimated_cost: None,
        finish_reason: None,
    })
}

#[cfg(all(test, feature = "reranker"))]
mod tests {
    use super::*;

    #[test]
    fn extract_rerank_usage_with_no_meta_returns_some_with_nones() {
        let response = liter_llm::RerankResponse {
            id: None,
            results: vec![],
            meta: None,
        };
        let usage = extract_rerank_usage(&response, "cohere/rerank-english-v3.0");
        assert!(usage.is_some());
        let u = usage.unwrap();
        assert_eq!(u.model, "cohere/rerank-english-v3.0");
        assert_eq!(u.source, "reranking");
        assert!(u.input_tokens.is_none());
    }

    #[test]
    fn extract_rerank_usage_with_cohere_meta() {
        let meta = serde_json::json!({
            "billed_units": { "input_tokens": 42, "total_tokens": 42 }
        });
        let response = liter_llm::RerankResponse {
            id: None,
            results: vec![],
            meta: Some(meta),
        };
        let usage = extract_rerank_usage(&response, "cohere/rerank-v3.0");
        let u = usage.unwrap();
        assert_eq!(u.input_tokens, Some(42_u64));
        assert_eq!(u.total_tokens, Some(42_u64));
    }

    #[tokio::test]
    async fn rerank_async_uses_the_operation_client() {
        use crate::core::config::{RerankerConfig, RerankerModelType};
        use crate::llm::transport::scoped;
        use crate::llm::transport::test_client::{RecordingClient, provider};

        let client = RecordingClient::new("unused");
        let (_server, llm) = provider("unused", 0).await;
        let config = RerankerConfig {
            model: RerankerModelType::Llm { llm: Box::new(llm) },
            ..Default::default()
        };
        let call = crate::reranking::rerank_async("query".to_owned(), vec!["document".to_owned()], &config);

        let results = scoped(client.slot(), call).await.expect("rerank succeeds");

        assert!(results.is_empty(), "the client returns no scores");
        assert_eq!(client.sources(), ["reranking"]);
    }

    #[tokio::test]
    async fn should_forward_rerank_extra_body_only_when_configured() {
        use serde_json::json;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        for extra_body in [None, Some(json!({"max_tokens_per_doc": 123}))] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/rerank"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "id": "rerank-test", "results": [{"index": 0, "relevance_score": 0.75}]
                })))
                .expect(1)
                .mount(&server)
                .await;
            let config = LlmConfig {
                model: "cohere/rerank-english-v3.0".to_owned(),
                api_key: Some("test-key".to_owned()),
                base_url: Some(server.uri()),
                load_env: Some(false),
                max_retries: Some(0),
                extra_body: extra_body.clone(),
                ..Default::default()
            };
            let (results, _) = rerank_via_llm("query", &["document".to_owned()], &config, Some(1))
                .await
                .expect("rerank succeeds");
            assert_eq!(results.len(), 1);
            assert_eq!((results[0].index, results[0].score), (0, 0.75));
            assert_eq!(results[0].document, "document");
            let requests = server.received_requests().await.expect("wire requests available");
            assert_eq!(requests.len(), 1);
            let body: serde_json::Value = requests[0].body_json().expect("JSON request");
            assert_eq!(
                body.get("max_tokens_per_doc"),
                extra_body.as_ref().and_then(|value| value.get("max_tokens_per_doc"))
            );
            assert!(
                body.get("extra_body").is_none(),
                "extra body must merge into the wire object"
            );
        }
    }
}
