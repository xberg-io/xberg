use crate::core::config::{ExtractionConfig, PostProcessorConfig};
use crate::plugins::{Plugin, PostProcessor, ProcessingStage, register_post_processor, unregister_post_processor};
use crate::types::ExtractedDocument;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use web_time::Instant;

const LIMIT_SECS: u64 = 1;
const FAILSAFE: Duration = Duration::from_secs(4);
const HANG_GUARD: Duration = Duration::from_secs(30);
// Above HANG_GUARD, so a late return that completes still fails on the child's own assertion. ~keep
const CHILD_GUARD: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const WAIT: &str = "entry-deadline-wait";
const SKIPPED: &str = "entry-deadline-skipped";

struct DeadlineProcessor {
    name: &'static str,
    stage: ProcessingStage,
    observed_deadline: Arc<AtomicBool>,
}

impl Plugin for DeadlineProcessor {
    fn name(&self) -> &str {
        self.name
    }
}

#[async_trait::async_trait]
impl PostProcessor for DeadlineProcessor {
    fn processing_stage(&self) -> ProcessingStage {
        self.stage
    }

    async fn process(&self, result: &mut ExtractedDocument, config: &ExtractionConfig) -> crate::Result<()> {
        if self.name == SKIPPED {
            result.content.push_str(SKIPPED);
            return Ok(());
        }

        let token = config
            .runtime
            .cancel_token
            .as_ref()
            .expect("timed extraction provides a token");
        let started = Instant::now();
        // The outer Tokio timeout cannot poll while this processor is in flight. ~keep
        while !token.time_limit_reached() && started.elapsed() < FAILSAFE {
            // ast-grep-ignore: blocking-call-in-async-fn
            std::thread::sleep(POLL_INTERVAL);
        }
        assert!(token.time_limit_reached(), "entry point never armed the deadline");
        assert!(!token.stop_requested(), "the deadline must fire before timeout grace");
        assert!(
            !token.is_cancelled(),
            "the outer timeout must not have cancelled this processor"
        );
        self.observed_deadline.store(true, Ordering::Relaxed);
        Ok(())
    }
}

struct Registered(&'static str);

impl Registered {
    fn new(name: &'static str, stage: ProcessingStage, observed_deadline: &Arc<AtomicBool>) -> Self {
        register_post_processor(Arc::new(DeadlineProcessor {
            name,
            stage,
            observed_deadline: Arc::clone(observed_deadline),
        }))
        .unwrap();
        Self(name)
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        unregister_post_processor(self.0).expect("remove test processor");
    }
}

async fn assert_entry_point_deadline(file: bool) {
    let observed_deadline = Arc::new(AtomicBool::new(false));
    let _wait = Registered::new(WAIT, ProcessingStage::Early, &observed_deadline);
    let _skipped = Registered::new(SKIPPED, ProcessingStage::Late, &observed_deadline);
    let config = ExtractionConfig {
        extraction_timeout_secs: LIMIT_SECS,
        use_cache: false,
        postprocessor: Some(PostProcessorConfig {
            enabled_processors: Some(vec![WAIT.into(), SKIPPED.into()]),
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = "Deadline test content.";
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("deadline.txt");
    std::fs::write(&path, input).unwrap();

    let started = Instant::now();
    let result = if file {
        Box::pin(super::super::extract_file(&path, Some("text/plain"), &config)).await
    } else {
        Box::pin(super::super::extract_bytes(input.as_bytes(), "text/plain", &config)).await
    };
    let elapsed = started.elapsed();

    // `observed_deadline` proves the processor left on the deadline and not on FAILSAFE. It does not
    // bound finalization, so HANG_GUARD catches an entry point that stalls after the deadline; it is
    // far above any loaded-machine runtime and measures no speed.
    assert!(elapsed >= Duration::from_secs(LIMIT_SECS), "{elapsed:?}");
    assert!(
        elapsed < HANG_GUARD,
        "entry point returned {elapsed:?} after a {LIMIT_SECS}s limit"
    );
    assert!(
        observed_deadline.load(Ordering::Relaxed),
        "processor must observe the armed deadline before the outer timeout returns: {result:?}"
    );
    // Either extraction can yield during finalization after the processor observes the deadline.
    // With no active page loop, the outer timeout can then return an error. ~keep
    let result = match result {
        Err(crate::XbergError::Timeout { limit_ms, elapsed_ms }) => {
            assert_eq!(limit_ms, LIMIT_SECS * 1000);
            assert!(elapsed_ms >= limit_ms);
            return;
        }
        other => other.expect("deadline returns the available document"),
    };
    assert_eq!(result.content.trim(), input);
    assert!(
        result.processing_warnings.iter().any(|warning| {
            warning.source == "time_limit" && warning.message.contains(&format!("post-processors {SKIPPED}"))
        }),
        "{:?}",
        result.processing_warnings
    );
}

fn spawn_isolated_child(child_var: &str, qualified: &str) {
    // A child whose entry point blocks its runtime thread never reaches HANG_GUARD, so the parent
    // bounds the wait itself. Output goes to files so a full pipe cannot stall the child. ~keep
    let logs = tempfile::tempdir().unwrap();
    let (stdout_path, stderr_path) = (logs.path().join("stdout"), logs.path().join("stderr"));
    let mut child = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args(["--exact", qualified, "--nocapture"])
        .env(child_var, qualified)
        .env("RUST_MIN_STACK", "16777216")
        .stdout(std::fs::File::create(&stdout_path).unwrap())
        .stderr(std::fs::File::create(&stderr_path).unwrap())
        .spawn()
        .expect("run isolated deadline test");
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll isolated deadline test") {
            break status;
        }
        if started.elapsed() >= CHILD_GUARD {
            child.kill().expect("kill hung deadline test");
            child.wait().expect("reap hung deadline test");
            panic!("child test {qualified} did not exit within {CHILD_GUARD:?}");
        }
        std::thread::sleep(POLL_INTERVAL);
    };
    let stdout = std::fs::read_to_string(&stdout_path).unwrap();
    let stderr = std::fs::read_to_string(&stderr_path).unwrap();
    let expected = format!("test {qualified} ... ok");
    assert!(
        status.success()
            && stdout.lines().any(|line| line == "running 1 test")
            && stdout.lines().any(|line| line == expected),
        "expected exactly one successful child test ({qualified}): {stdout}\n{stderr}"
    );
}

fn run_isolated_deadline_case(name: &str, file: bool) {
    const CHILD: &str = "XBERG_DEADLINE_TEST_CHILD";
    let module = module_path!().split_once("::").expect("crate module prefix").1;
    let qualified = format!("{module}::{name}");
    if std::env::var(CHILD).as_deref() == Ok(qualified.as_str()) {
        // The paused Tokio clock keeps the outer timer from firing while work ahead of the processor
        // is on the blocking pool, however long it takes. The armed deadline runs on the real clock. ~keep
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(Box::pin(assert_entry_point_deadline(file)));
        return;
    }
    spawn_isolated_child(CHILD, &qualified);
}

#[test]
fn bytes_entry_point_arms_the_processor_deadline() {
    run_isolated_deadline_case("bytes_entry_point_arms_the_processor_deadline", false);
}

#[test]
fn file_entry_point_arms_the_processor_deadline() {
    run_isolated_deadline_case("file_entry_point_arms_the_processor_deadline", true);
}

const WAIT_HOLD: &str = "document-slot-timeout-hold";

struct HoldingProcessor {
    entered: Arc<AtomicBool>,
    release: Arc<AtomicBool>,
}

impl Plugin for HoldingProcessor {
    fn name(&self) -> &str {
        WAIT_HOLD
    }
}

#[async_trait::async_trait]
impl PostProcessor for HoldingProcessor {
    fn processing_stage(&self) -> ProcessingStage {
        ProcessingStage::Early
    }

    async fn process(&self, result: &mut ExtractedDocument, _config: &ExtractionConfig) -> crate::Result<()> {
        if !result.content.contains("hold-slot") {
            return Ok(());
        }
        self.entered.store(true, Ordering::SeqCst);
        while !self.release.load(Ordering::SeqCst) {
            tokio::time::sleep(POLL_INTERVAL).await;
        }
        Ok(())
    }

    fn should_process(&self, result: &ExtractedDocument, _config: &ExtractionConfig) -> bool {
        result.content.contains("hold-slot")
    }
}

enum SlotInput {
    Bytes(&'static str),
    File(std::path::PathBuf),
}

async fn extract_slot_input(
    input: SlotInput,
    config: &ExtractionConfig,
) -> Result<ExtractedDocument, crate::XbergError> {
    match input {
        SlotInput::Bytes(content) => {
            Box::pin(super::super::extract_bytes(content.as_bytes(), "text/plain", config)).await
        }
        SlotInput::File(path) => Box::pin(super::super::extract_file(&path, Some("text/plain"), config)).await,
    }
}

async fn assert_slot_wait_counts_toward_timeout(file: bool, entered: &Arc<AtomicBool>, release: &Arc<AtomicBool>) {
    crate::configure_runtime(&crate::core::config::ConcurrencyConfig {
        max_threads: Some(1),
        max_concurrent_ocr: None,
    })
    .expect("one document slot");
    let directory = tempfile::tempdir().unwrap();
    let path = |name: &str| directory.path().join(name);
    let hold = if file {
        std::fs::write(path("hold.txt"), "hold-slot").unwrap();
        SlotInput::File(path("hold.txt"))
    } else {
        SlotInput::Bytes("hold-slot")
    };
    let wait = if file {
        std::fs::write(path("wait.txt"), "wait-for-slot").unwrap();
        SlotInput::File(path("wait.txt"))
    } else {
        SlotInput::Bytes("wait-for-slot")
    };
    entered.store(false, Ordering::SeqCst);
    release.store(false, Ordering::SeqCst);
    let base = ExtractionConfig {
        use_cache: false,
        extraction_timeout_secs: 0,
        postprocessor: Some(PostProcessorConfig {
            enabled_processors: Some(vec![WAIT_HOLD.into()]),
            ..Default::default()
        }),
        ..Default::default()
    };

    let first_config = base.clone();
    let first = tokio::spawn(async move { extract_slot_input(hold, &first_config).await });
    tokio::time::timeout(Duration::from_secs(10), async {
        while !entered.load(Ordering::SeqCst) {
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    })
    .await
    .expect("the first extraction must enter its post-processor and hold the only document slot");

    let second_config = ExtractionConfig {
        extraction_timeout_secs: LIMIT_SECS,
        ..base
    };
    let started = Instant::now();
    let second = tokio::time::timeout(Duration::from_secs(5), extract_slot_input(wait, &second_config)).await;
    if second.is_err() {
        release.store(true, Ordering::SeqCst);
        let _ = first.await;
        panic!("the second extraction must time out while waiting for the document slot");
    }
    let second = second.unwrap();
    assert!(
        matches!(second, Err(crate::XbergError::Timeout { limit_ms, .. }) if limit_ms == LIMIT_SECS * 1000),
        "expected a timeout while queued for the document slot, got: {second:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "the queued extraction returned after {:?}",
        started.elapsed()
    );
    assert!(
        !release.load(Ordering::SeqCst),
        "the second extraction must time out while the first still holds the slot"
    );

    release.store(true, Ordering::SeqCst);
    first
        .await
        .expect("first extraction task must not panic")
        .expect("the held extraction returns its document");
}

#[test]
fn document_slot_wait_counts_toward_extraction_timeout() {
    const CHILD: &str = "XBERG_DOCUMENT_SLOT_WAIT_TEST_CHILD";
    let module = module_path!().split_once("::").expect("crate module prefix").1;
    let qualified = format!("{module}::document_slot_wait_counts_toward_extraction_timeout");
    if std::env::var(CHILD).as_deref() == Ok(qualified.as_str()) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let entered = Arc::new(AtomicBool::new(false));
            let release = Arc::new(AtomicBool::new(false));
            register_post_processor(Arc::new(HoldingProcessor {
                entered: Arc::clone(&entered),
                release: Arc::clone(&release),
            }))
            .unwrap();
            assert_slot_wait_counts_toward_timeout(false, &entered, &release).await;
            assert_slot_wait_counts_toward_timeout(true, &entered, &release).await;
        });
        return;
    }
    spawn_isolated_child(CHILD, &qualified);
}
