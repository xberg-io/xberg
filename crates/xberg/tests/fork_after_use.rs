//! A process that forks after using xberg gets an error from the child, not a hang (GH#3849).
//!
//! `fork(2)` leaves only the forking thread in the child, so the Rayon pool and any ONNX Runtime
//! session the parent created have no workers there. The child must fail fast with an error that
//! names the way out.

#![cfg(unix)]
#![allow(unsafe_code)] // ~keep: fork, _exit and waitpid have no safe wrapper in this crate

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::ExtractionConfig;

const CHILD_DEADLINE_SECONDS: libc::c_uint = 60;
const CHILD_OK: i32 = 0;
const CHILD_RAN_WITHOUT_ERROR: i32 = 11;
const CHILD_ERROR_LACKS_GUIDANCE: i32 = 12;

#[test]
fn a_child_forked_after_extraction_errors_instead_of_hanging() {
    let config = ExtractionConfig::default();
    let parent = extract_bytes_document_blocking(b"parent text", "text/plain", &config).expect("parent extraction");
    assert_eq!(parent.content.trim(), "parent text");

    // SAFETY: the child extracts once and leaves through `_exit`; a hang is cut off by `alarm`.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork failed");
    if pid == 0 {
        // SAFETY: `alarm` only arms a timer; SIGALRM ends a child that hangs.
        unsafe { libc::alarm(CHILD_DEADLINE_SECONDS) };
        let code = match extract_bytes_document_blocking(b"child text", "text/plain", &config) {
            Ok(_) => CHILD_RAN_WITHOUT_ERROR,
            Err(error) if error.to_string().contains("initialise xberg after the fork") => CHILD_OK,
            Err(_) => CHILD_ERROR_LACKS_GUIDANCE,
        };
        // SAFETY: `_exit` skips the test harness's atexit handlers, which belong to the parent.
        unsafe { libc::_exit(code) };
    }

    let mut status = 0;
    // SAFETY: `pid` is the child forked above and `status` is a valid out pointer.
    let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
    assert_eq!(waited, pid, "waitpid failed");
    assert!(libc::WIFEXITED(status), "child hung or crashed (wait status {status})");
    assert_eq!(libc::WEXITSTATUS(status), CHILD_OK, "child exit code");
}
