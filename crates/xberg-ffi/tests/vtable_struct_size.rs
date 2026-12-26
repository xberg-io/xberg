//! `struct_size` versioning of the plugin vtables and the ownership of `user_data`.
use std::ffi::{CStr, c_char, c_void};
use std::mem::{offset_of, size_of};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use xberg_ffi::{
    XbergPostProcessorVTable, xberg_extract, xberg_extract_input_free, xberg_extract_input_from_bytes,
    xberg_extraction_config_free, xberg_extraction_config_from_json, xberg_extraction_result_free, xberg_free_string,
    xberg_register_post_processor, xberg_unregister_post_processor,
};

/// The post-processor registry is process-wide, so the tests take turns.
static REGISTRY: Mutex<()> = Mutex::new(());

/// Leaked by each test: the pipeline's processor cache can hold a bridge past the test.
#[derive(Default)]
struct Calls {
    process: AtomicUsize,
    freed_user_data: AtomicUsize,
}

fn leak_calls() -> (&'static Calls, *const c_void) {
    let calls: &'static Calls = Box::leak(Box::default());
    (calls, std::ptr::from_ref(calls).cast())
}

unsafe extern "C" fn free_string(value: *mut c_char) {
    // SAFETY: every string handed to the library comes from `CString::into_raw`.
    drop(unsafe { std::ffi::CString::from_raw(value) });
}

unsafe extern "C" fn free_user_data(user_data: *mut c_void) {
    // SAFETY: `user_data` is a leaked `Calls`.
    let calls = unsafe { &*user_data.cast::<Calls>() };
    calls.freed_user_data.fetch_add(1, Ordering::SeqCst);
}

unsafe extern "C" fn process(
    user_data: *const c_void,
    _result: *const c_char,
    _out_result: *mut *mut c_char,
    _config: *const c_char,
    _out_error: *mut *mut c_char,
) -> i32 {
    // SAFETY: `user_data` is a leaked `Calls`.
    let calls = unsafe { &*user_data.cast::<Calls>() };
    calls.process.fetch_add(1, Ordering::SeqCst);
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

unsafe extern "C" fn never_process(_user_data: *const c_void, _result: *const c_char, _config: *const c_char) -> i32 {
    0
}

fn vtable(struct_size: usize) -> XbergPostProcessorVTable {
    XbergPostProcessorVTable {
        struct_size,
        free_string: Some(free_string),
        free_user_data: Some(free_user_data),
        name_fn: None,
        version_fn: None,
        initialize_fn: None,
        shutdown_fn: None,
        process: Some(process),
        processing_stage: Some(processing_stage),
        should_process: Some(never_process),
        priority: None,
    }
}

/// The status of a registration and the error it reported.
fn register(name: &CStr, vtable: &XbergPostProcessorVTable, user_data: *const c_void) -> (i32, Option<String>) {
    let mut error = std::ptr::null_mut();
    // SAFETY: the name, vtable and out-slot are live, and `user_data` is never freed by the test.
    unsafe {
        let status = xberg_register_post_processor(name.as_ptr(), vtable, user_data, &mut error);
        let message = (!error.is_null()).then(|| {
            let message = CStr::from_ptr(error).to_string_lossy().into_owned();
            xberg_free_string(error);
            message
        });
        (status, message)
    }
}

fn unregister(name: &CStr) {
    // SAFETY: the name is NUL-terminated and a null out-slot is allowed.
    assert_eq!(
        unsafe { xberg_unregister_post_processor(name.as_ptr(), std::ptr::null_mut()) },
        0
    );
}

fn extract_text() {
    let bytes = b"struct size probe";
    // SAFETY: the payload is valid for its length, the strings are NUL-terminated and the test owns
    // every handle.
    unsafe {
        let input =
            xberg_extract_input_from_bytes(bytes.as_ptr(), bytes.len(), c"text/plain".as_ptr(), std::ptr::null());
        let config = xberg_extraction_config_from_json(c"{\"use_cache\":false}".as_ptr());
        assert_ne!(input, 0);
        assert_ne!(config, 0);
        let result = xberg_extract(input, config);
        assert_ne!(result, 0);
        xberg_extraction_result_free(result);
        xberg_extraction_config_free(config);
        xberg_extract_input_free(input);
    }
}

#[test]
fn callbacks_past_struct_size_are_not_read() {
    let _turn = REGISTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // `should_process` vetoes every document, so `process` runs only when it is not read. ~keep
    for (name, struct_size, processed) in [
        (c"struct-size-full", size_of::<XbergPostProcessorVTable>(), 0),
        (
            c"struct-size-short",
            offset_of!(XbergPostProcessorVTable, should_process),
            1,
        ),
    ] {
        let (calls, user_data) = leak_calls();
        assert_eq!(register(name, &vtable(struct_size), user_data), (0, None));
        extract_text();
        unregister(name);
        assert_eq!(calls.process.load(Ordering::SeqCst), processed, "{name:?}");
    }
}

#[test]
fn a_rejected_registration_leaves_user_data_with_the_caller() {
    let _turn = REGISTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let full = size_of::<XbergPostProcessorVTable>();
    for (name, struct_size, message) in [
        (
            c"struct-size-without-destructors",
            offset_of!(XbergPostProcessorVTable, free_user_data),
            "vtable.struct_size is too small",
        ),
        (
            c"struct-size-without-process",
            offset_of!(XbergPostProcessorVTable, process),
            "vtable.process must not be null",
        ),
        // Refused by the registry, after the bridge that would own `user_data` exists. ~keep
        (c"struct size", full, "cannot contain whitespace"),
    ] {
        let (calls, user_data) = leak_calls();
        let (status, error) = register(name, &vtable(struct_size), user_data);
        assert_eq!(status, 1, "{name:?}");
        let error = error.expect("a rejection reports why");
        assert!(error.contains(message), "{name:?}: {error}");
        assert_eq!(calls.freed_user_data.load(Ordering::SeqCst), 0, "{name:?}");
    }

    let (calls, user_data) = leak_calls();
    assert_eq!(register(c"struct-size-accepted", &vtable(full), user_data), (0, None));
    unregister(c"struct-size-accepted");
    assert_eq!(calls.freed_user_data.load(Ordering::SeqCst), 1);
}
