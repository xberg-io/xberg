//! Memory, thread and latency measurements of resident ONNX Runtime sessions, run explicitly;
//! they compare session layouts that production does not use yet and check nothing about them.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ort::environment::{Environment, GlobalThreadPoolOptions};
use ort::session::Session;
use ort::session::builder::{AutoDevicePolicy, GraphOptimizationLevel, PrepackedWeights, SessionBuilder};
use ort::value::{Tensor, TensorElementType, ValueType};
use tempfile::TempDir;

const TEST: &str = "inference::ort::optimized::tests::measure_sessions::resident_session_cost";
const CHILD: &str = "XBERG_ORT_SESSION_BENCH_CHILD";
const MODEL: &str = "XBERG_ORT_SESSION_BENCH_MODEL";
const SAVED: &str = "XBERG_ORT_SESSION_BENCH_SAVED";
/// Edge length substituted for every dynamic dimension except the batch.
const DYNAMIC_DIM: i64 = 640;

#[derive(Clone, Copy)]
struct Layout {
    /// `onnx` loads the model file, `mapped` borrows a memory-mapped `.ort` copy.
    load: &'static str,
    /// `own` and `off` are ONNX Runtime's per-session prepacking on and off; `shared` puts one
    /// `PrepackedWeights` container behind every session of the process.
    prepack: &'static str,
    /// `session` gives each session its own intra-op threads, `global` shares one pool.
    pool: &'static str,
    sessions: usize,
    processes: usize,
}

const fn layout(load: &'static str, prepack: &'static str, sessions: usize, processes: usize) -> Layout {
    Layout {
        load,
        prepack,
        pool: "session",
        sessions,
        processes,
    }
}

const LAYOUTS: &[Layout] = &[
    layout("onnx", "own", 1, 1),
    layout("onnx", "own", 2, 1),
    layout("onnx", "shared", 2, 1),
    layout("mapped", "own", 1, 1),
    layout("mapped", "own", 2, 1),
    layout("mapped", "shared", 2, 1),
    layout("mapped", "off", 1, 1),
    layout("mapped", "off", 2, 1),
    layout("onnx", "own", 1, 2),
    layout("mapped", "own", 1, 2),
    layout("mapped", "off", 1, 2),
    layout("onnx", "own", 6, 1),
    Layout {
        pool: "global",
        ..layout("onnx", "own", 6, 1)
    },
];

/// Makes ONNX Runtime loadable before any `ort` call. A dynamic build loads the library through
/// xberg's discovery, which also finds versioned names such as `libonnxruntime.so.1` that ort's
/// own loader would not.
fn ensure_ort_runtime() {
    crate::inference::discovery::ensure_ort_available();
    #[cfg(ort_dynamic_discovery)]
    crate::inference::discovery::preload_ort_runtime().expect("ONNX Runtime must load");
}

fn threads_per_pool() -> usize {
    std::env::var("XBERG_ORT_SESSION_BENCH_THREADS").map_or(8, |v| v.parse().expect("thread count"))
}

fn runs_per_session() -> usize {
    std::env::var("XBERG_ORT_SESSION_BENCH_RUNS").map_or(3, |v| v.parse().expect("run count"))
}

/// The options of a CPU layout session (`layout::session::session_builder`) on `environment`.
/// The CPU provider is selected the way `apply_execution_providers` does it: ONNX Runtime's device
/// selection otherwise registers Core ML on macOS. That function itself cannot be called here, as it
/// creates the process environment and the global-pool layout needs its own.
fn builder(environment: &Environment, threads: usize) -> SessionBuilder {
    let cpu = environment
        .devices()
        .find(|device| device.ep().is_ok_and(|name| name == "CPUExecutionProvider"))
        .expect("ONNX Runtime exposes its CPU execution provider");
    Session::builder(environment)
        .unwrap()
        .with_intra_threads(threads)
        .unwrap()
        .with_inter_threads(1)
        .unwrap()
        .with_intra_op_spinning(false)
        .unwrap()
        .with_auto_device(AutoDevicePolicy::PreferCPU)
        .unwrap()
        .with_no_environment_execution_providers()
        .unwrap()
        .with_devices([cpu], None)
        .unwrap()
}

/// Writes the fully optimised graph in the `.ort` format, the form ONNX Runtime can use in place.
fn save_ort_format(environment: &Environment, model: &Path, target: &Path) {
    builder(environment, 1)
        .with_optimization_level(GraphOptimizationLevel::All)
        .unwrap()
        .with_config_entry("session.save_model_format", "ORT")
        .unwrap()
        .with_optimized_model_path(target)
        .unwrap()
        .commit_from_file(model)
        .unwrap();
}

/// Deterministic inputs shaped from the model's declared inputs.
fn inputs(session: &Session) -> Vec<(String, ort::value::DynValue)> {
    session
        .inputs()
        .iter()
        .map(|input| {
            let ValueType::Tensor { ty, shape, .. } = input.dtype() else {
                panic!("{}: not a tensor input", input.name());
            };
            let shape: Vec<i64> = shape
                .iter()
                .enumerate()
                .map(|(axis, &dim)| match (dim, axis) {
                    (1.., _) => dim,
                    (_, 0) => 1,
                    _ => DYNAMIC_DIM,
                })
                .collect();
            let length = usize::try_from(shape.iter().product::<i64>()).unwrap();
            let value = match ty {
                TensorElementType::Float32 => {
                    let data: Vec<f32> = (0..length).map(|i| (i % 251) as f32 / 251.0).collect();
                    Tensor::from_array((shape, data)).unwrap().into_dyn()
                }
                TensorElementType::Int64 => Tensor::from_array((shape, vec![DYNAMIC_DIM; length]))
                    .unwrap()
                    .into_dyn(),
                other => panic!("{}: unsupported input type {other}", input.name()),
            };
            (input.name().to_string(), value)
        })
        .collect()
}

/// Runs `session` once and folds every float output into one digest.
fn run_digest(session: &mut Session) -> u64 {
    let feed = inputs(session);
    let outputs = session.run(feed).unwrap();
    let mut digest = 0xcbf2_9ce4_8422_2325_u64;
    for (_, value) in outputs.iter() {
        let Ok((_, data)) = value.try_extract_tensor::<f32>() else {
            continue;
        };
        for number in data {
            digest = (digest ^ u64::from(number.to_bits())).wrapping_mul(0x0100_0000_01b3);
        }
    }
    digest
}

/// Builds `sessions` sessions of one layout, borrowing `mapped` when the layout loads that way.
fn load_sessions(
    environment: &Environment,
    prepack: &str,
    weights: Option<&PrepackedWeights>,
    mapped: Option<&[u8]>,
    model: &Path,
    sessions: usize,
) -> Vec<Session> {
    let configure = || {
        let mut builder = builder(environment, threads_per_pool());
        if let Some(weights) = weights {
            builder = builder.with_prepacked_weights(weights).unwrap();
        }
        if prepack == "off" {
            builder = builder.with_config_entry("session.disable_prepacking", "1").unwrap();
        }
        builder
    };
    (0..sessions)
        .map(|_| match mapped {
            // `commit_from_memory_directly` sets the same two entries, but in ort 2.0.0-rc.15 the
            // `InMemorySession` it returns derefs only immutably and so cannot be run.
            Some(bytes) => configure()
                .with_config_entry("session.use_ort_model_bytes_directly", "1")
                .unwrap()
                .with_config_entry("session.use_ort_model_bytes_for_initializers", "1")
                .unwrap()
                .with_optimization_level(GraphOptimizationLevel::Disable)
                .unwrap()
                .commit_from_memory(bytes)
                .unwrap(),
            None => configure()
                .with_device_allocated_initializers()
                .unwrap()
                .with_optimization_level(GraphOptimizationLevel::All)
                .unwrap()
                .commit_from_file(model)
                .unwrap(),
        })
        .collect()
}

/// Runs every session on its own thread and returns the one output digest they all produced.
fn run_concurrently(sessions: &mut [Session]) -> u64 {
    let runs = runs_per_session();
    let repeat = |session: &mut Session| (0..runs).map(|_| run_digest(session)).last().unwrap_or_default();
    let digests: Vec<u64> = std::thread::scope(|scope| {
        let handles: Vec<_> = sessions
            .iter_mut()
            .map(|session| scope.spawn(move || repeat(session)))
            .collect();
        handles.into_iter().map(|handle| handle.join().unwrap()).collect()
    });
    assert!(
        digests.windows(2).all(|pair| pair[0] == pair[1]),
        "sessions of one process disagree: {digests:x?}"
    );
    digests[0]
}

/// Loads the sessions of one layout, runs them concurrently, reports and then stays resident until
/// the parent closes stdin, so it can measure every process of the layout at once.
#[allow(unsafe_code)]
fn child(description: &str) {
    let fields: Vec<&str> = description.split(',').collect();
    let [load, prepack, pool, sessions] = fields[..] else {
        panic!("malformed child description {description}");
    };
    let sessions: usize = sessions.parse().unwrap();
    ensure_ort_runtime();
    let environment = if pool == "global" {
        let options = GlobalThreadPoolOptions::default()
            .with_intra_threads(threads_per_pool())
            .unwrap()
            .with_inter_threads(1)
            .unwrap()
            .with_spin_control(false)
            .unwrap();
        ort::init().with_global_thread_pool(options).build().unwrap()
    } else {
        ort::init().build().unwrap()
    };
    let model = PathBuf::from(std::env::var(MODEL).unwrap());
    let saved = PathBuf::from(std::env::var(SAVED).unwrap());

    // Declared before the sessions: a mapped session borrows these bytes for its whole life.
    // SAFETY: the file is in the parent's private temporary directory and is not written again.
    let mapped =
        (load == "mapped").then(|| unsafe { memmap2::Mmap::map(&std::fs::File::open(&saved).unwrap()) }.unwrap());
    let weights = (prepack == "shared").then(PrepackedWeights::new);

    let started = web_time::Instant::now();
    let mut loaded = load_sessions(
        &environment,
        prepack,
        weights.as_ref(),
        mapped.as_deref(),
        &model,
        sessions,
    );
    let load_ms = started.elapsed().as_secs_f64() * 1e3;
    let started = web_time::Instant::now();
    let digest = run_concurrently(&mut loaded);
    let run_ms = started.elapsed().as_secs_f64() * 1e3;

    println!("\nREADY\t{load_ms:.0}\t{run_ms:.0}\t{:016x}", digest);
    let mut rest = Vec::new();
    std::io::stdin().read_to_end(&mut rest).unwrap();
}

/// `(resident, private)` MiB of a live process. Private is the physical footprint on macOS and
/// `Private_Dirty` on Linux: neither counts clean file-backed pages, which processes can share.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn memory_mib(pid: u32) -> (f64, f64) {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: `info` is writable storage of the layout the `RUSAGE_INFO_V2` flavor fills.
    let status = unsafe {
        libc::proc_pid_rusage(
            libc::c_int::try_from(pid).unwrap(),
            libc::RUSAGE_INFO_V2,
            info.as_mut_ptr().cast(),
        )
    };
    assert_eq!(status, 0, "proc_pid_rusage({pid})");
    // SAFETY: the call succeeded, so `info` is initialised.
    let info = unsafe { info.assume_init() };
    let mib = |bytes: u64| bytes as f64 / 1_048_576.0;
    (mib(info.ri_resident_size), mib(info.ri_phys_footprint))
}

#[cfg(not(target_os = "macos"))]
fn memory_mib(pid: u32) -> (f64, f64) {
    let rollup = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).unwrap();
    let field = |name: &str| {
        let line = rollup.lines().find_map(|line| line.strip_prefix(name)).unwrap();
        line.trim().trim_end_matches(" kB").parse::<f64>().unwrap() / 1024.0
    };
    (field("Rss:"), field("Private_Dirty:"))
}

fn thread_count(pid: u32) -> usize {
    if cfg!(target_os = "macos") {
        let output = Command::new("ps").args(["-M", &pid.to_string()]).output().unwrap();
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .count()
            .saturating_sub(1)
    } else {
        std::fs::read_dir(format!("/proc/{pid}/task")).unwrap().count()
    }
}

fn file_mib(path: &Path) -> f64 {
    std::fs::metadata(path).unwrap().len() as f64 / 1_048_576.0
}

/// Starts the processes of one layout, measures them while all are resident and prints its row.
fn measure_layout(layout: &Layout, model: &Path, saved: &Path) {
    let Layout {
        load,
        prepack,
        pool,
        sessions,
        processes,
    } = *layout;
    let mut children: Vec<_> = (0..processes)
        .map(|_| {
            let mut process = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST, "--ignored", "--nocapture"])
                .env(CHILD, format!("{load},{prepack},{pool},{sessions}"))
                .env(MODEL, model)
                .env(SAVED, saved)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let output = BufReader::new(process.stdout.take().unwrap());
            (process, output)
        })
        .collect();

    let reports: Vec<Vec<String>> = children
        .iter_mut()
        .map(|(_, output)| {
            output
                .lines()
                .map(Result::unwrap)
                .find_map(|line| {
                    line.strip_prefix("READY\t")
                        .map(|row| row.split('\t').map(str::to_string).collect())
                })
                .unwrap_or_else(|| panic!("{load}/{prepack}/{pool}: a child exited before reporting"))
        })
        .collect();

    let (mut resident, mut private, mut threads) = (0.0, 0.0, 0);
    for (process, _) in &children {
        let (process_resident, process_private) = memory_mib(process.id());
        resident += process_resident;
        private += process_private;
        threads += thread_count(process.id());
    }
    for (mut process, mut output) in children {
        drop(process.stdin.take());
        output.read_to_end(&mut Vec::new()).unwrap();
        assert!(
            process.wait().unwrap().success(),
            "{load}/{prepack}/{pool}: child failed"
        );
    }

    let slowest = |column: usize| {
        reports
            .iter()
            .map(|row| row[column].parse::<u64>().unwrap())
            .max()
            .unwrap_or_default()
    };
    let shared_file = if load == "mapped" { file_mib(saved) } else { 0.0 };
    println!(
        "{load}\t{prepack}\t{pool}\t{sessions}\t{processes}\t{resident:.0}\t{private:.0}\t{shared_file:.0}\t{threads}\t{}\t{}\t{}",
        slowest(0),
        slowest(1),
        reports[0][2]
    );
}

/// Resident memory, private memory, thread count, load time and concurrent run time of sessions of
/// one model, per layout in [`LAYOUTS`], each in fresh processes. ONNX Runtime is prebuilt, so the
/// memory columns do not depend on the Rust profile. Run:
///
/// ```text
/// XBERG_ORT_SESSION_BENCH_MODEL=/path/to/model.onnx cargo test -p xberg \
///   --features layout-detection --lib -- --ignored --nocapture resident_session_cost
/// ```
///
/// `XBERG_ORT_SESSION_BENCH_THREADS` sets the intra-op threads of each pool (default 8) and
/// `XBERG_ORT_SESSION_BENCH_RUNS` the inferences per session (default 3). `private_mib` and
/// `resident_mib` are summed over the processes of a layout; times are the slowest process.
/// `shared_file_mib` is the `.ort` file a mapped layout maps once for all of them.
#[test]
#[ignore = "measurement, not a check; run explicitly"]
fn resident_session_cost() {
    if let Ok(description) = std::env::var(CHILD) {
        child(&description);
        return;
    }
    let Ok(model) = std::env::var(MODEL) else {
        panic!("set {MODEL} to an ONNX model");
    };
    ensure_ort_runtime();
    let environment = ort::init().build().unwrap();
    let root = TempDir::new().unwrap();
    let saved = root.path().join("model.ort");
    save_ort_format(&environment, Path::new(&model), &saved);
    println!(
        "model {:.1} MiB, .ort {:.1} MiB, {} threads per pool, {} runs per session",
        file_mib(Path::new(&model)),
        file_mib(&saved),
        threads_per_pool(),
        runs_per_session()
    );
    println!(
        "load\tprepack\tpool\tsessions\tprocesses\tresident_mib\tprivate_mib\tshared_file_mib\tthreads\tload_ms\trun_ms\toutput"
    );

    for case in LAYOUTS {
        measure_layout(case, Path::new(&model), &saved);
    }
}
