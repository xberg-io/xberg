use std::sync::{Arc, Mutex};

use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::{EnvFilter, Layer};

use super::*;

#[test]
fn half_of_physical_memory_halves_and_rejects_zero() {
    assert_eq!(
        half_of_physical_memory(16 * 1024 * 1024 * 1024),
        Some(8 * 1024 * 1024 * 1024)
    );
    assert_eq!(half_of_physical_memory(1), Some(0));
    assert_eq!(half_of_physical_memory(0), None);
}

#[cfg(target_os = "macos")]
#[test]
fn sysctl_hw_memsize_reads_plausible_physical_memory_in_process() {
    let total = sysctl_hw_memsize().expect("hw.memsize must be readable through sysctlbyname");
    assert!(total >= 256 * 1024 * 1024, "implausibly small hw.memsize: {total}");
    let available = read_available_memory_bytes().expect("macOS must report available memory");
    assert_eq!(available, total / 2);
    assert!(available > 0);
}

#[cfg(feature = "captioning")]
#[test]
fn llm_concurrency_overrides_general_thread_budget() {
    let llm = crate::core::config::LlmConfig {
        max_concurrency: Some(3),
        ..Default::default()
    };
    assert_eq!(resolve_llm_concurrency(&llm, 12), 3);
}

#[cfg(feature = "captioning")]
#[test]
fn llm_concurrency_falls_back_to_general_thread_budget() {
    let llm = crate::core::config::LlmConfig::default();
    assert_eq!(resolve_llm_concurrency(&llm, 5), 5);
}

/// A tracing `Layer` that records the level of every emitted event.
#[derive(Clone, Default)]
struct EventCapture {
    levels: Arc<Mutex<Vec<tracing::Level>>>,
}

impl<S> Layer<S> for EventCapture
where
    S: tracing::Subscriber,
{
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
        self.levels.lock().unwrap().push(*event.metadata().level());
    }
}

fn warn_event_count(capture: &EventCapture) -> usize {
    capture
        .levels
        .lock()
        .unwrap()
        .iter()
        .filter(|level| **level == tracing::Level::WARN)
        .count()
}

/// The budget scales with the machine, so the cap is asserted against an
/// injected core count. Reading the host made this fail on any machine with
/// more than eight cores, and pass on a CI runner.
#[test]
fn test_resolve_thread_budget_none() {
    assert_eq!(resolve_thread_budget_inner(None, 16, None), 8);
    let budget = resolve_thread_budget(None);
    assert!(budget >= 1, "the host always gets at least one thread");
}

// -- Pure-function pinning: resolve_thread_budget_inner --------------------
//
// These exercise resolve_thread_budget_inner directly with injected
// host_cpus/quota_cores so the assertions are deterministic regardless of
// the machine actually running the test suite (unlike resolve_thread_budget,
// which reads real num_cpus/cgroup state).

#[test]
fn test_inner_pins_default_cap_when_no_quota_and_no_max_threads() {
    assert_eq!(resolve_thread_budget_inner(None, 1, None), 1);
    assert_eq!(resolve_thread_budget_inner(None, 4, None), 4);
    assert_eq!(resolve_thread_budget_inner(None, 8, None), 8);
    assert_eq!(resolve_thread_budget_inner(None, 16, None), 8);
    assert_eq!(resolve_thread_budget_inner(None, 64, None), 8);
}

#[test]
fn test_inner_explicit_max_threads_wins_over_host_cpus_and_quota() {
    let config = ConcurrencyConfig {
        max_threads: Some(20),
        max_concurrent_ocr: None,
    };
    assert_eq!(resolve_thread_budget_inner(Some(&config), 4, Some(2)), 20);
    assert_eq!(resolve_thread_budget_inner(Some(&config), 64, None), 20);
}

#[test]
fn test_inner_explicit_max_threads_of_zero_clamps_to_one() {
    let config = ConcurrencyConfig {
        max_threads: Some(0),
        max_concurrent_ocr: None,
    };
    assert_eq!(resolve_thread_budget_inner(Some(&config), 16, None), 1);
}

#[test]
fn test_inner_cgroup_quota_above_default_cap_is_not_clamped_to_eight() {
    // This is the #1392 fix: a real cgroup quota larger than the
    // hardcoded serverless default must be honoured, not silently
    // clamped to 8 the way the unset/no-quota path is.
    assert_eq!(resolve_thread_budget_inner(None, 64, Some(24)), 24);
    assert_eq!(resolve_thread_budget_inner(None, 64, Some(9)), 9);
}

#[test]
fn test_inner_cgroup_quota_below_default_cap_is_used_as_is() {
    assert_eq!(resolve_thread_budget_inner(None, 64, Some(3)), 3);
}

#[test]
fn test_inner_cgroup_quota_never_exceeds_host_cpus() {
    assert_eq!(resolve_thread_budget_inner(None, 4, Some(16)), 4);
}

// -- One-time warning ---------------------------------------------------
//
// `#[serial]`: DEFAULT_CAP_WARNED is a process-global static with no
// injectable variant, so concurrent tests resetting/reading it would race
// each other — same reasoning as the other process-global-static tests in
// this crate (see core::pipeline::mod::tests for the established pattern). ~keep

#[test]
#[serial_test::serial]
fn test_default_cap_warning_fires_exactly_once_when_cores_exceed_cap_and_unset() {
    let already_warned = AtomicBool::new(false);
    let capture = EventCapture::default();
    let subscriber = tracing_subscriber::registry()
        .with(EnvFilter::new("warn"))
        .with(capture.clone());

    tracing::subscriber::with_default(subscriber, || {
        for _ in 0..5 {
            assert_eq!(resolve_thread_budget_with_guard(None, 16, None, &already_warned), 8);
        }
    });

    assert_eq!(
        warn_event_count(&capture),
        1,
        "expected exactly one WARN event across repeated calls, got {:?}",
        capture.levels.lock().unwrap()
    );
}

#[test]
#[serial_test::serial]
fn test_default_cap_warning_does_not_fire_when_max_threads_is_set() {
    let already_warned = AtomicBool::new(false);
    let capture = EventCapture::default();
    let subscriber = tracing_subscriber::registry()
        .with(EnvFilter::new("warn"))
        .with(capture.clone());

    tracing::subscriber::with_default(subscriber, || {
        let config = ConcurrencyConfig {
            max_threads: Some(4),
            max_concurrent_ocr: None,
        };
        resolve_thread_budget_with_guard(Some(&config), 16, None, &already_warned)
    });

    assert_eq!(warn_event_count(&capture), 0);
}

#[test]
#[serial_test::serial]
fn test_default_cap_warning_does_not_fire_when_cores_at_or_below_default_cap() {
    let already_warned = AtomicBool::new(false);
    let capture = EventCapture::default();
    let subscriber = tracing_subscriber::registry()
        .with(EnvFilter::new("warn"))
        .with(capture.clone());

    tracing::subscriber::with_default(subscriber, || {
        resolve_thread_budget_with_guard(None, 8, None, &already_warned);
        resolve_thread_budget_with_guard(None, 1, None, &already_warned);
    });

    assert_eq!(warn_event_count(&capture), 0);
}

#[test]
#[serial_test::serial]
fn test_default_cap_warning_does_not_fire_when_cgroup_quota_present() {
    let already_warned = AtomicBool::new(false);
    let capture = EventCapture::default();
    let subscriber = tracing_subscriber::registry()
        .with(EnvFilter::new("warn"))
        .with(capture.clone());

    tracing::subscriber::with_default(subscriber, || {
        resolve_thread_budget_with_guard(None, 16, Some(12), &already_warned);
    });

    assert_eq!(warn_event_count(&capture), 0);
}

#[test]
fn test_resolve_thread_budget_with_config() {
    let config = ConcurrencyConfig {
        max_threads: Some(4),
        max_concurrent_ocr: None,
    };
    assert_eq!(resolve_thread_budget(Some(&config)), 4);
}

#[test]
fn test_resolve_thread_budget_clamps_to_one() {
    let config = ConcurrencyConfig {
        max_threads: Some(0),
        max_concurrent_ocr: None,
    };
    assert_eq!(resolve_thread_budget(Some(&config)), 1);
}

#[cfg(any(
    all(sceptre_ocr, not(target_arch = "wasm32")),
    paddle_ocr,
    all(feature = "tokio-runtime", not(target_arch = "wasm32"))
))]
#[test]
fn uninitialized_budget_follows_the_callers_max_threads() {
    let config = ConcurrencyConfig {
        max_threads: Some(3),
        max_concurrent_ocr: None,
    };
    assert_eq!(installed_budget_or_resolved(0, Some(&config)), 3);
}

#[cfg(any(
    all(sceptre_ocr, not(target_arch = "wasm32")),
    paddle_ocr,
    all(feature = "tokio-runtime", not(target_arch = "wasm32"))
))]
#[test]
fn installed_budget_wins_over_a_later_callers_max_threads() {
    let config = ConcurrencyConfig {
        max_threads: Some(3),
        max_concurrent_ocr: None,
    };
    assert_eq!(installed_budget_or_resolved(5, Some(&config)), 5);
    assert_eq!(installed_budget_or_resolved(5, None), 5);
}

/// A config that sets no maximum takes the same default cap, asserted
/// against an injected core count for the same reason.
#[test]
fn test_resolve_thread_budget_no_max() {
    let config = ConcurrencyConfig {
        max_threads: None,
        max_concurrent_ocr: None,
    };
    assert_eq!(resolve_thread_budget_inner(Some(&config), 16, None), 8);
    let budget = resolve_thread_budget(Some(&config));
    assert!(budget >= 1, "the host always gets at least one thread");
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn test_batch_plan_without_layout_uses_available_budget() {
    let budget = resolve_thread_budget(None);
    assert_eq!(
        resolve_batch_execution_plan(budget, LayoutBatchWorkload::None, budget, None),
        BatchExecutionPlan {
            workers: budget,
            thread_budget: 1,
        }
    );
}

#[test]
#[cfg(all(not(target_arch = "wasm32"), layout_detection))]
fn test_layout_batch_plan_table() {
    for budget in [1, 2, 4, 8] {
        assert_eq!(
            resolve_batch_execution_plan(budget, LayoutBatchWorkload::All, 16, None),
            BatchExecutionPlan {
                workers: 1,
                thread_budget: budget,
            }
        );
    }
}

#[test]
#[cfg(all(not(target_arch = "wasm32"), layout_detection))]
fn test_mixed_layout_batch_preserves_two_worker_cap() {
    for (budget, workers, thread_budget) in [(1, 1, 1), (2, 2, 1), (4, 2, 2), (8, 2, 4)] {
        assert_eq!(
            resolve_batch_execution_plan(budget, LayoutBatchWorkload::Mixed, 16, None),
            BatchExecutionPlan { workers, thread_budget }
        );
    }
}

#[test]
#[cfg(all(not(target_arch = "wasm32"), layout_detection))]
fn test_layout_batch_plan_respects_input_and_explicit_limits() {
    assert_eq!(
        resolve_batch_execution_plan(8, LayoutBatchWorkload::All, 1, Some(8)),
        BatchExecutionPlan {
            workers: 1,
            thread_budget: 8,
        }
    );
    assert_eq!(
        resolve_batch_execution_plan(8, LayoutBatchWorkload::All, 8, Some(1)),
        BatchExecutionPlan {
            workers: 1,
            thread_budget: 8,
        }
    );
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn test_non_layout_batch_plan_divides_budget_at_explicit_worker_limit() {
    let plan = resolve_batch_execution_plan(8, LayoutBatchWorkload::None, 16, Some(2));
    assert_eq!(plan.workers, 2);
    assert_eq!(plan.thread_budget, 4);
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn test_non_layout_batch_plan_clamps_explicit_limit_to_total_budget() {
    let plan = resolve_batch_execution_plan(2, LayoutBatchWorkload::None, 8, Some(6));
    assert_eq!(plan.workers, 2);
    assert_eq!(plan.thread_budget, 1);
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn test_non_layout_batch_plan_gives_single_input_full_inner_budget() {
    let plan = resolve_batch_execution_plan(8, LayoutBatchWorkload::None, 1, None);
    assert_eq!(plan.workers, 1);
    assert_eq!(plan.thread_budget, 8);
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn test_batch_plan_never_exceeds_total_budget() {
    for total_budget in 1..=8 {
        let cases = (0..=12).flat_map(|input_count| {
            [None, Some(0), Some(1), Some(3), Some(16)].map(move |max_concurrent| (input_count, max_concurrent))
        });
        for (input_count, max_concurrent) in cases {
            #[cfg(layout_detection)]
            let layout_workloads = [
                LayoutBatchWorkload::None,
                LayoutBatchWorkload::Mixed,
                LayoutBatchWorkload::All,
            ];
            #[cfg(not(layout_detection))]
            let layout_workloads = [LayoutBatchWorkload::None];
            for layout_workload in layout_workloads {
                let plan = resolve_batch_execution_plan(total_budget, layout_workload, input_count, max_concurrent);
                assert!(plan.workers * plan.thread_budget <= total_budget);
                assert!(plan.workers <= total_budget);
                assert!(plan.workers <= input_count.max(1));
                if let Some(explicit) = max_concurrent {
                    assert!(plan.workers <= explicit.max(1));
                }
            }
        }
    }
}

// -- Recognition concurrency -------------------------------------------
//
// Injected budget and memory for the same reason as the thread-budget
// pinning above: the real values move with the machine running the tests.

const GIB: u64 = 1024 * 1024 * 1024;

/// Memory for sixty-four sessions, so only the budget under test binds.
const AMPLE_MEMORY: u64 = 64 * TESSERACT_SESSION_MEMORY_BYTES;

/// Resolve against a warning guard this call owns, for the reason given on
/// [`warn_default_thread_cap_once`]: a process-global guard is tripped by
/// whichever test in the binary ran first.
fn recognition_sessions(
    config: Option<&ConcurrencyConfig>,
    thread_budget: usize,
    available_memory: Option<u64>,
) -> usize {
    resolve_recognition_concurrency_with_guard(config, thread_budget, available_memory, &AtomicBool::new(false))
}

/// The clamp is reported, not silent. A budget of 32 that runs 6 sessions
/// otherwise looks exactly like the fixed-four defect this change removes.
#[test]
#[serial_test::serial]
fn test_recognition_memory_clamp_warning_fires_exactly_once() {
    let already_warned = AtomicBool::new(false);
    let capture = EventCapture::default();
    let subscriber = tracing_subscriber::registry()
        .with(EnvFilter::new("warn"))
        .with(capture.clone());

    tracing::subscriber::with_default(subscriber, || {
        let six_sessions = Some(6 * TESSERACT_SESSION_MEMORY_BYTES);
        for _ in 0..5 {
            assert_eq!(
                resolve_recognition_concurrency_with_guard(None, 32, six_sessions, &already_warned),
                6
            );
        }
    });

    assert_eq!(
        warn_event_count(&capture),
        1,
        "expected exactly one WARN event across repeated calls, got {:?}",
        capture.levels.lock().unwrap()
    );
}

/// A budget the memory can feed is not a clamp, and neither is an absent
/// reading, so both stay silent.
#[test]
#[serial_test::serial]
fn test_recognition_memory_clamp_warning_does_not_fire_when_memory_does_not_bind() {
    let already_warned = AtomicBool::new(false);
    let capture = EventCapture::default();
    let subscriber = tracing_subscriber::registry()
        .with(EnvFilter::new("warn"))
        .with(capture.clone());

    tracing::subscriber::with_default(subscriber, || {
        resolve_recognition_concurrency_with_guard(None, 8, Some(AMPLE_MEMORY), &already_warned);
        resolve_recognition_concurrency_with_guard(None, 8, None, &already_warned);
        let config = ConcurrencyConfig {
            max_threads: Some(32),
            max_concurrent_ocr: Some(2),
        };
        resolve_recognition_concurrency_with_guard(Some(&config), 32, Some(GIB), &already_warned);
    });

    assert_eq!(warn_event_count(&capture), 0);
}

/// The historical four is gone: recognition follows the thread budget.
#[test]
fn test_ocr_concurrency_follows_the_thread_budget() {
    assert_eq!(recognition_sessions(None, 8, Some(AMPLE_MEMORY)), 8);
    assert_eq!(recognition_sessions(None, 32, Some(AMPLE_MEMORY)), 32);
    assert_eq!(recognition_sessions(None, 2, Some(AMPLE_MEMORY)), 2);
}

#[test]
fn test_ocr_concurrency_takes_the_configured_limit_over_the_budget() {
    let config = ConcurrencyConfig {
        max_threads: Some(32),
        max_concurrent_ocr: Some(4),
    };
    assert_eq!(recognition_sessions(Some(&config), 32, Some(AMPLE_MEMORY)), 4);
    assert_eq!(recognition_sessions(Some(&config), 2, None), 4);
}

#[test]
fn test_ocr_concurrency_clamps_a_configured_zero_to_one() {
    let config = ConcurrencyConfig {
        max_threads: None,
        max_concurrent_ocr: Some(0),
    };
    assert_eq!(recognition_sessions(Some(&config), 32, Some(AMPLE_MEMORY)), 1);
}

/// Cores the memory cannot feed are not sessions. Without this a container
/// with a wide CPU quota and a narrow memory limit is killed rather than
/// slowed.
#[test]
fn test_ocr_concurrency_never_exceeds_what_memory_holds() {
    let session = TESSERACT_SESSION_MEMORY_BYTES;
    assert_eq!(recognition_sessions(None, 32, Some(6 * session)), 6);
    assert_eq!(recognition_sessions(None, 32, Some(session / 8)), 1);
    assert_eq!(recognition_sessions(None, 4, Some(64 * session)), 4);
}

/// No reading is not a reading of zero: platforms that report no memory
/// limit keep the budget, the way a missing cgroup CPU quota does.
#[test]
fn test_ocr_concurrency_without_a_memory_reading_follows_the_budget() {
    assert_eq!(recognition_sessions(None, 8, None), 8);
}

#[test]
fn test_ocr_concurrency_reads_the_real_host() {
    assert!(
        resolve_recognition_concurrency(None) >= 1,
        "the host always gets one session"
    );
}

/// The defect: recognition stayed four wide however many threads the host
/// was budgeted. Both the budget and the memory reading are injected, so the
/// assertion is about the resolver rather than about the runner. Reading the
/// real host instead failed on any machine with more than four cores and
/// under about 2.5 GiB free, and passed for the wrong reason on a runner
/// budgeted four or fewer.
#[test]
fn test_ocr_concurrency_is_not_pinned_to_four_on_a_many_core_host() {
    for budget in [5, 32] {
        let sessions = recognition_sessions(None, budget, Some(AMPLE_MEMORY));
        assert!(
            sessions > 4,
            "recognition admits {sessions} sessions on a host budgeted {budget} threads"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn test_cgroup_headroom_reads_both_unlimited_spellings_as_no_limit() {
    assert_eq!(parse_cgroup_headroom("max\n", "1024\n", None), None);
    assert_eq!(parse_cgroup_headroom("9223372036854771712\n", "1024\n", None), None);
    assert_eq!(parse_cgroup_headroom("0\n", "1024\n", None), None);
}

/// The limit is not the headroom. A cgroup already holding most of its
/// allowance grants what is left, not what it was given -- sizing sessions
/// against the limit is how the process gets killed rather than slowed.
#[cfg(target_os = "linux")]
#[test]
fn test_cgroup_headroom_subtracts_current_usage_from_the_limit() {
    assert_eq!(parse_cgroup_headroom("2147483648\n", "0\n", None), Some(2 * GIB));
    assert_eq!(
        parse_cgroup_headroom("8589934592\n", "6442450944\n", None),
        Some(2 * GIB)
    );
    assert_eq!(parse_cgroup_headroom("2147483648\n", "4294967296\n", None), Some(0));
    assert_eq!(parse_cgroup_headroom("2147483648\n", "not-a-number\n", None), None);
}

/// A warmed container: usage sits at the limit, but most of it is page cache
/// the kernel drops on demand. Charging the cache as held memory resolved
/// recognition and the PDF OCR batch to one wide on exactly the hosts that had
/// already read their documents and models.
#[cfg(target_os = "linux")]
#[test]
fn test_cgroup_headroom_does_not_charge_inactive_file_pages() {
    assert_eq!(
        parse_cgroup_headroom("8589934592\n", "8589934592\n", Some(6 * GIB)),
        Some(6 * GIB)
    );
    assert_eq!(parse_cgroup_headroom("8589934592\n", "8589934592\n", Some(0)), Some(0));
    assert_eq!(
        parse_cgroup_headroom("8589934592\n", "6442450944\n", Some(GIB)),
        Some(3 * GIB)
    );
}

/// The two files are read at different instants, so the cache can read larger
/// than the usage it is part of. The working set clamps at zero and the
/// headroom at the limit rather than wrapping.
#[cfg(target_os = "linux")]
#[test]
fn test_cgroup_headroom_clamps_when_inactive_file_exceeds_usage() {
    assert_eq!(
        parse_cgroup_headroom("2147483648\n", "1073741824\n", Some(4 * GIB)),
        Some(2 * GIB)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn test_cgroup_stat_reads_inactive_file_from_a_v2_sample() {
    let memory_stat = "anon 1503645696\nfile 6442450944\nkernel 20553728\nfile_mapped 8110080\n\
                       inactive_anon 1503531008\nactive_anon 114688\ninactive_file 5368709120\n\
                       active_file 1073741824\nunevictable 0\n";
    assert_eq!(parse_cgroup_stat_bytes(memory_stat, "inactive_file"), Some(5 * GIB));
}

/// v1 lists the cgroup's own `inactive_file` before the hierarchical
/// `total_inactive_file`. Each key must select its own line: a prefix or
/// suffix match would return the other's figure.
#[cfg(target_os = "linux")]
#[test]
fn test_cgroup_stat_reads_total_inactive_file_from_a_v1_sample() {
    let memory_stat = "cache 3221225472\nrss 1073741824\ninactive_anon 0\nactive_anon 1073741824\n\
                       inactive_file 1073741824\nactive_file 2147483648\nunevictable 0\n\
                       hierarchical_memory_limit 8589934592\ntotal_cache 3221225472\ntotal_rss 1073741824\n\
                       total_inactive_anon 0\ntotal_active_anon 1073741824\ntotal_inactive_file 2147483648\n\
                       total_active_file 1073741824\ntotal_unevictable 0\n";
    assert_eq!(
        parse_cgroup_stat_bytes(memory_stat, "total_inactive_file"),
        Some(2 * GIB)
    );
    assert_eq!(parse_cgroup_stat_bytes(memory_stat, "inactive_file"), Some(GIB));
}

#[cfg(target_os = "linux")]
#[test]
fn test_cgroup_stat_without_the_key_or_with_garbage_reads_as_unknown() {
    assert_eq!(
        parse_cgroup_stat_bytes("anon 1024\nactive_file 2048\n", "inactive_file"),
        None
    );
    assert_eq!(parse_cgroup_stat_bytes("", "inactive_file"), None);
    assert_eq!(parse_cgroup_stat_bytes("inactive_file\n", "inactive_file"), None);
    assert_eq!(parse_cgroup_stat_bytes("inactive_file many\n", "inactive_file"), None);
    assert_eq!(parse_cgroup_stat_bytes("inactive_file -1\n", "inactive_file"), None);
    assert_eq!(
        parse_cgroup_stat_bytes("\u{0}\u{1}not a stat file", "inactive_file"),
        None
    );
}

#[cfg(target_os = "linux")]
#[test]
fn test_mem_available_is_read_in_kilobytes() {
    let meminfo = "MemTotal:       65787528 kB\nMemFree:          262144 kB\nMemAvailable:    1048576 kB\n";
    assert_eq!(parse_mem_available_bytes(meminfo), Some(GIB));
    assert_eq!(parse_mem_available_bytes("MemTotal: 65787528 kB\n"), None);
}

/// The documented contract for a second extraction, and the line that
/// keeps it from being silent. The first extraction fixes the recognition
/// limit, because the limiters that enforce it are built once per process;
/// a later extraction that names a different value keeps the first one and
/// says so exactly once. The latch cells belong to this test, so the
/// assertion is about the installer rather than about whichever test in
/// the binary ran first.
///
/// One test rather than two: `tracing` caches a callsite's interest the
/// first time it is reached, so a sibling test that reached this warning
/// outside a capturing subscriber left the event unrecorded here for the
/// rest of the process. Measured — it passed alone and under
/// `--test-threads=1`, and failed in parallel. ~keep
#[test]
#[serial_test::serial]
fn a_second_extraction_keeps_the_first_recognition_limit_and_says_so() {
    let once = Once::new();
    let thread_budget = AtomicUsize::new(0);
    let recognition = AtomicUsize::new(0);
    let latch_warned = AtomicBool::new(false);
    let limits = ActiveLimits {
        once: &once,
        thread_budget: &thread_budget,
        recognition: &recognition,
        latch_warned: &latch_warned,
    };
    let first = ConcurrencyConfig {
        max_threads: Some(8),
        max_concurrent_ocr: Some(3),
    };
    let second = ConcurrencyConfig {
        max_threads: Some(8),
        max_concurrent_ocr: Some(16),
    };
    let capture = EventCapture::default();
    let subscriber = tracing_subscriber::registry()
        .with(EnvFilter::new("warn"))
        .with(capture.clone());

    tracing::subscriber::with_default(subscriber, || {
        assert!(
            limits.install(Some(&first), 8, |_| {}),
            "the first call installs the limits"
        );
        assert_eq!(recognition.load(Ordering::Relaxed), 3);
        assert_eq!(warn_event_count(&capture), 0, "the first extraction loses nothing");

        for _ in 0..3 {
            assert!(
                !limits.install(Some(&second), 8, |_| {}),
                "a later call installs nothing"
            );
        }
        assert_eq!(
            recognition.load(Ordering::Relaxed),
            3,
            "the second extraction's max_concurrent_ocr must not move the fixed limit"
        );

        // A later call that names the SAME limit the process already fixed must not
        // warn: nothing was discarded. Uses its own latch cell so the guard already
        // tripped above cannot mask this assertion (GH#1751: deleting `requested !=
        // active` left every existing test green because none of them exercised this
        // branch). ~keep
        let matching_latch_warned = AtomicBool::new(false);
        let matching_limits = ActiveLimits {
            once: &once,
            thread_budget: &thread_budget,
            recognition: &recognition,
            latch_warned: &matching_latch_warned,
        };
        assert!(
            !matching_limits.install(Some(&first), 8, |_| {}),
            "a later call still installs nothing"
        );
        assert!(
            !matching_latch_warned.load(Ordering::Relaxed),
            "requesting the limit the process already fixed must not warn"
        );

        limits.install(Some(&first), 8, |_| {});
    });

    assert!(
        latch_warned.load(Ordering::Relaxed),
        "the discarded value must trip the warning guard"
    );
    assert_eq!(
        warn_event_count(&capture),
        1,
        "expected exactly one WARN across repeated calls, got {:?}",
        capture.levels.lock().unwrap()
    );
}

/// The memory reader must stay uncached. A latch here sizes every later
/// document in a long-lived process from whatever was free during the
/// first extraction, which is the server regression this branch removed.
///
/// Proven behaviorally through the seam [`available_memory_reading`] offers
/// rather than by inspecting source text: an injected reader that returns a
/// different value on every call must come back unmemoized on every call.
/// A prior version of this guard inspected `available_memory_bytes`'s own
/// one-line body for cache-shaped identifiers (`OnceLock`, `static`, ...)
/// and missed the identical regression reinstated one call frame deeper,
/// inside a platform `read_available_memory_bytes` body it never read
/// (GH#1751). ~keep
#[test]
fn available_memory_reading_returns_a_fresh_value_on_every_call() {
    let calls = std::cell::Cell::new(0_u64);
    let read = || {
        let call = calls.get();
        calls.set(call + 1);
        Some(call)
    };

    assert_eq!(available_memory_reading(read), Some(0));
    assert_eq!(available_memory_reading(read), Some(1));
    assert_eq!(available_memory_reading(read), Some(2));
}

/// Only the first call installs the pools, but every call reports the
/// budget its own config asks for.
#[test]
fn test_init_thread_pools_idempotent() {
    let two = ConcurrencyConfig {
        max_threads: Some(2),
        max_concurrent_ocr: None,
    };
    let four = ConcurrencyConfig {
        max_threads: Some(4),
        max_concurrent_ocr: None,
    };
    assert_eq!(init_thread_pools(Some(&two)), 2);
    assert_eq!(init_thread_pools(Some(&four)), 4);
}

#[test]
fn test_init_thread_pools_uses_total_configured_budget() {
    let config = ConcurrencyConfig {
        max_threads: Some(7),
        max_concurrent_ocr: None,
    };
    assert_eq!(init_thread_pools(Some(&config)), 7);
}

/// [`init_thread_pools`]'s own wrapper must pass the caller's `config`
/// through to [`ActiveLimits::install`], not a stand-in `None` (GH#1751):
/// recognition only reflects `max_concurrent_ocr` when `config` actually
/// reaches `resolve_recognition_concurrency` inside the fence. Exercises
/// [`init_thread_pools_with`] -- the entry point the real, process-global
/// `init_thread_pools` also runs through -- with cells this test owns, so
/// this closes the one gap `install`'s own direct tests cannot: whether
/// `init_thread_pools`'s call site forwards its argument at all. `999` is
/// far outside any value the automatic (no-config) path could resolve to
/// on a real host, so a `None` substitution cannot pass by coincidence.
#[test]
fn init_thread_pools_with_passes_the_callers_config_to_install() {
    let once = Once::new();
    let thread_budget = AtomicUsize::new(0);
    let recognition = AtomicUsize::new(0);
    let latch_warned = AtomicBool::new(false);
    let limits = ActiveLimits {
        once: &once,
        thread_budget: &thread_budget,
        recognition: &recognition,
        latch_warned: &latch_warned,
    };
    let config = ConcurrencyConfig {
        max_threads: Some(6),
        max_concurrent_ocr: Some(999),
    };
    let mut pool_built_with = None;

    let budget = init_thread_pools_with(Some(&config), &limits, |budget| pool_built_with = Some(budget));

    assert_eq!(
        budget, 6,
        "the returned budget always reflects resolve_thread_budget(config)"
    );
    assert_eq!(
        recognition.load(Ordering::Relaxed),
        999,
        "the installed recognition limit must come from the caller's config, not None"
    );
    assert_eq!(
        pool_built_with,
        Some(6),
        "the pool builder must run inside the same install call, with the resolved budget"
    );
}

#[test]
fn test_default() {
    let config = ConcurrencyConfig::default();
    assert!(config.max_threads.is_none());
}

#[test]
fn test_serde_roundtrip() {
    let json = r#"{"max_threads": 2}"#;
    let config: ConcurrencyConfig = serde_json::from_str(json).unwrap();
    assert_eq!(config.max_threads, Some(2));

    let serialized = serde_json::to_string(&config).unwrap();
    let roundtripped: ConcurrencyConfig = serde_json::from_str(&serialized).unwrap();
    assert_eq!(roundtripped.max_threads, Some(2));
}

#[test]
fn test_serde_empty() {
    let json = r#"{}"#;
    let config: ConcurrencyConfig = serde_json::from_str(json).unwrap();
    assert!(config.max_threads.is_none());
}

#[test]
fn worker_processes_env_accepts_only_positive_integers() {
    assert_eq!(parse_worker_processes(None), 1);
    assert_eq!(parse_worker_processes(Some("4")), 4);
    assert_eq!(parse_worker_processes(Some(" 3 ")), 3);
    assert_eq!(parse_worker_processes(Some("0")), 1);
    assert_eq!(parse_worker_processes(Some("-2")), 1);
    assert_eq!(parse_worker_processes(Some("many")), 1);
    assert_eq!(parse_worker_processes(Some("")), 1);
}

#[test]
fn automatic_budget_is_divided_among_worker_processes() {
    assert_eq!(divide_automatic_budget(None, 4, 4), 1);
    assert_eq!(divide_automatic_budget(None, 8, 2), 4);
    assert_eq!(divide_automatic_budget(None, 7, 2), 3);
    assert_eq!(divide_automatic_budget(None, 4, 1), 4);
}

#[test]
fn divided_budget_never_drops_below_one_thread() {
    assert_eq!(divide_automatic_budget(None, 2, 16), 1);
    let unset = ConcurrencyConfig::default();
    assert_eq!(divide_automatic_budget(Some(&unset), 2, 16), 1);
}

#[test]
fn explicit_max_threads_is_not_divided_among_worker_processes() {
    let config = ConcurrencyConfig {
        max_threads: Some(6),
        max_concurrent_ocr: None,
    };
    assert_eq!(divide_automatic_budget(Some(&config), 6, 3), 6);
}

#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        feature = "pdf",
        feature = "quality",
        feature = "embeddings",
        feature = "static-embeddings",
        feature = "ocr"
    )
))]
#[test]
fn run_parallel_uses_the_owner_thread_and_gives_each_forked_pid_a_pool_of_its_own() {
    let owner = AtomicU32::new(0);
    let slot: ChildPoolSlot = std::sync::RwLock::new(None);
    let caller_index = rayon::current_thread_index();

    assert_eq!(
        run_parallel_in(&owner, &slot, 10, rayon::current_thread_index),
        caller_index
    );
    assert_eq!(
        owner.load(Ordering::Acquire),
        10,
        "the first caller owns the global pool"
    );
    assert_eq!(
        run_parallel_in(&owner, &slot, 10, rayon::current_thread_index),
        caller_index
    );
    assert!(slot.read().unwrap().is_none(), "the owner never builds a child pool");

    assert!(
        run_parallel_in(&owner, &slot, 20, rayon::current_thread_index).is_some(),
        "a forked pid runs on a worker of its own pool"
    );
    let first = slot.read().unwrap().map(|(pid, pool)| (pid, std::ptr::from_ref(pool)));
    run_parallel_in(&owner, &slot, 20, || ());
    let reused = slot.read().unwrap().map(|(pid, pool)| (pid, std::ptr::from_ref(pool)));
    assert_eq!(first, reused, "the same pid reuses its pool");

    run_parallel_in(&owner, &slot, 30, || ());
    let rebuilt = slot.read().unwrap().map(|(pid, pool)| (pid, std::ptr::from_ref(pool)));
    assert_eq!(rebuilt.map(|(pid, _)| pid), Some(30));
    assert_ne!(rebuilt, first, "a grandchild builds its own pool");
}

#[test]
fn configure_into_accepts_a_repeat_and_rejects_a_different_value() {
    let configured = OnceLock::new();
    let two = ConcurrencyConfig {
        max_threads: Some(2),
        max_concurrent_ocr: None,
    };
    let three = ConcurrencyConfig {
        max_threads: Some(3),
        max_concurrent_ocr: None,
    };

    configure_into(&two, &configured, 0, 0).unwrap();
    configure_into(&two, &configured, 0, 0).unwrap();
    let error = configure_into(&three, &configured, 0, 0).unwrap_err();

    assert!(matches!(error, XbergError::Validation { .. }), "got {error:?}");
    assert!(
        error
            .to_string()
            .contains("runtime is already configured with max_threads=Some(2), max_concurrent_ocr=None"),
        "{error}"
    );
    assert_eq!(configured.get(), Some(&two));
}

#[test]
fn configure_into_rejects_a_value_the_built_pools_do_not_have() {
    let configured = OnceLock::new();
    let options = ConcurrencyConfig {
        max_threads: Some(4),
        max_concurrent_ocr: Some(2),
    };

    let error = configure_into(&options, &configured, 4, 3).unwrap_err();

    assert!(
        error.to_string().contains(
            "runtime pools are already built with max_concurrent_ocr=3, so max_concurrent_ocr=2 cannot be applied"
        ),
        "{error}"
    );
    assert_eq!(configured.get(), None, "a rejected configuration is not stored");
    configure_into(&options, &configured, 4, 2).unwrap();
    assert_eq!(configured.get(), Some(&options));
}

#[test]
fn configure_runtime_rejects_a_zero_field() {
    for (options, message) in [
        (
            ConcurrencyConfig {
                max_threads: Some(0),
                max_concurrent_ocr: None,
            },
            "max_threads must be at least 1",
        ),
        (
            ConcurrencyConfig {
                max_threads: None,
                max_concurrent_ocr: Some(0),
            },
            "max_concurrent_ocr must be at least 1",
        ),
    ] {
        let error = configure_runtime(&options).unwrap_err();
        assert!(matches!(error, XbergError::Validation { .. }), "got {error:?}");
        assert!(error.to_string().contains(message), "{error}");
    }
}

const CONFIGURE_CHILD_CASE: &str = "XBERG_CONFIGURE_RUNTIME_CHILD";

fn run_configure_child(test: &str) {
    let module = module_path!().split_once("::").expect("crate module prefix").1;
    let child = format!("{module}::{test}");
    crate::utils::test_support::run_child_test(&child, CONFIGURE_CHILD_CASE, "1", |command| {
        command.env_remove(WORKER_PROCESSES_ENV);
    });
}

#[test]
fn a_second_different_runtime_configuration_is_rejected() {
    run_configure_child("a_second_different_runtime_configuration_is_rejected_child");
}

#[test]
#[ignore = "run in an isolated subprocess; configures the process-wide runtime"]
fn a_second_different_runtime_configuration_is_rejected_child() {
    if crate::utils::test_support::child_test_root(CONFIGURE_CHILD_CASE).is_none() {
        return;
    }
    let two = ConcurrencyConfig {
        max_threads: Some(2),
        max_concurrent_ocr: Some(1),
    };
    let per_call = ConcurrencyConfig {
        max_threads: Some(5),
        max_concurrent_ocr: None,
    };

    configure_runtime(&two).unwrap();
    configure_runtime(&two).unwrap();
    let Err(error) = crate::engine::Engine::builder().with_concurrency(per_call.clone()) else {
        panic!("a different configuration must be rejected");
    };
    assert!(error.to_string().contains("max_threads=Some(2)"), "{error}");

    assert_eq!(resolve_thread_budget(None), 2);
    assert_eq!(resolve_thread_budget(Some(&ConcurrencyConfig::default())), 2);
    assert_eq!(resolve_thread_budget(Some(&per_call)), 5);
    assert_eq!(resolve_recognition_concurrency(None), 1);
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    assert_eq!(active_thread_budget_for(Some(&per_call)), 2);
    init_thread_pools(Some(&per_call));
    assert_eq!(ACTIVE_THREAD_BUDGET.load(Ordering::Relaxed), 2);
    assert_eq!(ACTIVE_RECOGNITION_CONCURRENCY.load(Ordering::Relaxed), 1);
}

#[test]
fn configuring_after_the_pools_are_built_accepts_only_the_built_value() {
    run_configure_child("configuring_after_the_pools_are_built_accepts_only_the_built_value_child");
}

#[test]
#[ignore = "run in an isolated subprocess; builds the process-wide pools"]
fn configuring_after_the_pools_are_built_accepts_only_the_built_value_child() {
    if crate::utils::test_support::child_test_root(CONFIGURE_CHILD_CASE).is_none() {
        return;
    }
    let built = init_thread_pools(None);
    let different = ConcurrencyConfig {
        max_threads: Some(built + 1),
        max_concurrent_ocr: None,
    };
    let same = ConcurrencyConfig {
        max_threads: Some(built),
        max_concurrent_ocr: None,
    };

    let error = configure_runtime(&different).unwrap_err();
    assert!(
        error
            .to_string()
            .contains(&format!("already built with max_threads={built}")),
        "{error}"
    );
    configure_runtime(&same).unwrap();
}
