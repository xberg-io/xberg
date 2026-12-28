//! # xberg-tesseract
//!
//! Implementation detail of `xberg`: no stability guarantee outside the items `xberg` uses.
//!
//! `xberg-tesseract` provides safe Rust bindings for Tesseract OCR with built-in compilation
//! of Tesseract and Leptonica libraries. This crate aims to make OCR functionality
//! easily accessible in Rust projects while handling the complexity of interfacing
//! with the underlying C++ libraries.
//!
//! ## Usage
//!
//! Here's a basic example of how to use `xberg-tesseract`:
//!
//! `no_run` like every other example in this crate: it calls into Tesseract, which needs
//! `eng.traineddata` present under `TESSDATA_PREFIX`. Executing it fails with `InitError`
//! on any machine without the language pack installed, which is most CI runners.
//!
//! ```rust,no_run
//! use std::path::PathBuf;
//! use std::error::Error;
//! use xberg_tesseract::TesseractAPI;
//!
//! fn get_default_tessdata_dir() -> PathBuf {
//!     if cfg!(target_os = "macos") {
//!         let home_dir = std::env::var("HOME").expect("HOME environment variable not set");
//!         PathBuf::from(home_dir)
//!             .join("Library")
//!             .join("Application Support")
//!             .join("xberg-tesseract")
//!             .join("tessdata")
//!     } else if cfg!(target_os = "linux") {
//!         let home_dir = std::env::var("HOME").expect("HOME environment variable not set");
//!         PathBuf::from(home_dir)
//!             .join(".xberg-tesseract")
//!             .join("tessdata")
//!     } else if cfg!(target_os = "windows") {
//!         PathBuf::from(std::env::var("APPDATA").expect("APPDATA environment variable not set"))
//!             .join("xberg-tesseract")
//!             .join("tessdata")
//!     } else {
//!         panic!("Unsupported operating system");
//!     }
//! }
//!
//! fn get_tessdata_dir() -> PathBuf {
//!     match std::env::var("TESSDATA_PREFIX") {
//!         Ok(dir) => {
//!             let path = PathBuf::from(dir);
//!             let path = if path.ends_with("tessdata") { path } else { path.join("tessdata") };
//!             println!("Using TESSDATA_PREFIX directory: {:?}", path);
//!             path
//!         }
//!         Err(_) => {
//!             let default_dir = get_default_tessdata_dir();
//!             println!(
//!                 "TESSDATA_PREFIX not set, using default directory: {:?}",
//!                 default_dir
//!             );
//!             default_dir
//!         }
//!     }
//! }
//!
//! fn main() -> Result<(), Box<dyn Error>> {
//!     let api = TesseractAPI::new()?;
//!
//!     // Get tessdata directory (uses default location or TESSDATA_PREFIX if set)
//!     let tessdata_dir = get_tessdata_dir();
//!     api.init(tessdata_dir.to_str().unwrap(), "eng")?;
//!
//!     let width = 24;
//!     let height = 24;
//!     let bytes_per_pixel = 1;
//!     let bytes_per_line = width * bytes_per_pixel;
//!
//!     // Initialize image data with all white pixels
//!     let mut image_data = vec![255u8; width * height];
//!
//!     // Draw number 9 with clearer distinction
//!     for y in 4..19 {
//!         for x in 7..17 {
//!             // Top bar
//!             if y == 4 && x >= 8 && x <= 15 {
//!                 image_data[y * width + x] = 0;
//!             }
//!             // Top curve left side
//!             if y >= 4 && y <= 10 && x == 7 {
//!                 image_data[y * width + x] = 0;
//!             }
//!             // Top curve right side
//!             if y >= 4 && y <= 11 && x == 16 {
//!                 image_data[y * width + x] = 0;
//!             }
//!             // Middle bar
//!             if y == 11 && x >= 8 && x <= 15 {
//!                 image_data[y * width + x] = 0;
//!             }
//!             // Bottom right vertical line
//!             if y >= 11 && y <= 18 && x == 16 {
//!                 image_data[y * width + x] = 0;
//!             }
//!             // Bottom bar
//!             if y == 18 && x >= 8 && x <= 15 {
//!                 image_data[y * width + x] = 0;
//!             }
//!         }
//!     }
//!
//!     // Set the image data
//!     api.set_image(&image_data, width.try_into().unwrap(), height.try_into().unwrap(), bytes_per_pixel.try_into().unwrap(), bytes_per_line.try_into().unwrap())?;
//!
//!     // Set whitelist for digits only
//!     api.set_variable("tessedit_char_whitelist", "0123456789")?;
//!
//!     // Set PSM mode to single character
//!     api.set_variable("tessedit_pageseg_mode", "10")?;
//!
//!     // Get the recognized text
//!     let text = api.get_utf8_text()?;
//!     println!("Recognized text: {}", text.trim());
//!
//!     Ok(())
//! }
//! ```

#![deny(clippy::print_stdout, clippy::print_stderr)]
#![allow(unsafe_code, reason = "Tesseract and Leptonica are reached only through their C API")]
#![cfg_attr(test, allow(clippy::print_stdout, clippy::print_stderr))]
#![cfg_attr(
    not(any(feature = "build-tesseract", feature = "build-tesseract-wasm")),
    allow(unused_variables, dead_code)
)]
#![allow(clippy::arc_with_non_send_sync)]
#![allow(clippy::missing_transmute_annotations)]
#![allow(clippy::type_complexity)]
#![allow(clippy::new_without_default)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]
#![allow(clippy::cmp_null)]
#![allow(missing_docs)]

/// Declare FFI functions with `extern "C-unwind"` on native targets (to catch
/// C++ exceptions from Tesseract/Leptonica) and `extern "C"` on WASM (where
/// the LLVM backend does not support `cleanupret` / C++ unwinding).
macro_rules! ffi_extern {
    (
        $(
            $(#[$meta:meta])*
            $vis:vis fn $name:ident($($arg:ident : $ty:ty),* $(,)?) $(-> $ret:ty)?;
        )*
    ) => {
        // SAFETY: Declaration only: every symbol is a Tesseract C entry point, and each call site
        // upholds that function's pointer contract.
        #[cfg(not(target_arch = "wasm32"))]
        unsafe extern "C-unwind" {
            $(
                $(#[$meta])*
                $vis fn $name($($arg : $ty),*) $(-> $ret)?;
            )*
        }

        // SAFETY: Declaration only, with the same contract as the native build; wasm does not
        // unwind, so the plain C ABI is the correct one there.
        #[cfg(target_arch = "wasm32")]
        unsafe extern "C" {
            $(
                $(#[$meta])*
                $vis fn $name($($arg : $ty),*) $(-> $ret)?;
            )*
        }
    };
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

/// Hash of this crate's sources, which `xberg` mixes into its extraction cache keys.
#[doc(hidden)]
pub const SOURCE_HASH: &str = env!("XBERG_SOURCE_HASH");

pub use error::{Result, TesseractError};
mod error;

#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
mod wasm_compat {
    // SAFETY: The signature matches the C runtime's `__cxa_atexit`; the shim ignores its
    // arguments and reports success, so no caller can observe an invalid pointer.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __cxa_atexit(
        _func: Option<unsafe extern "C" fn(*mut core::ffi::c_void)>,
        _arg: *mut core::ffi::c_void,
        _dso_handle: *mut core::ffi::c_void,
    ) -> i32 {
        0
    }
}
mod native_iterator;
mod page_iterator;
pub use page_iterator::{BlockInfo, PageIterator, ParaInfo, ParagraphExtractionOutcome};
mod result_iterator;
pub use result_iterator::{FontAttributes, ResultIterator, SymbolBox, WordData, WordSymbols};
mod choice_iterator;
pub use choice_iterator::ChoiceIterator;
mod monitor;
pub use monitor::TessMonitor;
mod enums;
pub use enums::{
    TessOrientation, TessPageIteratorLevel, TessPageSegMode, TessParagraphJustification, TessPolyBlockType,
    TessTextlineOrder, TessWritingDirection,
};
mod api;
pub use api::TesseractAPI;
pub mod leptonica;
#[cfg(any(feature = "build-tesseract", feature = "build-tesseract-wasm"))]
pub use leptonica::Pix;

/// Returns the compile-time-bundled English `eng.traineddata` blob when the
/// `bundle-tessdata-eng` feature is enabled, otherwise `None`.
///
/// The model is the `tessdata_fast` variant (~4 MB) verified by `build.rs`.
#[cfg(all(
    feature = "bundle-tessdata-eng",
    not(all(target_arch = "wasm32", feature = "build-tesseract-wasm"))
))]
pub fn bundled_eng_traineddata() -> Option<&'static [u8]> {
    Some(include_bytes!(concat!(env!("OUT_DIR"), "/eng.traineddata")))
}

/// Returns the bundled English model after expanding the embedded compressed bytes.
///
/// Returns `None` if allocation or decoding fails on `wasm32`.
/// Use [`try_bundled_eng_traineddata`] to distinguish these errors from a build
/// with no bundled model.
#[cfg(all(
    feature = "bundle-tessdata-eng",
    target_arch = "wasm32",
    feature = "build-tesseract-wasm"
))]
pub fn bundled_eng_traineddata() -> Option<&'static [u8]> {
    try_bundled_eng_traineddata().ok().flatten()
}

/// Returns the bundled English model, or `Ok(None)` when the model was not bundled.
///
/// On `wasm32` with `build-tesseract-wasm`, the embedded model is expanded on
/// first use so OCR can run without filesystem access or a network request.
///
/// # Errors
///
/// On that compressed-model path, returns [`TesseractError::BundledTessdataAllocation`]
/// when reserving the output buffer fails, or [`TesseractError::BundledTessdataDecode`]
/// when the model cannot be decoded to the expected length. Allocation can be
/// retried on a later call. A decoding failure is cached for the runtime.
pub fn try_bundled_eng_traineddata() -> Result<Option<&'static [u8]>> {
    #[cfg(all(
        feature = "bundle-tessdata-eng",
        target_arch = "wasm32",
        feature = "build-tesseract-wasm"
    ))]
    {
        load_compressed_eng_traineddata().map(Some)
    }
    #[cfg(not(all(
        feature = "bundle-tessdata-eng",
        target_arch = "wasm32",
        feature = "build-tesseract-wasm"
    )))]
    {
        Ok(bundled_eng_traineddata())
    }
}

#[cfg(all(
    feature = "bundle-tessdata-eng",
    target_arch = "wasm32",
    feature = "build-tesseract-wasm"
))]
fn load_compressed_eng_traineddata() -> Result<&'static [u8]> {
    // An initialized None records an invalid embedded model. Allocation errors
    // return before publication so a later call can retry.
    static MODEL: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
    let model = match MODEL.get() {
        Some(model) => model,
        None => {
            let decoded = decode_compressed_eng_traineddata()?;
            MODEL.get_or_init(|| decoded)
        }
    };
    model.as_deref().ok_or(TesseractError::BundledTessdataDecode)
}

#[cfg(all(
    feature = "bundle-tessdata-eng",
    target_arch = "wasm32",
    feature = "build-tesseract-wasm"
))]
fn decode_compressed_eng_traineddata() -> Result<Option<Vec<u8>>> {
    let Ok(expected_size) = env!("XBERG_BUNDLED_ENG_SIZE").parse::<usize>() else {
        return Ok(None);
    };
    let compressed = include_bytes!(concat!(env!("OUT_DIR"), "/eng.traineddata.zlib")).as_slice();
    let mut model = Vec::new();
    model
        .try_reserve_exact(expected_size)
        .map_err(TesseractError::BundledTessdataAllocation)?;
    model.resize(expected_size, 0);
    let unpacked =
        miniz_oxide::inflate::decompress_slice_iter_to_slice(&mut model, std::iter::once(compressed), true, false);
    Ok((unpacked.ok() == Some(expected_size)).then_some(model))
}

/// Returns `None` when the `bundle-tessdata-eng` feature is disabled.
#[cfg(not(feature = "bundle-tessdata-eng"))]
pub fn bundled_eng_traineddata() -> Option<&'static [u8]> {
    None
}
