//! Warm-server execution tests against a fake Python server: readiness handshake, cold-start
//! separation from measured round trips, per-request timing, timeout kills, and teardown.

use crate::Error;
use crate::adapter::FrameworkAdapter;
use crate::types::{BatchCapability, BatchEntryPoint, BatchTimingScope, ErrorKind, OutputFormat, TimingRegime};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;

use super::super::SubprocessAdapter;

const FAKE_SERVER: &str = r#"
import json
import os
import sys
import time

mode = sys.argv[1]
pid_path = sys.argv[2]
open(pid_path, "w").write(str(os.getpid()))
if mode == "slow_ready":
    time.sleep(30)
print("READY", flush=True)
if mode == "no_read":
    time.sleep(5)
marker = pid_path + ".warm"
hang_marker = pid_path + ".hang"
first_request = True
for line in sys.stdin:
    request = json.loads(line)
    request_id = request.get("_request_id")
    if mode == "hang":
        time.sleep(60)
    if mode == "die_on_first" or (mode == "die_on_second" and not first_request):
        os._exit(3)
    if mode == "hang_once" and not os.path.exists(hang_marker):
        open(hang_marker, "w").write("1")
        time.sleep(60)
    if mode == "spawn_slow" and first_request:
        time.sleep(0.4)
    first_request = False
    if mode == "first_slow" and not os.path.exists(marker):
        open(marker, "w").write("1")
        time.sleep(0.4)
    paths = request.get("paths")
    if mode == "argv":
        reply = {"content": "argv:" + " ".join(sys.argv[3:]), "_extraction_time_ms": 1.0}
    elif paths is None:
        reply = {"content": "warm:" + request["path"], "_extraction_time_ms": 1.0}
    else:
        reply = {
            "results": [
                {"content": "warm:" + path, "_extraction_time_ms": 1.0} for path in paths
            ],
            "total_ms": 1.0,
            "per_file_ms": [None] * len(paths),
        }
    if mode == "stray":
        # A library write and a reply to a different request: neither may be taken as this answer.
        print("library noise on stdout", flush=True)
        print(json.dumps({"content": "stale", "_extraction_time_ms": 1.0, "_request_id": -1}), flush=True)
    if request_id is not None:
        reply["_request_id"] = request_id
    print(json.dumps(reply), flush=True)
"#;

struct Fixture {
    _dir: TempDir,
    script: PathBuf,
    pid_file: PathBuf,
    document: PathBuf,
}

fn fixture(mode: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake_server.py");
    std::fs::write(&script, FAKE_SERVER).unwrap();
    let pid_file = dir.path().join(format!("{mode}.pid"));
    let document = dir.path().join("doc.pdf");
    std::fs::write(&document, b"%PDF-1.4 fake").unwrap();
    Fixture {
        _dir: dir,
        script,
        pid_file,
        document,
    }
}

fn python() -> PathBuf {
    which::which("python3").expect("python3 is required")
}

fn server_args(script: &Path, pid_file: &Path, mode: &str) -> Vec<String> {
    vec![
        script.to_string_lossy().into_owned(),
        mode.to_string(),
        pid_file.to_string_lossy().into_owned(),
    ]
}

fn single_adapter(fixture: &Fixture, mode: &str) -> SubprocessAdapter {
    SubprocessAdapter::new("fake-server", python(), vec![], vec![], vec!["pdf".to_string()])
        .with_warm_server(server_args(&fixture.script, &fixture.pid_file, mode), None)
}

fn batch_adapter(fixture: &Fixture, batch_mode: &str) -> SubprocessAdapter {
    SubprocessAdapter::with_batch_capability(
        "docling-batch",
        python(),
        vec![],
        vec![],
        vec!["pdf".to_string()],
        BatchCapability {
            entry_point: BatchEntryPoint::DoclingServerBatch,
            timing_scope: BatchTimingScope::WarmSteadyState,
            per_item_timing: false,
        },
    )
    .with_warm_server(
        server_args(&fixture.script, &fixture.pid_file, "single"),
        Some(server_args(&fixture.script, &fixture.pid_file, batch_mode)),
    )
    .with_ocr_language_policy(crate::adapter::declared_ocr_language_policy("docling"))
}

fn argv_adapter(fixture: &Fixture, flags: &[&str]) -> SubprocessAdapter {
    let mut args = server_args(&fixture.script, &fixture.pid_file, "argv");
    args.extend(flags.iter().map(|flag| flag.to_string()));
    SubprocessAdapter::new("fake-server", python(), vec![], vec![], vec!["pdf".to_string()])
        .with_warm_server(args, None)
}

fn recorded_pid(path: &Path) -> u32 {
    std::fs::read_to_string(path)
        .expect("fake server should record its pid")
        .trim()
        .parse()
        .expect("pid file should hold a number")
}

fn is_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

async fn extract(adapter: &SubprocessAdapter, document: &Path, timeout: Duration) -> crate::types::BenchmarkResult {
    adapter
        .extract(document, timeout, false, None, OutputFormat::Markdown)
        .await
        .unwrap()
}

#[tokio::test]
async fn warm_server_waits_for_readiness_then_answers_requests() {
    let fixture = fixture("single");
    let adapter = single_adapter(&fixture, "single");

    let result = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;

    assert!(result.success, "{:?}", result.error_message);
    assert_eq!(
        result.extracted_text.as_deref(),
        Some(format!("warm:{}", fixture.document.display()).as_str())
    );
    assert_eq!(result.framework_capabilities.timing_regime, TimingRegime::WarmInProcess);
    assert!(is_alive(recorded_pid(&fixture.pid_file)));
    adapter.teardown().await.unwrap();
}

/// Negative control: the cold start (spawn through readiness plus the discarded warmup request)
/// is recorded on its own and never lands in a measured request's duration.
#[tokio::test]
async fn warm_server_cold_start_is_excluded_from_measured_round_trips() {
    let fixture = fixture("first_slow");
    let adapter = single_adapter(&fixture, "first_slow");

    let cold_start = adapter
        .warmup(&fixture.document, Duration::from_secs(10), OutputFormat::Markdown)
        .await
        .unwrap();
    let measured = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;

    assert!(
        cold_start >= Duration::from_millis(400),
        "warmup should include the 400ms model-load simulation, was {cold_start:?}"
    );
    assert!(
        measured.duration < Duration::from_millis(200),
        "measured round trip must not include the cold start, was {:?}",
        measured.duration
    );
    let recorded = adapter.recorded_cold_start_duration().await.unwrap();
    assert!(
        recorded >= Duration::from_millis(400),
        "recorded cold start was {recorded:?}"
    );
    assert!(
        measured.metrics.peak_memory_bytes > 0,
        "the child's RSS should be measured"
    );
    adapter.teardown().await.unwrap();
}

#[tokio::test]
async fn warm_server_times_each_request_round_trip_independently() {
    let fixture = fixture("single");
    let adapter = single_adapter(&fixture, "single");
    adapter
        .warmup(&fixture.document, Duration::from_secs(10), OutputFormat::Markdown)
        .await
        .unwrap();

    let first = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;
    let second = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;

    assert!(first.duration < Duration::from_millis(200), "{:?}", first.duration);
    assert!(second.duration < Duration::from_millis(200), "{:?}", second.duration);
    assert_eq!(first.extracted_text, second.extracted_text);
    adapter.teardown().await.unwrap();
}

#[tokio::test]
async fn warm_server_readiness_timeout_kills_the_child() {
    let fixture = fixture("slow_ready");
    let adapter = single_adapter(&fixture, "slow_ready").with_warm_server_startup_timeout(Duration::from_millis(250));

    let result = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;

    assert!(!result.success);
    assert_eq!(result.error_kind, ErrorKind::Timeout);
    assert!(result.error_message.unwrap_or_default().contains("READY"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !is_alive(recorded_pid(&fixture.pid_file)),
        "a server that never became ready must be killed"
    );
}

#[tokio::test]
async fn warm_server_request_timeout_kills_the_child() {
    let fixture = fixture("hang");
    let adapter = single_adapter(&fixture, "hang");

    let result = extract(&adapter, &fixture.document, Duration::from_millis(250)).await;

    assert!(!result.success);
    assert_eq!(result.error_kind, ErrorKind::Timeout);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !is_alive(recorded_pid(&fixture.pid_file)),
        "a server that hangs one request must be killed, not reused"
    );
}

/// A framework timeout is one row's accountable failure, not a poisoned lane: the next request
/// must get a fresh child (and its discarded warmup) instead of every later fixture becoming a
/// harness error.
#[tokio::test]
async fn warm_server_request_timeout_is_followed_by_a_fresh_warmed_child() {
    let fixture = fixture("hang_once");
    let adapter = single_adapter(&fixture, "hang_once");

    let timed_out = extract(&adapter, &fixture.document, Duration::from_millis(250)).await;
    assert!(!timed_out.success);
    assert_eq!(timed_out.error_kind, ErrorKind::Timeout);

    let recovered = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;
    assert!(recovered.success, "{:?}", recovered.error_message);
    assert_ne!(
        recovered.error_kind,
        ErrorKind::HarnessError,
        "a framework timeout must not turn later rows into harness infrastructure failures"
    );
    assert!(
        recovered.duration < Duration::from_millis(200),
        "the measured request must follow the new child's discarded warmup, was {:?}",
        recovered.duration
    );
    adapter.teardown().await.unwrap();
}

/// After the retained session is dropped, the next request spawns a new child. Its measured
/// exchange must still follow a discarded warmup, never be the new child's first request.
#[tokio::test]
async fn warm_server_respawn_discards_a_warmup_before_the_measured_request() {
    let fixture = fixture("spawn_slow");
    let adapter = single_adapter(&fixture, "spawn_slow");

    let first = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;
    assert!(
        first.duration < Duration::from_millis(200),
        "first measured request should follow the initial discarded warmup, was {:?}",
        first.duration
    );
    let first_pid = recorded_pid(&fixture.pid_file);

    adapter.teardown().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!is_alive(first_pid), "teardown must kill the retained server");

    let respawned = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;
    assert!(respawned.success, "{:?}", respawned.error_message);
    assert!(
        respawned.duration < Duration::from_millis(200),
        "a measured request must not pay the new child's first-request work, was {:?}",
        respawned.duration
    );
    adapter.teardown().await.unwrap();
}

/// A stray stdout write (or a stale reply) must not be taken as the answer to the current
/// request: replies are matched by request id, so later documents keep their own output.
#[tokio::test]
async fn warm_server_ignores_a_stray_stdout_line_before_the_reply() {
    let fixture = fixture("stray");
    let adapter = single_adapter(&fixture, "stray");
    let expected = format!("warm:{}", fixture.document.display());

    let first = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;
    let second = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;

    assert!(first.success, "{:?}", first.error_message);
    assert!(second.success, "{:?}", second.error_message);
    assert_eq!(first.extracted_text.as_deref(), Some(expected.as_str()));
    assert_eq!(
        second.extracted_text.as_deref(),
        Some(expected.as_str()),
        "a stray stdout line must not shift the reply of a later request"
    );
    adapter.teardown().await.unwrap();
}

#[tokio::test]
async fn warm_server_passes_the_fixture_ocr_language_to_the_single_spawn() {
    let fixture = fixture("argv");
    let adapter = single_adapter(&fixture, "argv").with_ocr_language_arg("--ocr-lang");

    let result = adapter
        .extract(
            &fixture.document,
            Duration::from_secs(10),
            false,
            Some("kor"),
            OutputFormat::Markdown,
        )
        .await
        .unwrap();

    assert!(result.success, "{:?}", result.error_message);
    assert_eq!(result.extracted_text.as_deref(), Some("argv:--ocr-lang=kor"));
    adapter.teardown().await.unwrap();
}

#[tokio::test]
async fn warm_server_teardown_kills_the_child_and_allows_a_fresh_one() {
    let fixture = fixture("single");
    let adapter = single_adapter(&fixture, "single");
    let first = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;
    assert!(first.success);
    let first_pid = recorded_pid(&fixture.pid_file);
    assert!(is_alive(first_pid));

    adapter.teardown().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!is_alive(first_pid), "teardown must kill the retained server");

    let second = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;
    assert!(second.success);
    assert!(adapter.recorded_cold_start_duration().await.is_some());
    adapter.teardown().await.unwrap();
}

#[tokio::test]
async fn warm_batch_server_reuses_one_process_and_records_cold_start() {
    let fixture = fixture("first_slow");
    let adapter = batch_adapter(&fixture, "first_slow");
    let second_document = fixture.document.with_file_name("second.pdf");
    std::fs::write(&second_document, b"%PDF-1.4 fake second").unwrap();
    let files = [fixture.document.as_path(), second_document.as_path()];
    let no_ocr = [false, false];
    let no_language = [None, None];

    let warmup = adapter
        .extract_batch(
            &files,
            Duration::from_secs(10),
            &no_ocr,
            &no_language,
            OutputFormat::Markdown,
        )
        .await
        .unwrap();
    let measured = adapter
        .extract_batch(
            &files,
            Duration::from_secs(10),
            &no_ocr,
            &no_language,
            OutputFormat::Markdown,
        )
        .await
        .unwrap();

    assert_eq!(warmup.len(), 2);
    assert_eq!(measured.len(), 2);
    let cold_start = adapter.recorded_cold_start_duration().await.unwrap();
    assert!(
        cold_start >= Duration::from_millis(400),
        "batch cold start should include the discarded warmup request, was {cold_start:?}"
    );
    for result in &measured {
        assert!(result.success, "{:?}", result.error_message);
        assert!(
            result.duration < Duration::from_millis(200),
            "measured batch round trip must exclude the cold start, was {:?}",
            result.duration
        );
        assert_eq!(result.framework_capabilities.timing_regime, TimingRegime::WarmInProcess);
        assert_eq!(
            result
                .framework_capabilities
                .batch_capability
                .map(|cap| cap.entry_point),
            Some(BatchEntryPoint::DoclingServerBatch)
        );
    }
    adapter.teardown().await.unwrap();
}

/// The batch server receives the OCR language per request, so the language must not be part of
/// the session key: changing it must not respawn the retained process (whose models are language
/// agnostic) or pay the reload inside a measured request.
#[tokio::test]
async fn warm_batch_server_is_not_keyed_on_the_ocr_language() {
    let fixture = fixture("spawn_slow");
    let adapter = batch_adapter(&fixture, "spawn_slow");
    let files = [fixture.document.as_path()];
    let no_ocr = [false];
    let kor = [Some("kor".to_string())];
    let jpn = [Some("jpn".to_string())];

    adapter
        .extract_batch(&files, Duration::from_secs(10), &no_ocr, &kor, OutputFormat::Markdown)
        .await
        .unwrap();
    let pid = recorded_pid(&fixture.pid_file);
    assert!(is_alive(pid));

    let measured = adapter
        .extract_batch(&files, Duration::from_secs(10), &no_ocr, &jpn, OutputFormat::Markdown)
        .await
        .unwrap();

    assert_eq!(
        recorded_pid(&fixture.pid_file),
        pid,
        "changing the OCR language must not respawn the warm batch server"
    );
    for result in &measured {
        assert!(result.success, "{:?}", result.error_message);
        assert!(
            result.duration < Duration::from_millis(200),
            "changing the OCR language must not run first-request work inside a measured round trip, was {:?}",
            result.duration
        );
    }
    adapter.teardown().await.unwrap();
}

/// The single-file and batch protocols have different request shapes, so a retained child must
/// only serve the mode it was spawned for.
#[tokio::test]
async fn warm_server_switches_modes_by_spawning_a_new_child() {
    let fixture = fixture("single");
    let adapter = batch_adapter(&fixture, "single");
    let files = [fixture.document.as_path()];
    let no_ocr = [false];
    let no_language = [None];

    let single = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;
    assert!(single.success, "{:?}", single.error_message);
    let single_pid = recorded_pid(&fixture.pid_file);

    let batch = adapter
        .extract_batch(
            &files,
            Duration::from_secs(10),
            &no_ocr,
            &no_language,
            OutputFormat::Markdown,
        )
        .await
        .unwrap();
    assert!(batch[0].success, "{:?}", batch[0].error_message);
    let batch_pid = recorded_pid(&fixture.pid_file);
    assert_ne!(
        batch_pid, single_pid,
        "a batch request must not reuse the single-file child"
    );

    let single_again = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;
    assert!(single_again.success, "{:?}", single_again.error_message);
    assert_ne!(
        recorded_pid(&fixture.pid_file),
        batch_pid,
        "a single-file request must not reuse the batch child"
    );
    adapter.teardown().await.unwrap();
}

/// A forced-OCR call must reach the single-file child's spawn arguments, and the forced session
/// must not be reused by a later call that should keep the configured (non-OCR) default.
#[tokio::test]
async fn warm_server_forwards_forced_ocr_and_reuses_only_matching_sessions() {
    let fixture = fixture("argv");
    let adapter = argv_adapter(&fixture, &["--no-ocr"]);

    let forced = adapter
        .extract(
            &fixture.document,
            Duration::from_secs(10),
            true,
            None,
            OutputFormat::Markdown,
        )
        .await
        .unwrap();
    assert!(forced.success, "{:?}", forced.error_message);
    assert_eq!(forced.extracted_text.as_deref(), Some("argv:--ocr"));

    let normal = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;
    assert_eq!(
        normal.extracted_text.as_deref(),
        Some("argv:--no-ocr"),
        "a forced-OCR session must not serve a non-forced call"
    );
    adapter.teardown().await.unwrap();
}

/// A batch whose documents require different OCR languages must be rejected before the warm
/// request applies one language to all of them, matching the cold path.
#[tokio::test]
async fn warm_batch_rejects_mixed_ocr_languages() {
    let fixture = fixture("single");
    let adapter = batch_adapter(&fixture, "single");
    let second_document = fixture.document.with_file_name("second.pdf");
    std::fs::write(&second_document, b"%PDF-1.4 fake second").unwrap();
    let files = [fixture.document.as_path(), second_document.as_path()];
    let force_ocr = [true, true];
    let mixed = [Some("kor".to_string()), Some("jpn".to_string())];

    let error = adapter
        .extract_batch(
            &files,
            Duration::from_secs(10),
            &force_ocr,
            &mixed,
            OutputFormat::Markdown,
        )
        .await
        .expect_err("a mixed-language batch must be rejected");

    assert!(
        error.to_string().contains("mixed OCR languages"),
        "unexpected error: {error}"
    );
    assert!(
        !fixture.pid_file.exists(),
        "the batch must be rejected before a server is spawned"
    );
}

/// A warm batch timeout must produce one failure row per input, like the cold batch path, instead
/// of aborting the whole run.
#[tokio::test]
async fn warm_batch_timeout_produces_failure_rows() {
    let fixture = fixture("hang");
    let adapter = batch_adapter(&fixture, "hang");
    let files = [fixture.document.as_path()];
    let no_ocr = [false];
    let no_language = [None];

    let results = adapter
        .extract_batch(
            &files,
            Duration::from_millis(250),
            &no_ocr,
            &no_language,
            OutputFormat::Markdown,
        )
        .await
        .expect("a batch timeout must not abort the run");

    assert_eq!(results.len(), 1);
    assert!(!results[0].success);
    assert_eq!(results[0].error_kind, ErrorKind::Timeout);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!is_alive(recorded_pid(&fixture.pid_file)));
}

/// A child that never reads stdin must not hold the exchange past the request deadline: a large
/// batch request that fills the pipe has to time out and kill the child.
#[tokio::test]
async fn warm_server_write_timeout_kills_a_child_that_stops_reading() {
    let fixture = fixture("no_read");
    let adapter = batch_adapter(&fixture, "no_read");
    let owned: Vec<PathBuf> = (0..4000)
        .map(|index| PathBuf::from(format!("/tmp/doc-{index:05}-padding-padding.pdf")))
        .collect();
    let paths: Vec<&Path> = owned.iter().map(PathBuf::as_path).collect();
    let no_language = vec![None; paths.len()];

    let started = std::time::Instant::now();
    let execution = adapter
        .execute_warm_server_batch(
            &paths,
            Duration::from_millis(250),
            false,
            &no_language,
            OutputFormat::Markdown,
        )
        .await
        .expect("the write deadline must be reported as an execution failure");

    assert!(
        started.elapsed() < Duration::from_secs(3),
        "a child that stops reading must not hold the write past the deadline"
    );
    assert!(execution.stdout.is_empty());
    assert!(
        matches!(execution.error, Some(Error::Timeout(_))),
        "expected a timeout, got {:?}",
        execution.error
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !is_alive(recorded_pid(&fixture.pid_file)),
        "the stalled child must be killed"
    );
}

#[test]
fn the_declared_timing_regime_decides_whether_a_warm_server_attaches() {
    for (name, expected) in [
        ("docling", TimingRegime::WarmInProcess),
        ("tika", TimingRegime::ColdProcess),
    ] {
        let adapter = SubprocessAdapter::new(name, "python3", vec![], vec![], vec!["pdf".to_string()])
            .with_declared_warm_server(vec!["server".to_string()], None);
        assert_eq!(
            adapter.timing_regime(),
            crate::adapter::declared_timing_regime(name),
            "{name}"
        );
        assert_eq!(adapter.timing_regime(), expected, "{name}");
    }
}

/// A server that dies during a request is the extractor crashing, whether the death hits the
/// discarded warmup or the measured request.
#[tokio::test]
async fn warm_server_death_during_a_request_is_a_framework_error() {
    for mode in ["die_on_first", "die_on_second"] {
        let fixture = fixture(mode);
        let adapter = single_adapter(&fixture, mode);

        let result = extract(&adapter, &fixture.document, Duration::from_secs(10)).await;

        assert!(!result.success, "{mode}");
        assert_eq!(result.error_kind, ErrorKind::FrameworkError, "{mode}");
        adapter.teardown().await.unwrap();
    }
}
