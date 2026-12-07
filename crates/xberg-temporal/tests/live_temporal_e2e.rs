//! Live end-to-end integration tests against a real Temporal server and S3/MinIO bucket.
//!
//! Run with:
//!   cargo test -p xberg-temporal --test live_temporal_e2e -- --ignored --nocapture
//!
//! Requires `TEMPORAL_ADDRESS`, `TEMPORAL_NAMESPACE`, `S3_ENDPOINT`, `S3_BUCKET`,
//! `S3_ACCESS_KEY_ID`, and `S3_SECRET_ACCESS_KEY` (via environment variables or `.env`),
//! plus at least one running worker (`xberg worker --queues all`).

use bytes::Bytes;
use xberg::ExtractionConfig;
use xberg::core::config::{ExtractInput, ExtractInputWithOptions};
use xberg::engine::seams::PipelineExecutor;
use xberg_temporal::{RuntimeConfig, XbergTemporalClient};

#[tokio::test]
#[ignore = "requires live Temporal cluster + S3/MinIO configured in env or .env"]
async fn live_raw_upload_and_s3_uri_extraction_with_cache_hit() {
    let cfg = RuntimeConfig::from_env().expect("RuntimeConfig::from_env must succeed");
    let client = XbergTemporalClient::connect(&cfg)
        .await
        .expect("connect to Temporal + S3/MinIO");

    let payload = Bytes::from_static(b"Live Xberg Temporal E2E test document.\nSecond line of content.");
    let config = ExtractionConfig::default();

    // 1. Raw bytes upload -> staged into S3 -> Temporal workflow -> result downloaded from S3.
    let (wf_id_1, res_1) = client
        .extract_bytes(
            payload.clone(),
            Some("hello.txt".to_string()),
            Some("text/plain".to_string()),
            config.clone(),
            None,
        )
        .await
        .expect("raw upload extraction should succeed");

    assert_eq!(res_1.results.len(), 1);
    assert!(
        res_1.results[0]
            .content
            .contains("Live Xberg Temporal E2E test document.")
    );

    let status_1 = client
        .get_job_status(&wf_id_1, false)
        .await
        .expect("query workflow status");
    assert_eq!(status_1.state, "completed");
    assert!(status_1.result_s3_uri.is_some());
    let handle = client
        .temporal_client()
        .get_workflow_handle::<xberg_temporal::DocumentExtractionWorkflow>(wf_id_1);
    let events = handle
        .fetch_history(temporalio_client::WorkflowFetchHistoryOptions::default())
        .into_events()
        .await
        .expect("read raw workflow history");
    use temporalio_common::protos::temporal::api::history::v1::history_event::Attributes;
    let Some(Attributes::WorkflowExecutionStartedEventAttributes(start)) = &events[0].attributes else {
        panic!("workflow history must start with the execution input");
    };
    let history_payload = &start.input.as_ref().expect("workflow input payloads").payloads[0];
    assert_eq!(history_payload.metadata["encoding"], b"binary/xberg-s3-reference-v1");

    // 2. Direct s3:// extraction of the same staged object -> should hit S3 cache!
    let (obj_ref, _) = client.store().stage_input_bytes(payload).await.expect("stage bytes");
    let (wf_id_2, res_2) = client
        .extract_from_s3(
            obj_ref.to_s3_uri(),
            Some("hello.txt".to_string()),
            Some("text/plain".to_string()),
            config,
            None,
        )
        .await
        .expect("s3:// extraction should succeed");

    assert_eq!(res_2.results[0].content, res_1.results[0].content);
    let status_2 = client
        .get_job_status(&wf_id_2, false)
        .await
        .expect("query cached workflow status");
    assert!(status_2.cache_hit, "second run should be served from S3 cache");
}

#[cfg(feature = "url-ingestion")]
#[tokio::test]
#[ignore = "requires live Temporal, S3/MinIO, and a worker on this host"]
async fn live_batch_supports_urls_in_input_order() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the URL fixture");
    let url = format!("http://{}/sample.html", listener.local_addr().unwrap());
    let fixture = tokio::spawn(async move {
        let page = "<html><body><main><p>A synthetic URL document from the live batch.</p></main></body></html>";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = [0; 4096];
            if stream.read(&mut request).await.is_ok() {
                let _ = stream.write_all(response.as_bytes()).await;
            }
        }
    });

    let client = XbergTemporalClient::connect_from_env()
        .await
        .expect("connect the live client");
    let mut config = ExtractionConfig::default();
    config.url.crawl.ssrf.deny_private = false;
    config.url.crawl.respect_robots_txt = false;
    config.extraction_timeout_secs = Some(45);
    let inputs = vec![
        ExtractInputWithOptions::new(ExtractInput::from_uri(url)),
        ExtractInputWithOptions::new(ExtractInput::from_bytes(
            b"A raw batch document".to_vec(),
            "text/plain",
            None,
        )),
    ];
    let id = PipelineExecutor::submit_async(&client, inputs, &config)
        .await
        .expect("submit mixed batch");
    let output = client.await_batch_output(&id).await.expect("await mixed batch");
    fixture.abort();
    assert_eq!(output.succeeded, 2, "{:?}", output.items);
    assert!(output.items[0].url_output.is_some());
    let result = client
        .get_job_status(&id, true)
        .await
        .expect("read batch status")
        .result
        .expect("mixed batch result");
    assert_eq!(result.summary.remote_urls, 1);
    assert!(result.results[0].content.contains("synthetic URL document"));
    assert!(result.results[1].content.contains("raw batch document"));
}

#[cfg(feature = "redaction")]
#[tokio::test]
#[ignore = "requires live Temporal, S3/MinIO, and a worker with redaction"]
async fn live_request_scoped_redaction_runs_on_the_worker() {
    let client = std::sync::Arc::new(
        XbergTemporalClient::connect_from_env()
            .await
            .expect("connect the live client"),
    );
    xberg::engine::seams::set_global_pipeline_executor(client);
    let operation = xberg::extract_with_external_redaction(
        ExtractInput::from_bytes(
            b"Contact Synthetic Reviewer for information.".to_vec(),
            "text/plain",
            None,
        ),
        &ExtractionConfig::default(),
        r#"[{"label":"PERSON","text":"Synthetic Reviewer"}]"#,
        None,
        None,
    )
    .await;
    xberg::engine::seams::clear_global_pipeline_executor();
    let result = operation.expect("request-scoped redaction activity should succeed");
    assert!(!result.results[0].content.contains("Synthetic Reviewer"));
    assert_eq!(result.results[0].redaction_report.as_ref().unwrap().total_redacted, 1);
}

#[tokio::test]
#[ignore = "requires live Temporal cluster + S3/MinIO configured in env or .env"]
async fn live_batch_extraction_via_pipeline_executor() {
    let cfg = RuntimeConfig::from_env().expect("RuntimeConfig::from_env must succeed");
    let client = XbergTemporalClient::connect(&cfg)
        .await
        .expect("connect to Temporal + S3/MinIO");

    let inputs = vec![
        ExtractInputWithOptions::new(ExtractInput::from_bytes(
            b"Batch document alpha".to_vec(),
            "text/plain",
            Some("alpha.txt".to_string()),
        )),
        ExtractInputWithOptions::new(ExtractInput::from_bytes(
            b"Batch document beta".to_vec(),
            "text/plain",
            Some("beta.txt".to_string()),
        )),
    ];

    let batch_res = PipelineExecutor::extract_batch(&client, inputs.clone(), &ExtractionConfig::default())
        .await
        .expect("batch extraction should succeed");

    assert_eq!(batch_res.summary.results, 2);
    assert_eq!(batch_res.summary.errors, 0);
    assert!(batch_res.results[0].content.contains("Batch document alpha"));
    assert!(batch_res.results[1].content.contains("Batch document beta"));

    let id = PipelineExecutor::submit_async(&client, inputs, &ExtractionConfig::default())
        .await
        .expect("submit a batch job");
    client
        .await_batch_output(&id)
        .await
        .expect("batch workflow to complete");
    let status = client
        .get_job_status(&id, true)
        .await
        .expect("read completed batch status");
    assert_eq!(status.state, "completed");
    assert!(status.result_s3_uri.is_some());
    let result = status.result.expect("the batch returns an aggregated result");
    assert_eq!(result.summary.results, 2);
    assert!(result.results[0].content.contains("Batch document alpha"));
}
