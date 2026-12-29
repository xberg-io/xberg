//! Repeatable throughput and RSS measurement of the production ONNX session pool.
//!
//! Run explicitly against a real ONNX model (an embedding model works well):
//!
//! ```text
//! XBERG_ORT_POOL_BENCH_MODEL=/path/to/model.onnx cargo test -p xberg \
//!   --features embeddings,ort-bundled --lib -- --ignored --nocapture pooled_session_throughput_rss
//! ```
//!
//! Each sessions-per-model count in `XBERG_ORT_POOL_BENCH_SESSIONS` (default `1,2,4`) runs in a
//! fresh child process so RSS is independent, builds the pool through
//! [`super::build_session_pool`], runs `XBERG_ORT_POOL_BENCH_WORKERS` concurrent callers (default
//! 4) each executing `XBERG_ORT_POOL_BENCH_RUNS` inferences (default 5), and reports load time,
//! steady RSS before and after the run, and requests per second. `XBERG_ORT_POOL_BENCH_DYNAMIC_DIM`
//! (default 16) sizes dynamic input axes other than batch.

use std::borrow::Cow;
use std::path::Path;
use std::process::Command;
use web_time::Instant;

use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, Tensor, TensorElementType, ValueType};

const MODEL: &str = "XBERG_ORT_POOL_BENCH_MODEL";
const SESSIONS: &str = "XBERG_ORT_POOL_BENCH_SESSIONS";
const WORKERS: &str = "XBERG_ORT_POOL_BENCH_WORKERS";
const RUNS: &str = "XBERG_ORT_POOL_BENCH_RUNS";
const DYNAMIC_DIM: &str = "XBERG_ORT_POOL_BENCH_DYNAMIC_DIM";
const CHILD: &str = "XBERG_ORT_POOL_BENCH_CHILD";

struct InputSpec {
    name: String,
    shape: Vec<usize>,
    values: InputValues,
}

#[derive(Clone)]
enum InputValues {
    F32(Vec<f32>),
    F64(Vec<f64>),
    I32(Vec<i32>),
    I64(Vec<i64>),
    U8(Vec<u8>),
}

impl InputValues {
    fn into_tensor(self, shape: Vec<usize>) -> DynValue {
        match self {
            Self::F32(data) => Tensor::from_array((shape, data))
                .expect("benchmark input tensor")
                .into_dyn(),
            Self::F64(data) => Tensor::from_array((shape, data))
                .expect("benchmark input tensor")
                .into_dyn(),
            Self::I32(data) => Tensor::from_array((shape, data))
                .expect("benchmark input tensor")
                .into_dyn(),
            Self::I64(data) => Tensor::from_array((shape, data))
                .expect("benchmark input tensor")
                .into_dyn(),
            Self::U8(data) => Tensor::from_array((shape, data))
                .expect("benchmark input tensor")
                .into_dyn(),
        }
    }
}

fn dynamic_dim() -> usize {
    std::env::var(DYNAMIC_DIM)
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|&value| value > 0)
        .unwrap_or(16)
}

fn input_specs(session: &Session) -> Vec<InputSpec> {
    session
        .inputs()
        .iter()
        .map(|input| {
            let ValueType::Tensor { ty, shape, .. } = input.dtype() else {
                panic!("{}: benchmark expects a tensor input", input.name());
            };
            let shape: Vec<usize> = shape
                .iter()
                .enumerate()
                .map(|(axis, &dim)| match (dim, axis) {
                    (dim, _) if dim > 0 => dim as usize,
                    (_, 0) => 1,
                    _ => dynamic_dim(),
                })
                .collect();
            let length = shape.iter().product::<usize>();
            let values = match ty {
                TensorElementType::Float32 => {
                    InputValues::F32((0..length).map(|index| (index % 251) as f32 / 251.0).collect())
                }
                TensorElementType::Float64 => {
                    InputValues::F64((0..length).map(|index| (index % 251) as f64 / 251.0).collect())
                }
                TensorElementType::Int32 => InputValues::I32(vec![1; length]),
                TensorElementType::Int64 => InputValues::I64(vec![1; length]),
                TensorElementType::Uint8 => InputValues::U8(vec![0; length]),
                other => panic!("{}: benchmark does not build input type {other}", input.name()),
            };
            InputSpec {
                name: input.name().to_string(),
                shape,
                values,
            }
        })
        .collect()
}

fn run_once(pool: &crate::inference::ort::onnx::SessionPool, specs: &[InputSpec]) {
    let inputs: Vec<(Cow<'static, str>, SessionInputValue<'static>)> = specs
        .iter()
        .map(|spec| {
            let value = spec.values.clone().into_tensor(spec.shape.clone());
            (Cow::Owned(spec.name.clone()), SessionInputValue::from(value))
        })
        .collect();
    let mut session = pool.acquire();
    let outputs = session.run(inputs).expect("benchmark inference must succeed");
    let _ = std::hint::black_box(outputs.len());
}

fn rss_kb() -> u64 {
    let output = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&output.stdout).trim().parse().expect("ps RSS")
}

fn parse_env(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|&value| value > 0)
        .unwrap_or(default)
}

fn child(count: usize) {
    let model = std::env::var(MODEL).expect("model path");
    let model = Path::new(&model);
    let ort = crate::inference::discovery::test_ort_environment("pooled_session_throughput_rss");
    assert!(ort.is_some(), "ONNX Runtime is not available for the pool benchmark");
    crate::set_ort_sessions_per_model(i32::try_from(count).unwrap_or(i32::MAX));
    let clamped = crate::ort_sessions_per_model();
    let accel = crate::core::config::acceleration::AccelerationConfig {
        provider: crate::core::config::acceleration::ExecutionProviderType::Cpu,
        device_id: 0,
    };
    let error = |message: String| crate::XbergError::embedding(message);
    let started = Instant::now();
    let pool = super::build_session_pool(model, Some(&accel), error).expect("pool must build");
    let load_ms = started.elapsed().as_secs_f64() * 1e3;
    let pool_len = pool.len();
    let shared_initializers = pool.shared_initializer_count();
    let prepacked = pool.prepacked_weights().is_some();
    let specs = {
        let session = pool.acquire();
        input_specs(&session)
    };
    for _ in 0..pool.len() {
        run_once(&pool, &specs);
    }
    let rss_load = rss_kb();
    let workers = parse_env(WORKERS, 4);
    let runs = parse_env(RUNS, 5);
    let started = Instant::now();
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    for _ in 0..runs {
                        run_once(&pool, &specs);
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().expect("benchmark worker panicked");
        }
    });
    let run_ms = started.elapsed().as_secs_f64() * 1e3;
    let rss_after = rss_kb();
    let requests = workers * runs;
    let requests_per_second = requests as f64 / (run_ms / 1e3);
    println!(
        "RESULT\t{count}\t{clamped}\t{pool_len}\t{workers}\t{runs}\t{shared_initializers}\t{prepacked}\t{rss_load}\t{rss_after}\t{load_ms:.0}\t{run_ms:.0}\t{requests_per_second:.1}"
    );
}

#[test]
#[ignore = "measurement, not a check; run explicitly"]
fn pooled_session_throughput_rss() {
    if let Ok(count) = std::env::var(CHILD) {
        child(count.parse().expect("child session count"));
        return;
    }
    let model = std::env::var(MODEL).unwrap_or_else(|_| panic!("set {MODEL} to an ONNX model path"));
    let model_size_mib = std::fs::metadata(&model)
        .map(|metadata| metadata.len() as f64 / 1_048_576.0)
        .unwrap_or_default();
    let counts: Vec<usize> = std::env::var(SESSIONS)
        .ok()
        .map(|value| {
            value
                .split(',')
                .map(|part| part.trim().parse().expect("session count"))
                .collect()
        })
        .unwrap_or_else(|| vec![1, 2, 4]);
    let module = module_path!();
    let module = module.strip_prefix("xberg::").unwrap_or(module);
    let exact = format!("{module}::pooled_session_throughput_rss");
    println!(
        "model {model} ({model_size_mib:.1} MiB), dynamic dims {}, counts {counts:?}",
        dynamic_dim()
    );
    println!(
        "requested_sessions\tclamped_sessions\tpool_sessions\tworkers\truns\tshared_initializers\tprepacked\trss_load_kb\trss_after_run_kb\tload_ms\trun_ms\trequests_per_sec"
    );
    for count in counts {
        let output = Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", &exact, "--ignored", "--nocapture", "--test-threads=1"])
            .env(CHILD, count.to_string())
            .env(MODEL, &model)
            .output()
            .expect("spawn pool benchmark child");
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() {
            panic!(
                "pool benchmark child for {count} sessions failed:\n{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let row = stdout
            .lines()
            .find_map(|line| line.split_once("RESULT\t").map(|(_, row)| row.to_owned()))
            .unwrap_or_else(|| panic!("child for {count} sessions printed no RESULT:\n{stdout}"));
        println!("{row}");
    }
}
