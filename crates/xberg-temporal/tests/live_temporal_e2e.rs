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
    assert!(res_1.results[0].content.contains("Live Xberg Temporal E2E test document."));

    let status_1 = client
        .get_job_status(&wf_id_1, false)
        .await
        .expect("query workflow status");
    assert_eq!(status_1.state, "completed");
    assert!(status_1.result_s3_uri.is_some());

    // 2. Direct s3:// extraction of the same staged object -> should hit S3 cache!
    let (obj_ref, _) = client
        .store()
        .stage_input_bytes(payload)
        .await
        .expect("stage bytes");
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

    let batch_res = PipelineExecutor::extract_batch(&client, inputs, &ExtractionConfig::default())
        .await
        .expect("batch extraction should succeed");

    assert_eq!(batch_res.summary.results, 2);
    assert_eq!(batch_res.summary.errors, 0);
    assert!(batch_res.results[0].content.contains("Batch document alpha"));
    assert!(batch_res.results[1].content.contains("Batch document beta"));
}
