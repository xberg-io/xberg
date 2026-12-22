//! The bounded PDF render entry point works inside a caller-owned killable worker process, which
//! the caller can terminate at its wall-clock deadline because synchronous PDF work ignores an
//! awaiting thread's timeout.

#![cfg(feature = "pdf")]

use std::num::NonZeroUsize;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use xberg::pdf::render::{
    BoundedPdfRenderSession, PdfPageRenderLimits, PdfRenderSessionLimits, render_pdf_page_to_png_with_limits,
};

const WORKER_ROOT: &str = "XBERG_PDF_BOUNDED_RENDER_WORKER_ROOT";
const WORKER_OUTPUT: &str = "XBERG_PDF_BOUNDED_RENDER_WORKER_OUTPUT";
const SLOW_WORKER_ROOT: &str = "XBERG_PDF_BOUNDED_RENDER_SLOW_WORKER_ROOT";

/// A minimal valid one-page PDF with a 612 x 792 point MediaBox.
fn minimal_pdf() -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"%PDF-1.4\n");
    let obj1 = buf.len();
    buf.extend_from_slice(b"1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n");
    let obj2 = buf.len();
    buf.extend_from_slice(b"2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1>>\nendobj\n");
    let obj3 = buf.len();
    buf.extend_from_slice(b"3 0 obj\n<</Type /Page /MediaBox [0 0 612 792] /Parent 2 0 R>>\nendobj\n");
    let xref = buf.len();
    buf.extend_from_slice(b"xref\n0 4\n");
    buf.extend_from_slice(b"0000000000 65535 f \n");
    buf.extend_from_slice(format!("{obj1:010} 00000 n \n").as_bytes());
    buf.extend_from_slice(format!("{obj2:010} 00000 n \n").as_bytes());
    buf.extend_from_slice(format!("{obj3:010} 00000 n \n").as_bytes());
    buf.extend_from_slice(b"trailer\n<</Size 4 /Root 1 0 R>>\n");
    buf.extend_from_slice(format!("startxref\n{xref}\n%%EOF\n").as_bytes());
    buf
}

fn page_limits(input_len: usize) -> PdfPageRenderLimits {
    PdfPageRenderLimits {
        max_input_bytes: NonZeroUsize::new(input_len).unwrap(),
        max_raster_working_bytes: NonZeroUsize::new(32 * 1024 * 1024).unwrap(),
        max_output_bytes: NonZeroUsize::new(1024 * 1024).unwrap(),
    }
}

mod worker {
    use super::*;

    #[test]
    #[ignore = "run in an isolated subprocess by its parent test"]
    fn renders_one_page_and_passes_the_bounded_session_contract() {
        let Some(root) = xberg_child_test::child_test_root(WORKER_ROOT) else {
            return;
        };
        let pdf = std::fs::read(root.join("input.pdf")).expect("read worker input");
        let output = std::env::var_os(WORKER_OUTPUT).expect("worker output path");
        let png = render_pdf_page_to_png_with_limits(&pdf, 0, Some(72), None, page_limits(pdf.len()))
            .expect("bounded worker renders one ordinary PNG");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        std::fs::write(output, &png).expect("write worker PNG");

        let session = BoundedPdfRenderSession::open(
            &pdf,
            None,
            PdfRenderSessionLimits {
                page: page_limits(pdf.len()),
                max_pages: NonZeroUsize::new(1).unwrap(),
                max_raster_edge: std::num::NonZeroU32::new(1024).unwrap(),
                max_raster_pixels: std::num::NonZeroU64::new(1024 * 1024).unwrap(),
            },
        )
        .expect("bounded session opens");
        assert_eq!(session.page_count(), 1);
        assert_eq!(session.render_page_to_png(0, Some(72)).expect("session page"), png);
    }
}

#[test]
fn bounded_render_worker_process_renders_one_page() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("input.pdf"), minimal_pdf()).expect("write input PDF");
    let output = dir.path().join("output.png");
    xberg_child_test::run_child_test(
        "worker::renders_one_page_and_passes_the_bounded_session_contract",
        WORKER_ROOT,
        dir.path(),
        |command| {
            command.env(WORKER_OUTPUT, &output);
        },
    );
    let png = std::fs::read(&output).expect("read child PNG");
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert!(png.len() > 8);
}

mod slow_worker {
    #[test]
    #[ignore = "run in an isolated subprocess and killed at the caller deadline"]
    fn blocks_synchronously() {
        if xberg_child_test::child_test_root(super::SLOW_WORKER_ROOT).is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

#[test]
fn caller_can_kill_a_synchronous_worker_at_its_wall_clock_deadline() {
    let mut child = Command::new(std::env::current_exe().expect("current test binary"))
        .arg("--exact")
        .arg("slow_worker::blocks_synchronously")
        .arg("--ignored")
        .arg("--nocapture")
        .arg("--test-threads=1")
        .env(SLOW_WORKER_ROOT, "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn slow worker");
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        if let Some(status) = child.try_wait().expect("poll worker") {
            panic!("slow worker exited before the caller deadline: {status}");
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill().expect("kill the worker process");
    let killed_at = Instant::now();
    let status = child.wait().expect("reap the killed worker");
    assert!(!status.success(), "a killed worker must not report success: {status}");
    assert!(
        killed_at.duration_since(deadline) < Duration::from_secs(5),
        "kill and reap must complete promptly after the deadline"
    );
}
