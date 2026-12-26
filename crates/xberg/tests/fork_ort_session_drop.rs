//! Dropping an inherited ONNX Runtime session in a forked child must not hang (GH#3849).
//!
//! On Linux an inherited ORT session destructor waits on the parent's dead threads and hangs
//! without the pid-owned leak handling. A real `fork(2)` child drops a session-backed engine and
//! must exit within the alarm deadline.

#![cfg(all(unix, feature = "layout-detection"))]
#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![allow(unsafe_code)] // ~keep: fork, alarm, _exit and waitpid have no safe wrapper in this crate

mod helpers;

use xberg::layout::LayoutEngine;

const CHILD_DEADLINE_SECONDS: libc::c_uint = 60;
const CHILD_OK: i32 = 0;
const CHILD_PANICKED: i32 = 22;

fn varint(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn pb_bytes(tag: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    varint((tag << 3) | 2, &mut out);
    varint(payload.len() as u64, &mut out);
    out.extend_from_slice(payload);
    out
}

fn pb_varint(tag: u64, value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    varint(tag << 3, &mut out);
    varint(value, &mut out);
    out
}

fn value_info(name: &str, width: u64) -> Vec<u8> {
    let dim_n = pb_bytes(1, &pb_bytes(2, b"N"));
    let dim_w = pb_bytes(1, &pb_varint(1, width));
    let shape = [dim_n, dim_w].concat();
    let tensor = [pb_varint(1, 1), pb_bytes(2, &shape)].concat();
    let type_proto = pb_bytes(1, &tensor);
    [pb_bytes(1, name.as_bytes()), pb_bytes(2, &type_proto)].concat()
}

fn node(op: &str, inputs: &[&str], output: &str, name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for input in inputs {
        out.extend(pb_bytes(1, input.as_bytes()));
    }
    out.extend(pb_bytes(2, output.as_bytes()));
    out.extend(pb_bytes(3, name.as_bytes()));
    out.extend(pb_bytes(4, op.as_bytes()));
    out
}

/// `Y = (X + X) * (X + X) + X` over `[N, width]` floats: a tiny valid ONNX graph.
fn tiny_model_bytes(width: u64) -> Vec<u8> {
    let graph = [
        pb_bytes(1, &node("Add", &["X", "X"], "A", "add0")),
        pb_bytes(1, &node("Mul", &["A", "A"], "B", "mul0")),
        pb_bytes(1, &node("Add", &["B", "X"], "Y", "add1")),
        pb_bytes(2, b"tiny"),
        pb_bytes(11, &value_info("X", width)),
        pb_bytes(12, &value_info("Y", width)),
    ]
    .concat();
    [pb_varint(1, 8), pb_bytes(8, &pb_varint(2, 13)), pb_bytes(7, &graph)].concat()
}

#[test]
fn a_forked_child_drops_an_inherited_ort_session_without_hanging() {
    let bytes = tiny_model_bytes(4);
    let engine = match LayoutEngine::from_rtdetr_bytes(&bytes, None) {
        Ok(engine) => engine,
        Err(error) if error.to_string().contains("ONNX Runtime") => {
            helpers::require_or_skip("XBERG_REQUIRE_ORT", &format!("ONNX Runtime ({error})"));
            return;
        }
        Err(error) => panic!("failed to load the tiny layout model: {error}"),
    };

    // SAFETY: the child only drops the engine and leaves through `_exit`; `alarm` bounds a hang.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork failed");
    if pid == 0 {
        // SAFETY: arms the watchdog alarm for the child.
        unsafe { libc::alarm(CHILD_DEADLINE_SECONDS) };
        let code = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(engine)))
            .map(|()| CHILD_OK)
            .unwrap_or(CHILD_PANICKED);
        // SAFETY: skip the parent test harness's atexit handlers.
        unsafe { libc::_exit(code) };
    }
    let mut status = 0;
    // SAFETY: `pid` is the child above and `status` is a valid out pointer.
    let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
    assert_eq!(waited, pid, "waitpid failed");
    assert!(
        libc::WIFEXITED(status),
        "child hung or crashed (signal {})",
        libc::WTERMSIG(status)
    );
    assert_eq!(libc::WEXITSTATUS(status), CHILD_OK, "child exit code");
    drop(engine);
}

#[cfg(feature = "auto-rotate")]
#[test]
fn a_forked_child_drops_an_inherited_orientation_detector_without_hanging() {
    use image::ImageEncoder as _;

    let bytes = tiny_model_bytes(4);
    let detector = xberg::doc_orientation::DocOrientationDetector::from_bytes(bytes, None);
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&vec![255_u8; 256 * 256 * 3], 256, 256, image::ExtendedColorType::Rgb8)
        .expect("encode PNG");
    if let Err(error) = detector.detect_image_bytes(&png)
        && error.to_string().contains("ONNX Runtime")
    {
        helpers::require_or_skip("XBERG_REQUIRE_ORT", &format!("ONNX Runtime ({error})"));
        return;
    }

    // SAFETY: the child only drops the detector and leaves through `_exit`; `alarm` bounds a hang.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork failed");
    if pid == 0 {
        // SAFETY: arms the watchdog alarm for the child.
        unsafe { libc::alarm(CHILD_DEADLINE_SECONDS) };
        let code = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(detector)))
            .map(|()| CHILD_OK)
            .unwrap_or(CHILD_PANICKED);
        // SAFETY: skip the parent test harness's atexit handlers.
        unsafe { libc::_exit(code) };
    }
    let mut status = 0;
    // SAFETY: `pid` is the child above and `status` is a valid out pointer.
    let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
    assert_eq!(waited, pid, "waitpid failed");
    assert!(
        libc::WIFEXITED(status),
        "child hung or crashed (signal {})",
        libc::WTERMSIG(status)
    );
    assert_eq!(libc::WEXITSTATUS(status), CHILD_OK, "child exit code");
    drop(detector);
}
