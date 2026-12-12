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

        let token = config.cancel_token.as_ref().expect("timed extraction provides a token");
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
        extraction_timeout_secs: Some(LIMIT_SECS),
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

fn run_isolated_deadline_case(name: &str, file: bool) {
    const CHILD: &str = "XBERG_DEADLINE_TEST_CHILD";
    let module = module_path!().split_once("::").expect("crate module prefix").1;
    let qualified = format!("{module}::{name}");
    if std::env::var(CHILD).as_deref() == Ok(qualified.as_str()) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(Box::pin(assert_entry_point_deadline(file)));
        return;
    }

    // A child whose entry point blocks its runtime thread never reaches HANG_GUARD, so the parent
    // bounds the wait itself. Output goes to files so a full pipe cannot stall the child. ~keep
    let logs = tempfile::tempdir().unwrap();
    let (stdout_path, stderr_path) = (logs.path().join("stdout"), logs.path().join("stderr"));
    let mut child = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args(["--exact", &qualified, "--nocapture"])
        .env(CHILD, &qualified)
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

#[test]
fn bytes_entry_point_arms_the_processor_deadline() {
    run_isolated_deadline_case("bytes_entry_point_arms_the_processor_deadline", false);
}

#[test]
fn file_entry_point_arms_the_processor_deadline() {
    run_isolated_deadline_case("file_entry_point_arms_the_processor_deadline", true);
}
