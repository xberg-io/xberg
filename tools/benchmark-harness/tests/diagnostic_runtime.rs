//! The diagnostic entry points size the process themselves. The pools are process-wide, so this
//! file holds one test.

use benchmark_harness::batch_diagnostic::{BatchDiagnosticConfig, BatchDiagnosticLane, run_batch_lane_diagnostic};
use xberg::ConcurrencyConfig;

fn threads(max_threads: usize) -> ConcurrencyConfig {
    ConcurrencyConfig {
        max_threads: Some(max_threads),
        max_concurrent_ocr: None,
    }
}

#[tokio::test]
async fn a_diagnostic_run_applies_its_thread_budget_to_the_process() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let input = dir.path().join("input.txt");
    std::fs::write(&input, "diagnostic runtime sizing").expect("write the input");
    let config = BatchDiagnosticConfig {
        inputs: vec![input],
        batch_size: 1,
        warmup_iterations: 0,
        iterations: 1,
        extraction_config_json: None,
        max_threads: Some(2),
        max_concurrent_extractions: None,
    };

    run_batch_lane_diagnostic(&config, BatchDiagnosticLane::Sequential)
        .await
        .expect("diagnostic run");

    let error = xberg::configure_runtime(&threads(3)).expect_err("the run already configured two threads");
    assert!(error.to_string().contains("max_threads=Some(2)"), "{error}");
    xberg::configure_runtime(&threads(2)).expect("a repeat of the applied value");
}
