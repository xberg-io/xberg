//! Extractions that share one config handle run at the same time.
use std::ffi::{CString, c_char, c_void};
use std::mem::size_of;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use xberg_ffi::{
    XbergPostProcessorVTable, xberg_extract, xberg_extract_input_free, xberg_extract_input_from_bytes,
    xberg_extraction_config_free, xberg_extraction_config_from_json, xberg_extraction_result_free,
    xberg_register_post_processor, xberg_unregister_post_processor,
};

/// Long enough for the second extraction to arrive on a loaded machine.
const WAIT: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Meeting {
    inside: usize,
    calls: usize,
    overlapped: bool,
}

#[derive(Default)]
struct Rendezvous {
    meeting: Mutex<Meeting>,
    arrived: Condvar,
}

unsafe extern "C" fn free_string(value: *mut c_char) {
    // SAFETY: every string handed to the library comes from `CString::into_raw`.
    drop(unsafe { CString::from_raw(value) });
}

/// Stays inside the extraction until another extraction is inside too, or `WAIT` passes.
unsafe extern "C" fn process(
    user_data: *const c_void,
    _result: *const c_char,
    _out_result: *mut *mut c_char,
    _config: *const c_char,
    _out_error: *mut *mut c_char,
) -> i32 {
    // SAFETY: `user_data` is the leaked `Rendezvous` of the test.
    let rendezvous = unsafe { &*user_data.cast::<Rendezvous>() };
    let mut meeting = rendezvous.meeting.lock().unwrap();
    meeting.calls += 1;
    meeting.inside += 1;
    if meeting.inside == 2 {
        meeting.overlapped = true;
        rendezvous.arrived.notify_all();
    }
    let (mut meeting, _) = rendezvous
        .arrived
        .wait_timeout_while(meeting, WAIT, |meeting| !meeting.overlapped)
        .unwrap();
    meeting.inside -= 1;
    0
}

unsafe extern "C" fn processing_stage(
    _user_data: *const c_void,
    out_result: *mut *mut c_char,
    _out_error: *mut *mut c_char,
) -> i32 {
    // SAFETY: the library passes a writable out-slot and frees the string with `free_string`.
    unsafe { *out_result = c"\"Late\"".to_owned().into_raw() };
    0
}

#[test]
fn two_extractions_with_one_config_handle_overlap() {
    let rendezvous: &'static Rendezvous = Box::leak(Box::default());
    let vtable = XbergPostProcessorVTable {
        struct_size: size_of::<XbergPostProcessorVTable>(),
        free_string: Some(free_string),
        free_user_data: None,
        name_fn: None,
        version_fn: None,
        initialize_fn: None,
        shutdown_fn: None,
        process: Some(process),
        processing_stage: Some(processing_stage),
        should_process: None,
        priority: None,
    };
    let name = c"shared-config-rendezvous";
    // SAFETY: the name and vtable are live, and `rendezvous` is never freed.
    let status = unsafe {
        xberg_register_post_processor(
            name.as_ptr(),
            &vtable,
            std::ptr::from_ref(rendezvous).cast(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(status, 0);

    // SAFETY: the JSON is NUL-terminated and the test frees the handle after both threads end.
    let config = unsafe { xberg_extraction_config_from_json(c"{\"use_cache\":false}".as_ptr()) };
    assert_ne!(config, 0);

    std::thread::scope(|scope| {
        for bytes in [b"first document".as_slice(), b"second document".as_slice()] {
            scope.spawn(move || {
                // SAFETY: the payload is valid for its length, the strings are NUL-terminated and
                // this thread owns the input and result handles.
                unsafe {
                    let input = xberg_extract_input_from_bytes(
                        bytes.as_ptr(),
                        bytes.len(),
                        c"text/plain".as_ptr(),
                        std::ptr::null(),
                    );
                    assert_ne!(input, 0);
                    let result = xberg_extract(input, config);
                    assert_ne!(result, 0);
                    xberg_extraction_result_free(result);
                    xberg_extract_input_free(input);
                }
            });
        }
    });

    // SAFETY: both threads have ended, so nothing else uses the handle or the name.
    unsafe {
        xberg_extraction_config_free(config);
        assert_eq!(xberg_unregister_post_processor(name.as_ptr(), std::ptr::null_mut()), 0);
    }

    let meeting = rendezvous.meeting.lock().unwrap();
    assert_eq!(meeting.calls, 2);
    assert!(meeting.overlapped, "the two extractions ran one after the other");
}
