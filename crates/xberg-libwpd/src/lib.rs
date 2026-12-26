//! WordPerfect structured document extraction for Xberg.
//!
//! Thin, safe wrapper over [libwpd](https://libwpd.sourceforge.net/) and its
//! document-model dependency librevenge, both built from source against their
//! MPL-2.0 arm (see `build.rs`). libwpd covers the whole WordPerfect binary
//! family (WP 4.2 through the X-series).
//!
//! libwpd has no `extract()` entry point; it drives a librevenge callback
//! interface. A hand-written C++ shim (`src/shim.cpp`) implements that
//! interface, records a flat, format-agnostic internal document as libwpd
//! walks the input, and serializes that one document into a versioned binary
//! blob exposed through a flat C API this crate wraps. [`extract_document`]
//! decodes that blob into a typed [`WpdDocument`]: an ordered [`WpdEvent`]
//! stream (text runs, formatting spans, list items, table structure with
//! column/row spans and header-row flags, hyperlinks, fields, footnotes and
//! endnotes kept as distinct sequences, headers/footers, and comment/text-box
//! asides) plus [`WpdMetadata`] (title, author, subject, keywords, and every
//! raw key/value pair libwpd reported). This crate performs no text or
//! Markdown rendering; producing a flattened string from the structured model
//! is left to the caller. WordPerfect support targets Linux, macOS and
//! Windows; on other platforms [`extract_document`] returns
//! [`WpdError::UnsupportedPlatform`].
//!
//! Implementation detail of `xberg`: no stability guarantee outside the items
//! `xberg` uses.

#![deny(clippy::print_stdout, clippy::print_stderr)]
#![allow(unsafe_code, reason = "libwpd is reached only through its C++ shim")]
#![cfg_attr(test, allow(clippy::print_stdout, clippy::print_stderr))]

/// Hash of this crate's sources, which `xberg` mixes into its extraction cache keys.
#[doc(hidden)]
pub const SOURCE_HASH: &str = env!("XBERG_SOURCE_HASH");

mod dto;
mod error;

pub use dto::{WpdDocument, WpdEvent, WpdMetadata};
pub use error::WpdError;

// libz-sys is linked for the vendored librevenge zip stream and never named in Rust; this marks
// it used for cargo's unused_dependencies lint. ~keep
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use libz_sys as _;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod imp {
    use crate::{WpdDocument, WpdError, dto};
    use std::ffi::CStr;
    use std::os::raw::{c_char, c_int, c_uchar, c_ulong};
    use std::{ptr, slice};

    unsafe extern "C" {
        fn xberg_wpd_is_supported(data: *const c_uchar, len: c_ulong) -> c_int;
        fn xberg_wpd_extract_document(
            data: *const c_uchar,
            len: c_ulong,
            max_nodes: c_ulong,
            max_text_bytes: c_ulong,
            out_buf: *mut *mut c_char,
            out_len: *mut c_ulong,
            out_err: *mut *mut c_char,
        ) -> c_int;
        fn xberg_wpd_free_string(s: *mut c_char);
        #[cfg(test)]
        fn xberg_wpd_self_test_separation() -> c_int;
        #[cfg(test)]
        fn xberg_wpd_self_test_features() -> c_int;
    }

    /// Owns a buffer allocated by the shim and frees it exactly once on drop.
    struct ShimBuffer {
        ptr: *mut c_char,
        free: unsafe extern "C" fn(*mut c_char),
    }

    impl Drop for ShimBuffer {
        fn drop(&mut self) {
            // SAFETY: `decode_shim_buffer`'s caller guarantees `free` is the
            // deallocator of `ptr` and hands over its only ownership. ~keep
            unsafe { (self.free)(self.ptr) };
        }
    }

    /// Decodes the `len` bytes at `ptr`, then frees `ptr` with `free`, also on unwind.
    ///
    /// The deallocator is a parameter so tests can observe the free.
    ///
    /// # Safety
    ///
    /// `ptr` must be non-null, valid for reads of `len` bytes, solely owned by
    /// the caller, and releasable by `free`.
    unsafe fn decode_shim_buffer<T>(
        ptr: *mut c_char,
        len: usize,
        free: unsafe extern "C" fn(*mut c_char),
        decode: impl FnOnce(&[u8]) -> T,
    ) -> T {
        let _buffer = ShimBuffer { ptr, free };
        // SAFETY: the caller guarantees `ptr` is valid for `len` bytes; the slice
        // cannot escape `decode` and `_buffer` outlives the call. ~keep
        let bytes = unsafe { slice::from_raw_parts(ptr as *const u8, len) };
        decode(bytes)
    }

    /// Returns true if `data` looks like a WordPerfect document libwpd can parse.
    pub fn is_supported(data: &[u8]) -> bool {
        if data.is_empty() || data.len() > u32::MAX as usize {
            return false;
        }
        // SAFETY: `data` is a valid slice of `len` bytes; the shim only reads it
        // and catches any C++ exception internally. ~keep
        unsafe { xberg_wpd_is_supported(data.as_ptr(), data.len() as c_ulong) != 0 }
    }

    /// Extract the structured document model of a WordPerfect document held
    /// entirely in memory.
    pub fn extract_document(data: &[u8]) -> Result<WpdDocument, WpdError> {
        extract_document_with_limits(data, usize::MAX, usize::MAX)
    }

    /// [`extract_document`] that records at most `max_nodes` events and metadata entries
    /// holding `max_text_bytes` bytes of text, and returns [`WpdError::LimitExceeded`] for a
    /// document with more.
    pub fn extract_document_with_limits(
        data: &[u8],
        max_nodes: usize,
        max_text_bytes: usize,
    ) -> Result<WpdDocument, WpdError> {
        // `c_ulong` is 32 bits on Windows. ~keep
        let max_nodes = c_ulong::try_from(max_nodes).unwrap_or(c_ulong::MAX);
        let max_text_bytes = c_ulong::try_from(max_text_bytes).unwrap_or(c_ulong::MAX);
        if data.is_empty() || data.len() > u32::MAX as usize {
            return Err(WpdError::InvalidArgs);
        }

        let mut out: *mut c_char = ptr::null_mut();
        let mut out_len: c_ulong = 0;
        let mut out_err: *mut c_char = ptr::null_mut();
        // SAFETY: `data` is a valid slice of `len` bytes; `out`/`out_len`/`out_err`
        // are valid out-pointers. The shim catches any C++ exception and reports
        // it via the return code (plus, optionally, a detail message). On a zero
        // return it hands back a malloc'd buffer of exactly `out_len` bytes whose
        // ownership transfers to us. ~keep
        let code = unsafe {
            xberg_wpd_extract_document(
                data.as_ptr(),
                data.len() as c_ulong,
                max_nodes,
                max_text_bytes,
                &mut out,
                &mut out_len,
                &mut out_err,
            )
        };
        if !out_err.is_null() {
            // SAFETY: `out_err` is a malloc'd, NUL-terminated buffer the shim
            // handed us; freed unconditionally right after reading it. ~keep
            let detail = unsafe {
                let msg = CStr::from_ptr(out_err).to_string_lossy().into_owned();
                xberg_wpd_free_string(out_err);
                msg
            };
            tracing::warn!(code, error = %detail, "libwpd raised an exception during extraction");
        }
        if code != 0 {
            // Defensive: the FFI contract is that `out` stays null on any
            // non-zero return, but a future shim regression that sets it
            // anyway must not leak the buffer it allocated. ~keep
            if !out.is_null() {
                // SAFETY: `out` would only be non-null here if the shim
                // violated its own contract by allocating a buffer on an
                // error path; if so it is still the same malloc'd buffer
                // `xberg_wpd_free_string` is designed to free. ~keep
                unsafe { xberg_wpd_free_string(out) };
            }
            return Err(WpdError::from_code(code));
        }
        if out.is_null() {
            return Err(WpdError::Internal);
        }

        // SAFETY: `out` is the non-null buffer the shim allocated, exactly
        // `out_len` bytes long, and `xberg_wpd_free_string` is its deallocator.
        // The decoded document owns all its data and keeps no borrow. Using the
        // explicit length (rather than scanning for a NUL terminator) means the
        // binary blob's embedded length-prefixed strings can't be silently
        // truncated at an embedded NUL. ~keep
        unsafe { decode_shim_buffer(out, out_len as usize, xberg_wpd_free_string, dto::decode) }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::cell::RefCell;

        thread_local! {
            static FREED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
        }

        /// Records the pointer instead of releasing it; the test owns the storage.
        unsafe extern "C" fn record_free(ptr: *mut c_char) {
            FREED.with_borrow_mut(|freed| freed.push(ptr as usize));
        }

        #[test]
        fn shim_buffer_is_decoded_at_the_reported_length_then_freed_once() {
            // Longer than the reported length, so an oversized slice stays in bounds. ~keep
            let mut storage = *b"blob\0tail";
            let ptr = storage.as_mut_ptr().cast::<c_char>();

            // SAFETY: `storage` is valid for 5 bytes and `record_free` releases nothing. ~keep
            let decoded = unsafe {
                decode_shim_buffer(ptr, 5, record_free, |bytes| {
                    assert!(FREED.with_borrow(Vec::is_empty), "freed before the decode");
                    bytes.to_vec()
                })
            };

            assert_eq!(decoded, b"blob\0");
            assert_eq!(FREED.take(), [ptr as usize]);
        }

        #[test]
        fn shim_buffer_is_freed_once_when_the_decode_panics() {
            let mut storage = *b"blob";
            let ptr = storage.as_mut_ptr().cast::<c_char>();

            let outcome = std::panic::catch_unwind(|| {
                // SAFETY: `ptr` is valid for 4 bytes and `record_free` releases nothing. ~keep
                unsafe { decode_shim_buffer(ptr, 4, record_free, |_| panic!("decode failed")) }
            });

            assert!(outcome.is_err());
            assert_eq!(FREED.take(), [ptr as usize]);
        }

        #[test]
        fn collector_separates_asides_from_body() {
            // SAFETY: takes no arguments and only touches its own stack-local state. ~keep
            assert_eq!(unsafe { xberg_wpd_self_test_separation() }, 1);
        }

        #[test]
        fn collector_captures_links_tables_fields_and_notes() {
            // SAFETY: takes no arguments and only touches its own stack-local state. ~keep
            assert_eq!(unsafe { xberg_wpd_self_test_features() }, 1);
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod imp {
    /// WordPerfect extraction is desktop-only; unavailable on this target.
    pub fn is_supported(_data: &[u8]) -> bool {
        false
    }

    /// WordPerfect extraction is desktop-only; unavailable on this target.
    pub fn extract_document(_data: &[u8]) -> Result<super::WpdDocument, super::WpdError> {
        Err(super::WpdError::UnsupportedPlatform)
    }

    /// WordPerfect extraction is desktop-only; unavailable on this target.
    pub fn extract_document_with_limits(
        _data: &[u8],
        _max_nodes: usize,
        _max_text_bytes: usize,
    ) -> Result<super::WpdDocument, super::WpdError> {
        Err(super::WpdError::UnsupportedPlatform)
    }
}

pub use imp::{extract_document, extract_document_with_limits, is_supported};
