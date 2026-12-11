//! A process that forks after using xberg can keep extracting in the child (GH#3849).
//!
//! `fork(2)` leaves only the forking thread in the child, so the global Rayon pool the parent
//! built has no workers there. A child must neither hang on it nor fail for a format that never
//! touches it.

#![cfg(unix)]
#![allow(unsafe_code)] // ~keep: fork, alarm, _exit and waitpid have no safe wrapper in this crate

mod helpers;

use std::sync::Mutex;

use helpers::extract_bytes_document_blocking;
#[cfg(feature = "pdf")]
use helpers::{get_test_file_path, skip_if_missing};
use xberg::ExtractionConfig;

#[cfg(feature = "pdf")]
const PDF_FIXTURE: &str = "pdf/program_design_in_the_unix_environment.pdf";
const CHILD_DEADLINE_SECONDS: libc::c_uint = 120;
const CHILD_OK: i32 = 0;
const CHILD_EXTRACTION_FAILED: i32 = 11;
const CHILD_WRONG_CONTENT: i32 = 12;
const CHILD_PANICKED: i32 = 13;

/// Forking while another test thread is inside xberg could copy a lock it holds into the child,
/// so the tests in this binary fork one at a time.
static FORK_LOCK: Mutex<()> = Mutex::new(());

/// Run `child` in a forked process and return its exit code, failing the test when it hangs or
/// crashes.
fn exit_code_of_forked(child: impl FnOnce() -> i32) -> i32 {
    // SAFETY: the child runs `child` and leaves through `_exit`; a hang is cut off by `alarm`.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork failed");
    if pid == 0 {
        // SAFETY: `alarm` only arms a timer; SIGALRM ends a child that hangs.
        unsafe { libc::alarm(CHILD_DEADLINE_SECONDS) };
        // A panic must not unwind into the test harness, which belongs to the parent.
        let code = std::panic::catch_unwind(std::panic::AssertUnwindSafe(child)).unwrap_or(CHILD_PANICKED);
        // SAFETY: `_exit` skips the test harness's atexit handlers, which belong to the parent.
        unsafe { libc::_exit(code) };
    }
    let mut status = 0;
    // SAFETY: `pid` is the child forked above and `status` is a valid out pointer.
    let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
    assert_eq!(waited, pid, "waitpid failed");
    assert!(
        libc::WIFEXITED(status),
        "child hung or crashed (signal {})",
        libc::WTERMSIG(status)
    );
    libc::WEXITSTATUS(status)
}

/// No result cache, so the child really extracts instead of reading the parent's result.
fn uncached_config() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        ..ExtractionConfig::default()
    }
}

/// Extract the PDF fixture in this process, which builds and uses the global Rayon pool.
#[cfg(feature = "pdf")]
fn extract_pdf(pdf: &[u8], config: &ExtractionConfig) -> String {
    extract_bytes_document_blocking(pdf, "application/pdf", config)
        .expect("PDF extraction")
        .content
}

#[test]
fn a_child_forked_after_extraction_extracts_plain_text() {
    let _serial = FORK_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let config = uncached_config();
    let parent = extract_bytes_document_blocking(b"parent text", "text/plain", &config).expect("parent extraction");
    assert_eq!(parent.content.trim(), "parent text");
    #[cfg(feature = "pdf")]
    if !skip_if_missing(PDF_FIXTURE) {
        let pdf = std::fs::read(get_test_file_path(PDF_FIXTURE)).expect("read the PDF fixture");
        assert!(!extract_pdf(&pdf, &config).trim().is_empty(), "parent PDF content");
    }

    let code = exit_code_of_forked(
        || match extract_bytes_document_blocking(b"child text", "text/plain", &config) {
            Ok(document) if document.content.trim() == "child text" => CHILD_OK,
            Ok(_) => CHILD_WRONG_CONTENT,
            Err(_) => CHILD_EXTRACTION_FAILED,
        },
    );
    assert_eq!(code, CHILD_OK, "child exit code");
}

#[cfg(feature = "pdf")]
#[test]
fn a_child_forked_after_pdf_extraction_extracts_the_pdf_on_its_own_pool() {
    if skip_if_missing(PDF_FIXTURE) {
        return;
    }
    let _serial = FORK_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let pdf = std::fs::read(get_test_file_path(PDF_FIXTURE)).expect("read the PDF fixture");
    let config = uncached_config();
    let parent = extract_pdf(&pdf, &config);
    assert!(!parent.trim().is_empty(), "parent PDF content");

    let code = exit_code_of_forked(
        || match extract_bytes_document_blocking(&pdf, "application/pdf", &config) {
            Ok(document) if document.content == parent => CHILD_OK,
            Ok(_) => CHILD_WRONG_CONTENT,
            Err(_) => CHILD_EXTRACTION_FAILED,
        },
    );
    assert_eq!(code, CHILD_OK, "child exit code");
}
