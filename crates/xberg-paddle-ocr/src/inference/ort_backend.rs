//! Native ONNX Runtime backend (`ort`).
//!
//! Wraps an `ort` [`Session`] behind the runtime-neutral [`ModelBackend`] seam so the
//! rest of the crate speaks only in [`Tensor`]s; `ort` types are referenced only here
//! and in [`crate::base_net`]'s session-builder customization hook.

use std::path::Path;
use std::sync::{Mutex, OnceLock};

use ndarray::{ArrayD, IxDyn};
use ort::session::Session;
use ort::session::builder::{AutoDevicePolicy, GraphOptimizationLevel, SessionBuilder};
use ort::value::Tensor as OrtTensor;

use super::{ModelBackend, Tensor};
use crate::fork_safety::PidSession;
use crate::ocr_error::OcrError;

static ENVIRONMENT: OnceLock<ort::environment::Environment> = OnceLock::new();
static ENVIRONMENT_INIT: Mutex<()> = Mutex::new(());

/// Make this crate build its sessions under `environment` instead of creating its own.
///
/// ONNX Runtime permits one environment per process, so a host that also runs other `ort`
/// consumers must hand them all the same one. Returns `false` when this crate already holds an
/// environment (its own, or an earlier adoption), in which case `environment` is not used.
/// Call before the first model load.
pub fn adopt_environment(environment: &ort::environment::Environment) -> bool {
    ENVIRONMENT.set(environment.clone()).is_ok()
}

static SHARED_THREAD_POOL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether this crate adopted an environment backed by ONNX Runtime's shared global thread pool.
pub fn shared_thread_pool_active() -> bool {
    SHARED_THREAD_POOL.load(std::sync::atomic::Ordering::Acquire)
}

/// [`adopt_environment`] for an environment built with ONNX Runtime's global thread pool.
///
/// Sessions then compute on that pool, so this crate stops setting per-session thread counts and
/// spinning. Returns `false`, using nothing, when this crate already holds an environment.
pub fn adopt_environment_with_shared_thread_pool(environment: &ort::environment::Environment) -> bool {
    let adopted = adopt_environment(environment);
    if adopted {
        SHARED_THREAD_POOL.store(true, std::sync::atomic::Ordering::Release);
    }
    adopted
}

#[cfg(test)]
thread_local! {
    static APPLIED_THREADS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    static SPINNING_DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// ONNX Runtime session wrapper.
///
/// The session is held behind a [`Mutex`] because `ort`'s `Session::run` needs
/// `&mut self` while [`ModelBackend::run`] takes `&self`; the mutex serializes calls
/// so the backend stays `Send + Sync` without the raw-pointer cast the pre-seam code
/// used to work around this (borrowing `&self` as a mutable session pointer).
pub(crate) struct OrtBackend {
    session: Mutex<PidSession>,
}

impl OrtBackend {
    /// Build a session from ONNX bytes read into memory.
    ///
    /// Mirrors the pre-seam `BaseNet::init_model_from_memory` exactly, including its
    /// `catch_unwind` guard around session construction (ONNX Runtime's native
    /// library can panic on a malformed model): the session always gets
    /// `num_thread` intra-op threads and one inter-op thread; `builder_fn` then customizes
    /// the builder (it replaces only the `All` graph optimization default).
    pub(crate) fn load(
        model_bytes: &[u8],
        num_thread: usize,
        builder_fn: Option<fn(SessionBuilder) -> Result<SessionBuilder, ort::Error>>,
    ) -> Result<Self, OcrError> {
        Self::build(num_thread, builder_fn, |builder| {
            builder.commit_from_memory(model_bytes)
        })
    }

    /// Build a session from an ONNX file that ONNX Runtime reads itself.
    ///
    /// The same session [`Self::load`] builds from the file's bytes. Parsing a buffer keeps the
    /// whole file in memory beside ONNX Runtime's own copy of the model until the session is
    /// built; here the parser streams the file, so the model is never held twice.
    pub(crate) fn load_file(
        model_path: &Path,
        num_thread: usize,
        builder_fn: Option<fn(SessionBuilder) -> Result<SessionBuilder, ort::Error>>,
    ) -> Result<Self, OcrError> {
        Self::build(num_thread, builder_fn, |builder| builder.commit_from_file(model_path))
    }

    fn build(
        num_thread: usize,
        builder_fn: Option<fn(SessionBuilder) -> Result<SessionBuilder, ort::Error>>,
        commit: impl FnOnce(&mut SessionBuilder) -> Result<Session, ort::Error>,
    ) -> Result<Self, OcrError> {
        let session = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut builder = Self::session_builder(num_thread, builder_fn)?;
            commit(&mut builder).map_err(OcrError::from)
        }))
        .map_err(|_| OcrError::inference("ORT session initialization panicked"))??;
        Ok(Self {
            session: Mutex::new(PidSession::new(session)),
        })
    }

    fn environment() -> Result<&'static ort::environment::Environment, OcrError> {
        if let Some(environment) = ENVIRONMENT.get() {
            return Ok(environment);
        }
        // ONNX Runtime allows one environment per process, so a second concurrent `build()`
        // would fail rather than merely duplicate work; serialize the first creation. ~keep
        let _init = ENVIRONMENT_INIT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(environment) = ENVIRONMENT.get() {
            return Ok(environment);
        }
        let environment = ort::init().build()?;
        Ok(ENVIRONMENT.get_or_init(|| environment))
    }

    /// Thread limits are set before `builder_fn` runs so a custom builder (execution-provider
    /// registration) cannot leave the session on ONNX Runtime's automatic thread pools.
    ///
    /// Intra-op spinning is off because idle ONNX Runtime workers otherwise busy-wait between
    /// operators and take CPU from the host's own worker threads. The single inter-op thread
    /// runs no pool in sequential execution, so it has nothing to spin.
    fn apply_thread_limits(builder: SessionBuilder, num_thread: usize) -> Result<SessionBuilder, OcrError> {
        if SHARED_THREAD_POOL.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(builder);
        }
        #[cfg(test)]
        APPLIED_THREADS.with(|cell| cell.set(Some(num_thread)));
        let builder = builder
            .with_intra_threads(num_thread)
            .map_err(|e| OcrError::from(ort::Error::new(e.message())))?
            .with_inter_threads(1)
            .map_err(|e| OcrError::from(ort::Error::new(e.message())))?
            .with_intra_op_spinning(false)
            .map_err(|e| OcrError::from(ort::Error::new(e.message())))?;
        #[cfg(test)]
        SPINNING_DISABLED.with(|cell| cell.set(true));
        Ok(builder)
    }

    fn session_builder(
        num_thread: usize,
        builder_fn: Option<fn(SessionBuilder) -> Result<SessionBuilder, ort::Error>>,
    ) -> Result<SessionBuilder, OcrError> {
        // ORT auto-registers CoreML on macOS by default. Keep provider selection
        // in the caller's hook, with CPU as the fallback. ~keep
        let builder = Session::builder(Self::environment()?)?
            .with_auto_device(AutoDevicePolicy::PreferCPU)
            .map_err(|error| OcrError::from(ort::Error::new(error.message())))?;
        let builder = Self::apply_thread_limits(builder, num_thread)?;
        let builder = match builder_fn {
            Some(custom) => custom(builder)?,
            None => builder
                .with_optimization_level(GraphOptimizationLevel::All)
                .map_err(|e| OcrError::from(ort::Error::new(e.message())))?,
        };

        Ok(builder)
    }
}

impl ModelBackend for OrtBackend {
    fn name(&self) -> &str {
        "ort"
    }

    fn run(&self, input: Tensor) -> Result<Tensor, OcrError> {
        let (shape, data) = input_buffer(input);
        let value = OrtTensor::from_array((shape, data))?;

        // A panic in a prior `run` poisons the mutex; recover the guard so one bad ~keep
        // call does not permanently brick every later inference on this backend. ~keep
        let mut session = self.session.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        #[cfg(target_os = "linux")]
        crate::memory_proof::detector_session("ort_begin");
        let outputs = session.run(ort::inputs![value])?;
        #[cfg(target_os = "linux")]
        crate::memory_proof::detector_session("ort_end");

        let output = outputs
            .values()
            .next()
            .ok_or_else(|| OcrError::inference("ONNX Runtime returned no output tensor"))?;
        let (out_shape, out_data) = output.try_extract_tensor::<f32>()?;
        array_from_output(out_shape, out_data)
    }

    fn custom_metadata(&self, key: &str) -> Option<String> {
        let session = self.session.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        session.metadata().ok()?.custom(key)
    }
}

/// Move a tensor's backing buffer out in row-major order, copy-free when possible.
///
/// A standard-layout tensor whose buffer starts at offset 0 and is sized to the shape
/// has that buffer taken by move (the common case, copy-free). Any other layout -- a
/// nonzero offset, an over-long backing buffer, or a transposed view -- is
/// materialized into a fresh contiguous buffer. Either way the returned [`Vec`]
/// matches the tensor's logical `iter().copied()` order.
fn input_buffer(input: Tensor) -> (Vec<i64>, Vec<f32>) {
    let shape = shape_to_i64(input.shape());
    let element_count: usize = input.shape().iter().product();
    if input.is_standard_layout() {
        let (data, offset) = input.into_raw_vec_and_offset();
        let start = offset.unwrap_or(0);
        if start == 0 && data.len() == element_count {
            return (shape, data);
        }
        return (shape, data.into_iter().skip(start).take(element_count).collect());
    }
    let (data, _) = input.as_standard_layout().into_owned().into_raw_vec_and_offset();
    (shape, data)
}

/// Convert an ndarray shape (`&[usize]`) to the `i64` dims `ort` expects.
fn shape_to_i64(shape: &[usize]) -> Vec<i64> {
    shape.iter().map(|&dim| dim as i64).collect()
}

/// Rebuild an owned [`Tensor`] from an `ort` output shape and its data slice.
///
/// The output shape is preserved exactly; a mismatch between the declared shape and
/// the data length is surfaced as an [`OcrError::Inference`].
fn array_from_output(dims: &[i64], data: &[f32]) -> Result<Tensor, OcrError> {
    if let Some(&negative) = dims.iter().find(|&&dim| dim < 0) {
        return Err(OcrError::inference(format!(
            "ONNX Runtime returned a negative output dimension {negative} in shape {dims:?}"
        )));
    }
    let shape: Vec<usize> = dims.iter().map(|&dim| dim as usize).collect();
    ArrayD::from_shape_vec(IxDyn(&shape), data.to_vec()).map_err(|error| OcrError::Inference {
        message: format!(
            "ONNX Runtime output shape {dims:?} does not match {} elements",
            data.len()
        ),
        source: Some(Box::new(error)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity_builder(builder: SessionBuilder) -> Result<SessionBuilder, ort::Error> {
        Ok(builder)
    }

    /// GH#2649: a custom builder replaced the default recipe, leaving thread pools automatic.
    #[test]
    fn custom_builder_still_receives_the_thread_limit() {
        APPLIED_THREADS.with(|cell| cell.set(None));
        OrtBackend::session_builder(3, Some(identity_builder)).expect("session builder");
        assert_eq!(APPLIED_THREADS.with(|cell| cell.get()), Some(3));
    }

    fn assert_ort_source(error: &OcrError) {
        let OcrError::Inference {
            source: Some(source), ..
        } = error
        else {
            panic!("expected an inference error with a source: {error:?}");
        };
        assert!(source.downcast_ref::<ort::Error>().is_some(), "{error:?}");
    }

    #[test]
    fn a_file_that_is_not_a_model_fails_to_load_like_its_bytes_do() {
        let dir = tempfile::tempdir().expect("private scratch directory");
        let path = dir.path().join("not-a-model.onnx");
        std::fs::write(&path, b"not an ONNX model").expect("write the scratch file");

        let from_file = OrtBackend::load_file(&path, 1, None).err();
        let from_memory = OrtBackend::load(b"not an ONNX model", 1, None).err();

        for error in [from_file, from_memory] {
            let error = error.expect("garbage is not a model");
            assert_ort_source(&error);
        }
    }

    #[test]
    fn a_missing_model_file_fails_to_load() {
        let dir = tempfile::tempdir().expect("private scratch directory");
        let error = OrtBackend::load_file(&dir.path().join("missing.onnx"), 1, None)
            .err()
            .expect("a missing file is not a model");

        assert_ort_source(&error);
    }

    #[test]
    fn custom_builder_still_runs_without_intra_op_spinning() {
        SPINNING_DISABLED.with(|cell| cell.set(false));
        OrtBackend::session_builder(3, Some(identity_builder)).expect("session builder");
        assert!(SPINNING_DISABLED.with(|cell| cell.get()));
    }

    #[test]
    fn shape_to_i64_converts_dims() {
        assert_eq!(shape_to_i64(&[1, 3, 64, 128]), vec![1_i64, 3, 64, 128]);
    }

    #[test]
    fn shape_to_i64_handles_empty_shape() {
        assert_eq!(shape_to_i64(&[]), Vec::<i64>::new());
    }

    #[test]
    fn array_from_output_preserves_shape() {
        let data = [1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0];
        let array = array_from_output(&[1, 2, 3], &data).expect("shape matches element count");
        assert_eq!(array.shape(), &[1, 2, 3]);
        assert_eq!(array.iter().copied().collect::<Vec<_>>(), data);
    }

    #[test]
    fn array_from_output_errors_on_length_mismatch() {
        let error = array_from_output(&[2, 2], &[1.0_f32, 2.0, 3.0]).expect_err("length mismatch must fail");
        assert!(matches!(error, OcrError::Inference { .. }));
    }

    #[test]
    fn array_from_output_errors_on_negative_dimension() {
        let error = array_from_output(&[-1, 2], &[1.0_f32, 2.0]).expect_err("negative dimension must fail");
        assert!(matches!(error, OcrError::Inference { .. }));
    }

    #[test]
    fn input_buffer_preserves_row_major_order_for_standard_layout() {
        let expected: Vec<f32> = (0..8).map(|value| value as f32).collect();
        let input = ArrayD::from_shape_vec(IxDyn(&[1, 2, 2, 2]), expected.clone()).expect("build the tensor");
        let manual: Vec<f32> = input.iter().copied().collect();

        let (shape, data) = input_buffer(input);

        assert_eq!(shape, vec![1_i64, 2, 2, 2]);
        assert_eq!(data, manual);
        assert_eq!(data, expected);
    }

    #[test]
    fn input_buffer_matches_iter_order_for_non_standard_layout() {
        let base = ArrayD::from_shape_vec(IxDyn(&[2, 3]), (0..6).map(|value| value as f32).collect())
            .expect("build the tensor");
        let transposed = base.t().into_owned();
        assert!(
            !transposed.is_standard_layout(),
            "transpose must be non-standard layout"
        );
        let manual: Vec<f32> = transposed.iter().copied().collect();

        let (shape, data) = input_buffer(transposed);

        assert_eq!(shape, vec![3_i64, 2]);
        assert_eq!(data, manual);
    }

    #[test]
    fn input_buffer_slices_standard_layout_with_nonzero_offset() {
        use ndarray::{Axis, Slice};
        let mut base = ArrayD::from_shape_vec(IxDyn(&[3, 2]), (0..6).map(|value| value as f32).collect())
            .expect("build the tensor");
        base.slice_axis_inplace(Axis(0), Slice::from(1..));
        assert!(base.is_standard_layout(), "the sliced array must stay standard layout");
        let manual: Vec<f32> = base.iter().copied().collect();

        let (shape, data) = input_buffer(base);

        assert_eq!(shape, vec![2_i64, 2]);
        assert_eq!(
            data, manual,
            "must return the logical elements, not the full backing buffer"
        );
    }
}
