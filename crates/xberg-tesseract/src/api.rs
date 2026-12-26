use crate::enums::{TessPageIteratorLevel, TessPageSegMode};
use crate::error::{Result, TesseractError};
use crate::monitor::TessMonitor;
use crate::mutable_iterator::MutableIterator;
use crate::page_iterator::{TessBaseAPIGetIterator, TessPageIteratorBoundingBox, TessPageIteratorDelete};
use crate::result_iterator::{TessResultIteratorDelete, copy_and_delete_tess_text};
use crate::result_renderer::TessResultRenderer;
use crate::{PageIterator, ResultIterator};
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_float, c_int, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{OnceLock, PoisonError};
#[cfg(not(target_arch = "wasm32"))]
use std::time::{Duration, Instant};

/// Copies a non-null text allocation returned by a `TessBaseAPI` text getter and releases it with
/// `TessDeleteText` on both the success and the UTF-8 error path. ~keep
///
/// # Safety
///
/// `pointer` must be non-null and reference a NUL-terminated allocation owned by the caller that
/// only `TessDeleteText` may release and that nothing else frees.
unsafe fn copy_owned_native_text(pointer: *mut c_char) -> Result<String> {
    // SAFETY: forwarded from this function's contract; the deleter runs once with the same pointer. ~keep
    unsafe { copy_and_delete_tess_text(pointer, |owned| TessDeleteText(owned)) }
}

/// Unique temporary directory removed on drop; holds the text renderer's output for
/// [`TesseractAPI::process_pages`].
struct ScratchDir {
    path: std::path::PathBuf,
}

impl ScratchDir {
    /// Claims a fresh directory with `create_dir`, which fails on an existing name, so a
    /// pre-planted path is skipped rather than reused. ~keep
    fn create() -> Result<Self> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        const MAX_ATTEMPTS: u32 = 1024;
        for _ in 0..MAX_ATTEMPTS {
            let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("xberg-tess-pages-{unique}"));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(ScratchDir { path }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(TesseractError::IoError),
            }
        }
        Err(TesseractError::IoError)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Batch bounding box results from Tesseract layout analysis.
///
/// Holds all bounding boxes returned in a single FFI call, along with optional
/// block and paragraph IDs when available (e.g., from `get_textlines`).
///
/// Each box is represented as `(x, y, width, height)` in image coordinates.
///
/// # Examples
///
/// ```rust,no_run
/// # use xberg_tesseract::TesseractAPI;
/// # let api = TesseractAPI::new().unwrap();
/// # api.init("/tessdata", "eng").unwrap();
/// # api.set_image(&[], 1, 1, 1, 1).unwrap();
/// let words = api.get_words().unwrap();
/// for i in 0..words.len() {
///     if let Some((x, y, w, h)) = words.get(i) {
///         println!("Word at ({x},{y}) size {w}x{h}");
///     }
/// }
/// ```
pub struct BoundingBoxArray {
    boxes: Vec<(i32, i32, i32, i32)>,
    block_ids: Option<Vec<i32>>,
    para_ids: Option<Vec<i32>>,
}

impl BoundingBoxArray {
    /// Returns the number of bounding boxes in the array.
    pub fn len(&self) -> usize {
        self.boxes.len()
    }

    /// Returns `true` if the array contains no bounding boxes.
    pub fn is_empty(&self) -> bool {
        self.boxes.is_empty()
    }

    /// Returns the bounding box at `index` as `(x, y, width, height)`, or `None` if out of range.
    pub fn get(&self, index: usize) -> Option<(i32, i32, i32, i32)> {
        self.boxes.get(index).copied()
    }

    /// Returns the block ID for the box at `index`, if block IDs were captured.
    pub fn block_id(&self, index: usize) -> Option<i32> {
        self.block_ids.as_ref()?.get(index).copied()
    }

    /// Returns the paragraph ID for the box at `index`, if paragraph IDs were captured.
    pub fn para_id(&self, index: usize) -> Option<i32> {
        self.para_ids.as_ref()?.get(index).copied()
    }

    /// Returns an iterator over all `(x, y, width, height)` tuples.
    pub fn iter(&self) -> impl Iterator<Item = &(i32, i32, i32, i32)> {
        self.boxes.iter()
    }
}

#[derive(Clone)]
pub struct TesseractConfiguration {
    datapath: String,
    language: String,
    variables: HashMap<String, String>,
}

/// Main interface to the Tesseract OCR engine.
#[cfg(any(feature = "build-tesseract", feature = "build-tesseract-wasm"))]
pub struct TesseractAPI {
    /// Handle to the Tesseract engine, shared with the iterators it hands out.
    pub(crate) handle: Arc<Mutex<*mut c_void>>,
    /// Identifies the engine's current recognition result. Every operation that replaces or
    /// discards the result bumps it while holding the handle lock, which makes an iterator
    /// created earlier fail with [`TesseractError::StaleIterator`] instead of reading freed data.
    results_epoch: AtomicU64,
    /// `true` once a recognition produced a result Tesseract will reuse. A text getter that
    /// would recognize on demand replaces `PAGE_RES`, and thereby every existing iterator,
    /// exactly when this is `false`.
    recognized: AtomicBool,
    /// Identifies this engine in the live-engine registry. A later engine can get the same
    /// handle address after the exit cleanup freed this one, but never the same generation.
    generation: u64,
    config: Arc<Mutex<TesseractConfiguration>>,
}

// SAFETY: The engine pointer is only touched through `handle`'s mutex, and every iterator borrows
// the engine (`'api`) instead of copying the pointer, so moving the value to another thread
// moves the single owner without duplicating access.
unsafe impl Send for TesseractAPI {}
// SAFETY: Every native call runs under `handle`'s mutex, and the shared configuration and result
// epoch are themselves synchronized, so two threads sharing the engine serialize instead of
// racing on native state.
unsafe impl Sync for TesseractAPI {}

/// Validates the arguments to [`TesseractAPI::set_image`] before they are
/// handed to Tesseract's C API.
///
/// All products are computed in `i64`, not `i32`. `width`, `bytes_per_pixel`,
/// `height`, and `bytes_per_line` are caller-supplied `i32` values, and
/// `i32 * i32` can overflow: for example `width = 100_000` and
/// `bytes_per_pixel = 100_000` produce a mathematical product of
/// 10,000,000,000, which wraps to 1,410,065,408 as a 32-bit signed integer.
/// A `bytes_per_line` at or above that wrapped value would then pass the
/// `bytes_per_line < width * bytes_per_pixel` guard even though the real
/// per-row byte count is far larger, so the buffer-length check below would
/// under-validate `image_data` and Tesseract would read past its end using
/// the original (un-wrapped) `width`/`height`/`bytes_per_line`. `i32::MAX`
/// squared fits well within `i64::MAX`, so the `i64` products here cannot
/// overflow for any `i32` input.
///
/// # Errors
///
/// Returns [`TesseractError::InvalidDimensions`] if `width` or `height` is
/// not positive, [`TesseractError::InvalidBytesPerPixel`] if
/// `bytes_per_pixel` is not positive, [`TesseractError::InvalidBytesPerLine`]
/// if `bytes_per_line` is narrower than one row of pixel data, or
/// [`TesseractError::InvalidImageData`] if `image_data_len` is smaller than
/// `height * bytes_per_line` bytes.
#[cfg(any(feature = "build-tesseract", feature = "build-tesseract-wasm"))]
fn validate_image_buffer(
    image_data_len: usize,
    width: i32,
    height: i32,
    bytes_per_pixel: i32,
    bytes_per_line: i32,
) -> Result<()> {
    if width <= 0 || height <= 0 {
        return Err(TesseractError::InvalidDimensions);
    }

    if bytes_per_pixel <= 0 {
        return Err(TesseractError::InvalidBytesPerPixel);
    }

    let min_bytes_per_line = i64::from(width) * i64::from(bytes_per_pixel);
    if i64::from(bytes_per_line) < min_bytes_per_line {
        return Err(TesseractError::InvalidBytesPerLine);
    }

    let expected_size = i64::from(height) * i64::from(bytes_per_line);
    if (image_data_len as i64) < expected_size {
        return Err(TesseractError::InvalidImageData);
    }

    Ok(())
}

/// Converts Leptonica's `boxa->n` element count (a C `int`) into a `usize`.
///
/// `boxaGetCount` returns the raw `c_int` field of a Leptonica `Boxa`. It is
/// documented to be non-negative for a valid `Boxa`, but that is an invariant
/// enforced by the C library, not by this FFI signature: a corrupted or
/// exhausted `Boxa` handed back across the boundary could carry a negative
/// count. A bare `as usize` cast wraps a negative value into a huge `usize`,
/// which panics with "capacity overflow" the moment it reaches
/// `Vec::with_capacity`. Treat a negative count the same as zero, matching the
/// empty result every caller already returns for a null `boxa`.
#[cfg(any(feature = "build-tesseract", feature = "build-tesseract-wasm"))]
fn boxa_count_to_usize(count: c_int) -> usize {
    usize::try_from(count).unwrap_or(0)
}

/// Reports whether the engine currently holds a recognition result with at least one block.
///
/// Tesseract reports an empty page by building a `PAGE_RES` with no blocks and leaving its own
/// recognition flag `false`, so the next text getter recognizes again and replaces `PAGE_RES`.
/// A block therefore exists exactly when recognition is final, which makes this probe the native
/// signal for whether an existing result survives the next getter. The caller holds the handle
/// lock.
#[cfg(any(feature = "build-tesseract", feature = "build-tesseract-wasm"))]
fn native_result_has_blocks(handle: *mut c_void) -> bool {
    if handle.is_null() {
        return false;
    }
    // The C API has no `TessPageIteratorEmpty`; `PageIterator::Empty` returns `true` for a null
    // block, and `BoundingBox` reports exactly that by returning false (pageiterator.cpp). ~keep
    // SAFETY: the caller holds the engine lock, so the result cannot be replaced while the probe
    // iterator exists. The iterator is a new allocation owned here and deleted before returning. ~keep
    unsafe {
        let probe = TessBaseAPIGetIterator(handle);
        if probe.is_null() {
            return false;
        }
        let (mut left, mut top, mut right, mut bottom) = (0, 0, 0, 0);
        let found = TessPageIteratorBoundingBox(
            probe,
            TessPageIteratorLevel::RIL_BLOCK as c_int,
            &mut left,
            &mut top,
            &mut right,
            &mut bottom,
        ) != 0;
        TessPageIteratorDelete(probe);
        found
    }
}

#[cfg(any(feature = "build-tesseract", feature = "build-tesseract-wasm"))]
impl TesseractAPI {
    /// Creates a new instance of the Tesseract API.
    ///
    /// # Returns
    ///
    /// Returns `Ok(TesseractAPI)` on success, or `Err(TesseractError::NullPointerError)`
    /// if the underlying C library fails to allocate the engine handle.
    ///
    /// # Errors
    ///
    /// Returns [`TesseractError::NullPointerError`] when `TessBaseAPICreate` returns a
    /// null pointer, which indicates an allocation failure in the Tesseract C library, or
    /// once process exit has begun.
    pub fn new() -> Result<Self> {
        if PROCESS_EXITING.load(Ordering::SeqCst) {
            return Err(TesseractError::NullPointerError);
        }
        // SAFETY: The constructor takes no pointers. A non-null result is a new
        // engine allocation to be released by TessBaseAPIDelete. ~keep
        let handle = unsafe { TessBaseAPICreate() };
        if handle.is_null() {
            return Err(TesseractError::NullPointerError);
        }
        let generation = register_engine(handle);
        Ok(TesseractAPI {
            handle: Arc::new(Mutex::new(handle)),
            results_epoch: AtomicU64::new(0),
            recognized: AtomicBool::new(false),
            generation,
            config: Arc::new(Mutex::new(TesseractConfiguration {
                datapath: String::new(),
                language: String::new(),
                variables: HashMap::new(),
            })),
        })
    }

    pub(crate) fn results_epoch(&self) -> u64 {
        self.results_epoch.load(Ordering::SeqCst)
    }

    /// Ends the validity of every iterator created from the current result. The caller holds
    /// the handle lock, so no iterator query is reading the result while this runs.
    fn invalidate_results(&self) {
        self.recognized.store(false, Ordering::SeqCst);
        self.results_epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// Runs a getter that recognizes on demand, keeping the result epoch in step with what the
    /// engine actually recognized. Tesseract discards the current layout result when the getter
    /// recognizes, and replaces `PAGE_RES` on every empty-page getter because it never marks an
    /// empty recognition final; bumping the epoch whenever this flag is `false` ends every iterator
    /// created from the result about to be replaced. The post-call probe keeps the flag equal to
    /// the native recognition state, including after an empty or failed recognition. The caller
    /// holds the handle lock.
    pub(crate) fn with_lazy_recognition<T>(&self, handle: *mut c_void, get: impl FnOnce() -> Result<T>) -> Result<T> {
        let was_recognized = self.recognized.swap(true, Ordering::SeqCst);
        if !was_recognized {
            self.results_epoch.fetch_add(1, Ordering::SeqCst);
        }
        let outcome = get();
        let has_blocks = native_result_has_blocks(handle);
        self.recognized.store(has_blocks, Ordering::SeqCst);
        // The shim discards the results after a C++ exception, which ends their iterators. ~keep
        if was_recognized && !has_blocks {
            self.results_epoch.fetch_add(1, Ordering::SeqCst);
        }
        outcome
    }

    /// Allows the process-exit cleanup to free this engine.
    ///
    /// A new engine counts as in use, and the exit cleanup skips it. A caller that never
    /// calls this method gets tesseract's leak report on stderr at exit, not a crash.
    /// Call this when no thread holds the engine — for example when it returns to an idle
    /// pool — so the exit cleanup can release its dictionary references. Call
    /// [`Self::mark_in_use`] before the next thread takes the engine.
    ///
    /// # Safety
    ///
    /// No thread may use this engine, or start to use it, until the caller calls
    /// [`Self::mark_in_use`] and it returns `Ok`. The exit cleanup frees an idle engine
    /// at any time, so a thread that still uses the engine then uses freed memory.
    ///
    /// No iterator created from this engine may be used or alive while it is idle, because the
    /// exit cleanup ends the engine and frees the results those iterators read.
    ///
    /// This method is for engine pools, not for general use.
    #[doc(hidden)]
    pub unsafe fn mark_idle(&self) {
        if let Ok(handle) = self.handle.lock() {
            let _ = set_engine_idle(*handle, self.generation, true);
        }
    }

    /// Marks this engine as held by a thread, so the process-exit cleanup skips it.
    ///
    /// # Errors
    ///
    /// Returns [`TesseractError::NullPointerError`] when the process-exit cleanup already
    /// freed the engine, or process exit has begun. The caller must not use the engine then. Returns
    /// [`TesseractError::MutexLockError`] when a panic poisoned the engine registry.
    #[doc(hidden)]
    pub fn mark_in_use(&self) -> Result<()> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        match set_engine_idle(*handle, self.generation, false) {
            Some(true) => Ok(()),
            Some(false) => Err(TesseractError::NullPointerError),
            None => Err(TesseractError::MutexLockError),
        }
    }

    /// Returns `true` once the process-exit cleanup has started.
    #[doc(hidden)]
    pub fn exit_cleanup_started() -> bool {
        PROCESS_EXITING.load(Ordering::SeqCst)
    }

    /// Counts the engines that `Drop` has freed in this process, so a test can tell a
    /// leaked engine from a freed one.
    #[doc(hidden)]
    pub fn engines_freed_by_drop() -> u64 {
        ENGINES_FREED_BY_DROP.load(Ordering::SeqCst)
    }

    /// Returns `true` when the process-exit cleanup may free this engine.
    #[doc(hidden)]
    pub fn is_idle(&self) -> bool {
        let Ok(handle) = self.handle.lock() else {
            return false;
        };
        LIVE_ENGINES
            .lock()
            .map(|live| {
                live.iter().any(|engine| {
                    engine.addr == *handle as usize && engine.generation == self.generation && engine.idle
                })
            })
            .unwrap_or(false)
    }

    /// Gets the version of the Tesseract engine.
    ///
    /// # Returns
    ///
    /// Returns the version of the Tesseract engine as a string.
    pub fn version() -> String {
        // SAFETY: This query takes no pointers and returns a library-owned version string. ~keep
        let version = unsafe { TessVersion() };
        // SAFETY: TessVersion returns a non-null, NUL-terminated static string.
        // Copy it without taking ownership of the native storage. ~keep
        unsafe { CStr::from_ptr(version) }.to_string_lossy().into_owned()
    }

    /// Initializes the Tesseract engine with the specified datapath and language.
    ///
    /// # Arguments
    ///
    /// * `datapath` - Path to the directory containing Tesseract data files.
    /// * `language` - Language code (e.g., "eng" for English).
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if initialization is successful, otherwise returns an error.
    pub fn init<P: AsRef<Path>>(&self, datapath: P, language: &str) -> Result<()> {
        let datapath_str = datapath
            .as_ref()
            .to_str()
            .ok_or(TesseractError::InvalidParameterError)?
            .to_owned();
        let language_str = language.to_owned();

        {
            let mut config = self.config.lock().map_err(|_| TesseractError::MutexLockError)?;
            config.datapath = datapath_str.clone();
            config.language = language_str.clone();
        }

        let datapath = CString::new(datapath_str).map_err(|_| TesseractError::NullByteInString)?;
        let language = CString::new(language_str).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        let _call = NativeCall::start().ok_or(TesseractError::InitError)?;
        // SAFETY: `datapath` and `language` are NUL-terminated buffers that outlive the call.
        // The held handle lock keeps the engine live and unchanged for the call.
        let result = unsafe { TessBaseAPIInit3(*handle, datapath.as_ptr(), language.as_ptr()) };
        if result != 0 {
            Err(TesseractError::InitError)
        } else {
            Ok(())
        }
    }

    /// Gets the confidence values for all recognized words.
    ///
    /// # Returns
    ///
    /// Returns a vector of confidence values (0-100) for each recognized word.
    pub fn get_word_confidences(&self) -> Result<Vec<i32>> {
        // The lock serializes access to the pointer slot. It cannot prove that the
        // pointer is a live TessBaseAPI: the slot is private and only `new` and `clone` fill it, but a
        // Clone whose TessBaseAPICreate failed stores null there (#3228). ~keep
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.with_lazy_recognition(*handle, || {
            let _call = NativeCall::start().ok_or(TesseractError::OcrError)?;

            // SAFETY: The returned int array is a new allocation this function adopts below;
            // The held handle lock keeps the engine live and unchanged for the call.
            let confidences_ptr = unsafe { TessBaseAPIAllWordConfidences(*handle) };
            if confidences_ptr.is_null() {
                return Err(TesseractError::OcrError);
            }
            let mut confidences = Vec::new();
            let mut i = 0;
            // SAFETY: A non-null result from a valid native call is an owned int array
            // terminated by -1. Starting at zero and advancing only past a non-sentinel
            // entry keeps the read within the allocation, including the sentinel. ~keep
            while unsafe { *confidences_ptr.offset(i) } != -1 {
                // SAFETY: The loop condition just read this entry. The index and owning
                // pointer have not changed since that in-bounds read. ~keep
                confidences.push(unsafe { *confidences_ptr.offset(i) });
                i += 1;
            }
            // SAFETY: This passes the original returned allocation to its matching
            // native deleter once, after all confidence values have been copied. ~keep
            unsafe { TessDeleteIntArray(confidences_ptr) };
            Ok(confidences)
        })
    }

    /// Gets the mean text confidence.
    ///
    /// # Returns
    ///
    /// Returns the mean text confidence as an integer.
    pub fn mean_text_conf(&self) -> Result<i32> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.with_lazy_recognition(*handle, || {
            let _call = NativeCall::start().ok_or(TesseractError::OcrError)?;
            // SAFETY: The call only reads the engine's confidence accumulator.
            // The held handle lock keeps the engine live and unchanged for the call.
            match unsafe { TessBaseAPIMeanTextConf(*handle) } {
                // The shim's answer for a C++ exception; real confidences are 0 to 100. ~keep
                -1 => Err(TesseractError::OcrError),
                confidence => Ok(confidence),
            }
        })
    }

    /// Sets a Tesseract variable.
    ///
    /// # Arguments
    ///
    /// * `name` - Name of the variable.
    /// * `value` - Value to set.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if setting the variable is successful, otherwise returns an error.
    pub fn set_variable(&self, name: &str, value: &str) -> Result<()> {
        {
            let mut config = self.config.lock().map_err(|_| TesseractError::MutexLockError)?;
            config.variables.insert(name.to_owned(), value.to_owned());
        }

        let name = CString::new(name).map_err(|_| TesseractError::NullByteInString)?;
        let value = CString::new(value).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: Both C strings keep their buffers for the call, during which Tesseract copies them.
        // The held handle lock keeps the engine live and unchanged for the call.
        let result = unsafe { TessBaseAPISetVariable(*handle, name.as_ptr(), value.as_ptr()) };
        if result != 1 {
            Err(TesseractError::SetVariableError)
        } else {
            Ok(())
        }
    }

    /// Gets a string variable.
    ///
    /// # Arguments
    ///
    /// * `name` - Name of the variable.
    ///
    /// # Returns
    ///
    /// Returns the value of the variable as a string.
    pub fn get_string_variable(&self, name: &str) -> Result<String> {
        let name = CString::new(name).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: `name` outlives the call; a non-null result points at Tesseract's internal string and
        // is copied to a `String` before the lock is released.
        let value_ptr = unsafe { TessBaseAPIGetStringVariable(*handle, name.as_ptr()) };
        if value_ptr.is_null() {
            return Err(TesseractError::GetVariableError);
        }
        // SAFETY: `value_ptr` is non-null and points at Tesseract's NUL-terminated internal string; the
        // held lock keeps it valid until the copy below completes.
        let c_str = unsafe { CStr::from_ptr(value_ptr) };
        Ok(c_str.to_str()?.to_owned())
    }

    /// Gets an integer variable.
    ///
    /// # Arguments
    ///
    /// * `name` - Name of the variable.
    ///
    /// # Returns
    ///
    /// Returns the value of the variable as an integer, or
    /// [`TesseractError::GetVariableError`] if no such variable exists.
    pub fn get_int_variable(&self, name: &str) -> Result<i32> {
        let name = CString::new(name).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        let mut value: c_int = 0;
        // SAFETY: `name` outlives the call and `value` is an initialized `c_int` out slot; Tesseract only
        // writes it when it reports the variable exists.
        let found = unsafe { TessBaseAPIGetIntVariable(*handle, name.as_ptr(), &raw mut value) };
        if found == 0 {
            return Err(TesseractError::GetVariableError);
        }
        Ok(value)
    }

    /// Gets a boolean variable.
    ///
    /// # Arguments
    ///
    /// * `name` - Name of the variable.
    ///
    /// # Returns
    ///
    /// Returns the value of the variable as a boolean, or
    /// [`TesseractError::GetVariableError`] if no such variable exists.
    pub fn get_bool_variable(&self, name: &str) -> Result<bool> {
        let name = CString::new(name).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        let mut value: c_int = 0;
        // SAFETY: `name` outlives the call and `value` is an initialized `c_int` out slot; Tesseract only
        // writes it when it reports the variable exists.
        let found = unsafe { TessBaseAPIGetBoolVariable(*handle, name.as_ptr(), &raw mut value) };
        if found == 0 {
            return Err(TesseractError::GetVariableError);
        }
        Ok(value != 0)
    }

    /// Gets a double variable.
    ///
    /// # Arguments
    ///
    /// * `name` - Name of the variable.
    ///
    /// # Returns
    ///
    /// Returns the value of the variable as a double, or
    /// [`TesseractError::GetVariableError`] if no such variable exists.
    pub fn get_double_variable(&self, name: &str) -> Result<f64> {
        let name = CString::new(name).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        let mut value: c_double = 0.0;
        // SAFETY: `name` outlives the call and `value` is an initialized `c_double` out slot; Tesseract
        // only writes it when it reports the variable exists.
        let found = unsafe { TessBaseAPIGetDoubleVariable(*handle, name.as_ptr(), &raw mut value) };
        if found == 0 {
            return Err(TesseractError::GetVariableError);
        }
        Ok(value)
    }

    /// Sets the page segmentation mode.
    ///
    /// # Arguments
    ///
    /// * `mode` - Page segmentation mode.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if setting the page segmentation mode is successful, otherwise returns an error.
    pub fn set_page_seg_mode(&self, mode: TessPageSegMode) -> Result<()> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: The mode is passed by value into the engine.
        // The held handle lock keeps the engine live and unchanged for the call.
        unsafe { TessBaseAPISetPageSegMode(*handle, mode as c_int) };
        Ok(())
    }

    /// Gets the page segmentation mode.
    ///
    /// # Returns
    ///
    /// Returns the page segmentation mode.
    pub fn get_page_seg_mode(&self) -> Result<TessPageSegMode> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: The call only reads the engine's page segmentation mode.
        // The held handle lock keeps the engine live and unchanged for the call.
        let mode = unsafe { TessBaseAPIGetPageSegMode(*handle) };
        TessPageSegMode::try_from_int(mode).ok_or(TesseractError::InvalidEnumValue(mode))
    }

    /// Recognizes the text in the current image.
    ///
    /// Once process exit has begun, a recognition fails to start, and a running one stops
    /// at its next cancellation check, as with [`Self::recognize_with_cancel`].
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if recognition is successful, otherwise returns an error.
    pub fn recognize(&self) -> Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        let result = self.recognize_with_cancel(|| false);
        #[cfg(target_arch = "wasm32")]
        let result = self.recognize_monitored(std::ptr::null_mut());
        result
    }

    /// Recognizes text using the given progress monitor and its configured deadline.
    pub fn recognize_with_monitor(&self, monitor: &TessMonitor) -> Result<()> {
        monitor.with_handle(|handle| self.recognize_monitored(handle))?
    }

    /// Recognizes text with a synchronous cooperative stop check.
    ///
    /// The callback must be quick and must not call back into this API instance. The
    /// recognition also stops once process exit has begun, so the exit cleanup does not
    /// wait for the rest of the page. Tesseract makes the first check before the first
    /// word, after layout analysis.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn recognize_with_cancel(&self, stop: impl Fn() -> bool) -> Result<()> {
        let reached = std::cell::Cell::new(false);
        let stop = || {
            reached.set(true);
            PROCESS_EXITING.load(Ordering::SeqCst) || stop()
        };
        let result = TessMonitor::new().with_cancel(&stop, |monitor| self.recognize_monitored(monitor));
        // Tesseract makes its first stop check before the first word, after initialization
        // and layout analysis, so an engine that reached the check is initialized as for a
        // successful recognition, and a stopped recognition must not leave the exit cleanup
        // unregistered. ~keep
        if reached.get() {
            ensure_tesseract_cleanup_registered();
        }
        result
    }

    fn recognize_monitored(&self, monitor: *mut c_void) -> Result<()> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        let _call = NativeCall::start().ok_or(TesseractError::OcrError)?;
        // SAFETY: `monitor` is the monitor allocation the caller of this method created and keeps alive
        // across the call, and it may be null.
        // The held handle lock keeps the engine live and unchanged for the call.
        #[cfg(all(feature = "build-tesseract", not(target_arch = "wasm32")))]
        let result = unsafe { shim::xberg_tess_recognize(*handle, monitor) };
        // SAFETY: `monitor` may be null and is kept alive by the caller across the call;
        // The held handle lock keeps the engine live and unchanged for the call.
        #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
        let result = unsafe { TessBaseAPIRecognize(*handle, monitor) };
        if result != 0 {
            Err(TesseractError::OcrError)
        } else {
            // Tesseract returns success for an empty page before it marks the recognition done, so a
            // later text getter recognizes again and replaces the result. Only a non-empty result is final. ~keep
            self.recognized
                .store(native_result_has_blocks(*handle), Ordering::SeqCst);
            ensure_tesseract_cleanup_registered();
            Ok(())
        }
    }

    /// Gets the HOCR text for the specified page.
    ///
    /// # Arguments
    ///
    /// * `page` - Page number.
    ///
    /// # Returns
    ///
    /// Returns the HOCR text for the specified page as a string.
    pub fn get_hocr_text(&self, page: i32) -> Result<String> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.with_lazy_recognition(*handle, || {
            let _call = NativeCall::start().ok_or(TesseractError::OcrError)?;
            // SAFETY: `page` is a plain index and the returned text allocation is checked for null below.
            // The held handle lock keeps the engine live and unchanged for the call.
            #[cfg(all(feature = "build-tesseract", not(target_arch = "wasm32")))]
            let text_ptr = unsafe { shim::xberg_tess_get_hocr_text(*handle, page) };
            // SAFETY: Same contract as the shim call above: a live engine under the held lock, and a
            // returned allocation that is null-checked before it is copied and released.
            #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
            let text_ptr = unsafe { TessBaseAPIGetHOCRText(*handle, page) };
            if text_ptr.is_null() {
                return Err(TesseractError::OcrError);
            }
            // SAFETY: `text_ptr` is non-null and was returned by the Tesseract text API, which hands over a
            // NUL-terminated allocation released only by TessDeleteText; the guard frees it exactly once. ~keep
            unsafe { copy_owned_native_text(text_ptr) }
        })
    }

    /// Gets the ALTO text for the specified page.
    ///
    /// # Arguments
    ///
    /// * `page` - Page number.
    ///
    /// # Returns
    ///
    /// Returns the ALTO text for the specified page as a string.
    pub fn get_alto_text(&self, page: i32) -> Result<String> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.with_lazy_recognition(*handle, || {
            // SAFETY: `page` is a plain index; the returned allocation is checked for null before it is copied
            // and released.
            let text_ptr = unsafe { TessBaseAPIGetAltoText(*handle, page) };
            if text_ptr.is_null() {
                return Err(TesseractError::OcrError);
            }
            // SAFETY: `text_ptr` is non-null and was returned by the Tesseract text API, which hands over a
            // NUL-terminated allocation released only by TessDeleteText; the guard frees it exactly once. ~keep
            unsafe { copy_owned_native_text(text_ptr) }
        })
    }

    /// Gets the TSV text for the specified page.
    ///
    /// # Arguments
    ///
    /// * `page` - Page number.
    ///
    /// # Returns
    ///
    /// Returns the TSV text for the specified page as a string.
    pub fn get_tsv_text(&self, page: i32) -> Result<String> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.with_lazy_recognition(*handle, || {
            let _call = NativeCall::start().ok_or(TesseractError::OcrError)?;
            // SAFETY: `page` is a plain index; the returned allocation is checked for null before it is copied
            // and released.
            let text_ptr = unsafe { TessBaseAPIGetTsvText(*handle, page) };
            if text_ptr.is_null() {
                return Err(TesseractError::OcrError);
            }
            // SAFETY: `text_ptr` is non-null and was returned by the Tesseract text API, which hands over a
            // NUL-terminated allocation released only by TessDeleteText; the guard frees it exactly once. ~keep
            unsafe { copy_owned_native_text(text_ptr) }
        })
    }

    /// Sets the input name.
    ///
    /// # Arguments
    ///
    /// * `name` - Name of the input.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if setting the input name is successful, otherwise returns an error.
    pub fn set_input_name(&self, name: &str) -> Result<()> {
        let name = CString::new(name).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: `name` keeps its NUL-terminated buffer for the call, during which Tesseract copies it.
        // The held handle lock keeps the engine live and unchanged for the call.
        unsafe { TessBaseAPISetInputName(*handle, name.as_ptr()) };
        Ok(())
    }

    /// Gets the input name.
    ///
    /// # Returns
    ///
    /// Returns the input name as a string.
    pub fn get_input_name(&self) -> Result<String> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: A non-null result points at the engine's internal input name, which is copied while the
        // lock is still held.
        let name_ptr = unsafe { TessBaseAPIGetInputName(*handle) };
        if name_ptr.is_null() {
            return Err(TesseractError::NullPointerError);
        }
        // SAFETY: `name_ptr` is non-null and points at the engine's NUL-terminated internal string; the held
        // lock keeps it valid for this copy.
        let c_str = unsafe { CStr::from_ptr(name_ptr) };
        Ok(c_str.to_str()?.to_owned())
    }

    /// Gets the data path.
    ///
    /// # Returns
    ///
    /// Returns the data path as a string.
    pub fn get_datapath(&self) -> Result<String> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: A non-null result points at the engine's internal data path, which is copied while the
        // lock is still held.
        let path_ptr = unsafe { TessBaseAPIGetDatapath(*handle) };
        if path_ptr.is_null() {
            return Err(TesseractError::NullPointerError);
        }
        // SAFETY: `path_ptr` is non-null and points at the engine's NUL-terminated internal string; the held
        // lock keeps it valid for this copy.
        let c_str = unsafe { CStr::from_ptr(path_ptr) };
        Ok(c_str.to_str()?.to_owned())
    }

    /// Gets the source Y resolution.
    ///
    /// # Returns
    ///
    /// Returns the source Y resolution as an integer.
    pub fn get_source_y_resolution(&self) -> Result<i32> {
        // The lock serializes access to the pointer slot. It cannot prove that the
        // pointer is a live TessBaseAPI: the slot is private and only `new` and `clone` fill it, but a
        // Clone whose TessBaseAPICreate failed stores null there (#3228). ~keep
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: Sound only if the handle is a live engine, per the note above. The call
        // then returns a scalar, -1 when no image has created a thresholder.
        Ok(unsafe { TessBaseAPIGetSourceYResolution(*handle) })
    }

    /// Gets the thresholded image.
    ///
    /// # Returns
    ///
    /// Returns one extra reference to the engine's own binary `PIX`, not a copy. The caller
    /// releases it with `pixDestroy` and must not read its pixels while or after `recognize`
    /// runs on this engine, which edits them in place. Use `thresholded_image` for an
    /// independent copy.
    pub fn get_thresholded_image(&self) -> Result<*mut c_void> {
        // The lock serializes access to the pointer slot. It cannot prove that the
        // pointer is a live TessBaseAPI: the slot is private and only `new` and `clone` fill it, but a
        // Clone whose TessBaseAPICreate failed stores null there (#3228). ~keep
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: Sound only if the handle is a live engine, per the note above. This is not a
        // pure query: it thresholds lazily, writing the engine's binary image under the lock.
        // A non-null result is pixClone of that PIX, the same object with one more reference.
        let pix = unsafe { TessBaseAPIGetThresholdedImage(*handle) };
        if pix.is_null() {
            Err(TesseractError::NullPointerError)
        } else {
            Ok(pix)
        }
    }

    /// The binary image the last `recognize` read, owned by the caller; a second engine can read
    /// the same pixels with `set_image_2` after the source image is gone.
    #[cfg(any(feature = "build-tesseract", feature = "build-tesseract-wasm"))]
    pub fn thresholded_image(&self) -> Result<crate::Pix> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: The locked engine returns null or one owned clone of its binary image.
        // Keep the lock held while copying and releasing that reference.
        unsafe { crate::Pix::copy_owned_reference(TessBaseAPIGetThresholdedImage(*handle)) }
    }

    /// Gets the box text for the specified page.
    ///
    /// # Arguments
    ///
    /// * `page` - Page number.
    ///
    /// # Returns
    ///
    /// Returns the box text for the specified page as a string.
    pub fn get_box_text(&self, page: i32) -> Result<String> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.with_lazy_recognition(*handle, || {
            // SAFETY: `page` is a plain index; the returned text allocation is null-checked and then adopted by
            // `copy_owned_native_text` below.
            let text_ptr = unsafe { TessBaseAPIGetBoxText(*handle, page) };
            if text_ptr.is_null() {
                return Err(TesseractError::OcrError);
            }
            // SAFETY: `text_ptr` is non-null and was returned by the Tesseract text API, which hands over a
            // NUL-terminated allocation released only by TessDeleteText; the guard frees it exactly once. ~keep
            unsafe { copy_owned_native_text(text_ptr) }
        })
    }

    /// Gets the LSTM box text for the specified page.
    ///
    /// # Arguments
    ///
    /// * `page` - Page number.
    ///
    /// # Returns
    ///
    /// Returns the LSTM box text for the specified page as a string.
    pub fn get_lstm_box_text(&self, page: i32) -> Result<String> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.with_lazy_recognition(*handle, || {
            // SAFETY: `page` is a plain index; the returned text allocation is null-checked and then adopted by
            // `copy_owned_native_text` below.
            let text_ptr = unsafe { TessBaseAPIGetLSTMBoxText(*handle, page) };
            if text_ptr.is_null() {
                return Err(TesseractError::OcrError);
            }
            // SAFETY: `text_ptr` is non-null and was returned by the Tesseract text API, which hands over a
            // NUL-terminated allocation released only by TessDeleteText; the guard frees it exactly once. ~keep
            unsafe { copy_owned_native_text(text_ptr) }
        })
    }

    /// Gets the word str box text for the specified page.
    ///
    /// # Arguments
    ///
    /// * `page` - Page number.
    ///
    /// # Returns
    ///
    /// Returns the word str box text for the specified page as a string.
    pub fn get_word_str_box_text(&self, page: i32) -> Result<String> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.with_lazy_recognition(*handle, || {
            // SAFETY: `page` is a plain index; the returned text allocation is null-checked and then adopted by
            // `copy_owned_native_text` below.
            let text_ptr = unsafe { TessBaseAPIGetWordStrBoxText(*handle, page) };
            if text_ptr.is_null() {
                return Err(TesseractError::OcrError);
            }
            // SAFETY: `text_ptr` is non-null and was returned by the Tesseract text API, which hands over a
            // NUL-terminated allocation released only by TessDeleteText; the guard frees it exactly once. ~keep
            unsafe { copy_owned_native_text(text_ptr) }
        })
    }

    /// Gets the UNLV text.
    ///
    /// # Returns
    ///
    /// Returns the UNLV text as a string.
    pub fn get_unlv_text(&self) -> Result<String> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.with_lazy_recognition(*handle, || {
            // SAFETY: The returned text allocation is null-checked and then adopted by `copy_owned_native_text`
            // below.
            let text_ptr = unsafe { TessBaseAPIGetUNLVText(*handle) };
            if text_ptr.is_null() {
                return Err(TesseractError::OcrError);
            }
            // SAFETY: `text_ptr` is non-null and was returned by the Tesseract text API, which hands over a
            // NUL-terminated allocation released only by TessDeleteText; the guard frees it exactly once. ~keep
            unsafe { copy_owned_native_text(text_ptr) }
        })
    }

    /// Gets all word confidences.
    ///
    /// # Returns
    ///
    /// Returns a vector of all word confidences.
    pub fn all_word_confidences(&self) -> Result<Vec<i32>> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.with_lazy_recognition(*handle, || {
            let _call = NativeCall::start().ok_or(TesseractError::OcrError)?;
            // SAFETY: The returned int array is a new allocation this function owns and frees below;
            // The held handle lock keeps the engine live and unchanged for the call.
            let confidences_ptr = unsafe { TessBaseAPIAllWordConfidences(*handle) };
            if confidences_ptr.is_null() {
                return Err(TesseractError::OcrError);
            }
            let mut confidences = Vec::new();
            let mut i = 0;
            // SAFETY: A non-null result from a live engine is an owned int array terminated by -1; starting at
            // zero and advancing only past a non-sentinel entry keeps the read inside the allocation.
            while unsafe { *confidences_ptr.offset(i) } != -1 {
                // SAFETY: The loop condition just read this entry at the same index, so the read is in bounds.
                confidences.push(unsafe { *confidences_ptr.offset(i) });
                i += 1;
            }
            // SAFETY: The original allocation is released once, after every value has been copied.
            unsafe { TessDeleteIntArray(confidences_ptr) };
            Ok(confidences)
        })
    }

    /// Adapts to the word string.
    ///
    /// # Arguments
    ///
    /// * `mode` - Mode.
    /// * `wordstr` - Word string.
    ///
    /// # Returns
    ///
    /// Returns `true` if adaptation is successful, otherwise returns `false`.
    pub fn adapt_to_word_str(&self, mode: i32, wordstr: &str) -> Result<bool> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        let _call = NativeCall::start().ok_or(TesseractError::OcrError)?;
        // AdaptToWordStr may recognize on demand and then replaces the page results. ~keep
        self.invalidate_results();
        let wordstr = CString::new(wordstr).map_err(|_| TesseractError::NullByteInString)?;
        // SAFETY: `wordstr` keeps its NUL-terminated buffer for the call; the results were invalidated
        // above because adaptation may replace them.
        let result = unsafe { TessBaseAPIAdaptToWordStr(*handle, mode, wordstr.as_ptr()) };
        Ok(result != 0)
    }

    /// Detects the orientation and script.
    ///
    /// # Returns
    ///
    /// Returns a tuple containing the orientation in degrees, the orientation confidence, the script name, and the script confidence.
    pub fn detect_os(&self) -> Result<(i32, f32, String, f32)> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        let _call = NativeCall::start().ok_or(TesseractError::OcrError)?;
        let mut orient_deg = 0;
        let mut orient_conf = 0.0;
        let mut script_name_ptr: *const c_char = std::ptr::null();
        let mut script_conf = 0.0;
        // SAFETY: All out slots are initialized locals the shim writes through, and it may leave the script
        // pointer null, which the caller handles.
        // The held handle lock keeps the engine live and unchanged for the call.
        #[cfg(all(feature = "build-tesseract", not(target_arch = "wasm32")))]
        let result = unsafe {
            shim::xberg_tess_detect_orientation_script(
                *handle,
                &mut orient_deg,
                &mut orient_conf,
                &mut script_name_ptr,
                &mut script_conf,
            )
        };
        // SAFETY: Same contract as the shim call above: initialized out slots, a possibly null script
        // pointer the caller handles, and a live engine under the held lock.
        #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
        let result = unsafe {
            TessBaseAPIDetectOrientationScript(
                *handle,
                &mut orient_deg,
                &mut orient_conf,
                &mut script_name_ptr,
                &mut script_conf,
            )
        };
        if result == 0 {
            return Err(TesseractError::OcrError);
        }
        let script_name = if !script_name_ptr.is_null() {
            // SAFETY: DetectOrientationScript borrows this NUL-terminated name from its
            // UNICHARSET; the locked engine owns it, so copy it without TessDeleteText. ~keep
            let c_str = unsafe { CStr::from_ptr(script_name_ptr) };
            copy_borrowed_script_name(c_str)?
        } else {
            String::new()
        };
        Ok((orient_deg, orient_conf, script_name, script_conf))
    }

    /// Sets the minimum orientation margin.
    ///
    /// # Arguments
    ///
    /// * `margin` - Minimum orientation margin.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if setting the minimum orientation margin is successful, otherwise returns an error.
    pub fn set_min_orientation_margin(&self, margin: f64) -> Result<()> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: The margin is passed by value into the engine.
        // The held handle lock keeps the engine live and unchanged for the call.
        unsafe { TessBaseAPISetMinOrientationMargin(*handle, margin) };
        Ok(())
    }

    /// Gets the page iterator.
    ///
    /// # Returns
    ///
    /// Returns a `PageIterator` object.
    pub fn get_page_iterator(&self) -> Result<PageIterator<'_>> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: A non-null result is a new iterator allocation for the current recognition result; the
        // null check rejects failure and `PageIterator::from_raw` adopts the allocation.
        let iterator = unsafe { TessBaseAPIGetIterator(*handle) };
        if iterator.is_null() {
            return Err(TesseractError::NullPointerError);
        }
        // SAFETY: `iterator` is non-null and was created by this engine, whose handle lock is held, from
        // the result at the current epoch; nothing else owns it. ~keep
        Ok(unsafe { PageIterator::from_raw(self, self.results_epoch(), iterator) })
    }

    /// Sets the input image.
    ///
    /// # Arguments
    ///
    /// * `pix` - Pointer to the input image.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if setting the input image is successful, otherwise returns an error.
    pub fn set_input_image(&self, pix: *mut c_void) -> Result<()> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        // SAFETY: `pix` is the caller's Leptonica PIX, whose liveness this signature cannot check (#3228);
        // the engine takes it as its input image for the call's duration.
        unsafe { TessBaseAPISetInputImage(*handle, pix) };
        Ok(())
    }

    /// Gets the input image.
    ///
    /// # Returns
    ///
    /// Returns a pointer to the input image.
    pub fn get_input_image(&self) -> Result<*mut c_void> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: A non-null result is the engine's own PIX, valid only while the engine keeps it; the lock
        // is held for that reason and the pointer is not freed here.
        let pix = unsafe { TessBaseAPIGetInputImage(*handle) };
        if pix.is_null() {
            Err(TesseractError::NullPointerError)
        } else {
            Ok(pix)
        }
    }

    /// Sets the output name.
    ///
    /// # Arguments
    ///
    /// * `name` - Name of the output.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if setting the output name is successful, otherwise returns an error.
    pub fn set_output_name(&self, name: &str) -> Result<()> {
        let name = CString::new(name).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: `name` keeps its NUL-terminated buffer for the call, during which Tesseract copies it.
        // The held handle lock keeps the engine live and unchanged for the call.
        unsafe { TessBaseAPISetOutputName(*handle, name.as_ptr()) };
        Ok(())
    }

    /// Sets the debug variable.
    ///
    /// # Arguments
    ///
    /// * `name` - Name of the variable.
    /// * `value` - Value of the variable.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if setting the debug variable is successful, otherwise returns an error.
    pub fn set_debug_variable(&self, name: &str, value: &str) -> Result<()> {
        let name = CString::new(name).map_err(|_| TesseractError::NullByteInString)?;
        let value = CString::new(value).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: Both C strings keep their buffers for the call, during which Tesseract copies them.
        // The held handle lock keeps the engine live and unchanged for the call.
        let result = unsafe { TessBaseAPISetDebugVariable(*handle, name.as_ptr(), value.as_ptr()) };
        if result != 1 {
            Err(TesseractError::SetVariableError)
        } else {
            Ok(())
        }
    }

    /// Prints the variables to a file.
    ///
    /// # Arguments
    ///
    /// * `filename` - Name of the file to print the variables to.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if printing the variables to the file is successful, otherwise returns an error.
    pub fn print_variables_to_file(&self, filename: &str) -> Result<()> {
        let filename = CString::new(filename).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: `filename` keeps its NUL-terminated buffer for the call.
        // The held handle lock keeps the engine live and unchanged for the call.
        let result = unsafe { TessBaseAPIPrintVariablesToFile(*handle, filename.as_ptr()) };
        if result != 0 {
            Err(TesseractError::IoError)
        } else {
            Ok(())
        }
    }

    /// Initializes for analysing a page.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if initialization is successful, otherwise returns an error.
    pub fn init_for_analyse_page(&self) -> Result<()> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        // SAFETY: The engine is initialized; the call only resets its layout state.
        // The held handle lock keeps the engine live and unchanged for the call.
        #[cfg(all(feature = "build-tesseract", not(target_arch = "wasm32")))]
        let result = unsafe { shim::xberg_tess_init_for_analyse_page(*handle) };
        // SAFETY: Same contract as the shim call above.
        #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
        let result = {
            unsafe { TessBaseAPIInitForAnalysePage(*handle) };
            0
        };
        if result == 0 {
            Ok(())
        } else {
            Err(TesseractError::OcrError)
        }
    }
    /// Reads the configuration file.
    ///
    /// # Arguments
    ///
    /// * `filename` - Name of the configuration file.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if reading the configuration file is successful, otherwise returns an error.
    pub fn read_config_file(&self, filename: &str) -> Result<()> {
        let filename = CString::new(filename).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: `filename` keeps its NUL-terminated buffer for the call.
        // The held handle lock keeps the engine live and unchanged for the call.
        unsafe { TessBaseAPIReadConfigFile(*handle, filename.as_ptr()) };
        Ok(())
    }

    /// Reads the debug configuration file.
    ///
    /// # Arguments
    ///
    /// * `filename` - Name of the debug configuration file.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if reading the debug configuration file is successful, otherwise returns an error.
    pub fn read_debug_config_file(&self, filename: &str) -> Result<()> {
        let filename = CString::new(filename).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: `filename` keeps its NUL-terminated buffer for the call.
        // The held handle lock keeps the engine live and unchanged for the call.
        unsafe { TessBaseAPIReadDebugConfigFile(*handle, filename.as_ptr()) };
        Ok(())
    }

    /// Gets the thresholded image scale factor.
    ///
    /// # Returns
    ///
    /// Returns the thresholded image scale factor as an integer.
    pub fn get_thresholded_image_scale_factor(&self) -> Result<i32> {
        // The lock serializes access to the pointer slot. It cannot prove that the
        // pointer is a live TessBaseAPI: the slot is private and only `new` and `clone` fill it, but a
        // Clone whose TessBaseAPICreate failed stores null there (#3228). ~keep
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: Sound only if the handle is a live engine, per the note above. The call
        // then returns a scalar, zero when no image has created a thresholder.
        Ok(unsafe { TessBaseAPIGetThresholdedImageScaleFactor(*handle) })
    }

    /// Processes the pages.
    ///
    /// # Arguments
    ///
    /// * `filename` - Name of the file to process.
    /// * `retry_config` - Retry configuration.
    /// * `timeout_millisec` - Timeout in milliseconds.
    ///
    /// # Returns
    ///
    /// Returns the text of every processed page as a string.
    pub fn process_pages(&self, filename: &str, retry_config: Option<&str>, timeout_millisec: i32) -> Result<String> {
        let filename = CString::new(filename).map_err(|_| TesseractError::NullByteInString)?;
        let retry_config_cstr = retry_config
            .map(|s| CString::new(s).map_err(|_| TesseractError::NullByteInString))
            .transpose()?;
        let retry_ptr = retry_config_cstr.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        let scratch = ScratchDir::create()?;
        let output_base = scratch.path.join("pages");
        let output_base = output_base.to_str().ok_or(TesseractError::IoError)?;
        let renderer = TessResultRenderer::new_text_renderer(output_base)?;
        let renderer_handle = renderer.raw_handle()?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        // `TessBaseAPIProcessPages` returns a success flag; the text of every page is written
        // by the renderer, so it is read back from the renderer's output file. ~keep
        // SAFETY: `filename` and `retry_ptr` (when non-null) stay live for the call, and `renderer_handle`
        // is borrowed from the renderer kept alive until after the lock is dropped.
        // The held handle lock keeps the engine live and unchanged for the call.
        let succeeded = unsafe {
            TessBaseAPIProcessPages(*handle, filename.as_ptr(), retry_ptr, timeout_millisec, renderer_handle)
        } != 0;
        drop(handle);
        drop(renderer);
        if !succeeded {
            return Err(TesseractError::ProcessPagesError);
        }
        let bytes = std::fs::read(scratch.path.join("pages.txt")).map_err(|_| TesseractError::IoError)?;
        Ok(String::from_utf8(bytes).map_err(|e| e.utf8_error())?)
    }

    /// Gets the initial languages as a string.
    ///
    /// # Returns
    ///
    /// Returns the initial languages as a string.
    pub fn get_init_languages_as_string(&self) -> Result<String> {
        // The lock serializes access to the pointer slot. It cannot prove that the
        // pointer is a live TessBaseAPI: the slot is private and only `new` and `clone` fill it, but a
        // Clone whose TessBaseAPICreate failed stores null there (#3228). ~keep
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: Sound only if the handle is a live engine, per the note above. The
        // query then returns a pointer into the engine-owned `language_` string and
        // transfers no ownership. ~keep
        let result = unsafe { TessBaseAPIGetInitLanguagesAsString(*handle) };
        if result.is_null() {
            Err(TesseractError::NullPointerError)
        } else {
            // SAFETY: The pointer is non-null and NUL-terminated. `language_` changes only
            // through the Init and End calls, which take the handle lock held here, and
            // the `mark_idle` contract keeps `finalize_idle_engines` from freeing an
            // engine in use, so the string outlives this copy. The engine keeps ownership. ~keep
            let c_str = unsafe { CStr::from_ptr(result) };
            Ok(c_str.to_str()?.to_owned())
        }
    }

    /// Gets the loaded languages as a vector of strings.
    ///
    /// # Returns
    ///
    /// Returns a vector of loaded languages.
    pub fn get_loaded_languages(&self) -> Result<Vec<String>> {
        // The lock serializes access to the pointer slot. It cannot prove that the
        // pointer is a live TessBaseAPI: the slot is private and only `new` and `clone` fill it, but a
        // Clone whose TessBaseAPICreate failed stores null there (#3228). ~keep
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: Sound only if the handle is a live engine, per the note above. The
        // query then returns a new null-terminated array from MakeTextArray, which
        // string_vec_to_rust takes ownership of and frees. ~keep
        let vec_ptr = unsafe { TessBaseAPIGetLoadedLanguagesAsVector(*handle) };
        self.string_vec_to_rust(vec_ptr)
    }

    /// Gets the available languages as a vector of strings.
    ///
    /// # Returns
    ///
    /// Returns a vector of available languages.
    pub fn get_available_languages(&self) -> Result<Vec<String>> {
        // The lock serializes access to the pointer slot. It cannot prove that the
        // pointer is a live TessBaseAPI: the slot is private and only `new` and `clone` fill it, but a
        // Clone whose TessBaseAPICreate failed stores null there (#3228). ~keep
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: Sound only if the handle is a live engine, per the note above. The
        // query then returns a new null-terminated array from MakeTextArray, which
        // string_vec_to_rust takes ownership of and frees. ~keep
        let vec_ptr = unsafe { TessBaseAPIGetAvailableLanguagesAsVector(*handle) };
        self.string_vec_to_rust(vec_ptr)
    }

    /// Converts a vector of C strings to a Rust vector of strings.
    ///
    /// # Arguments
    ///
    /// * `vec_ptr` - Pointer to the vector of C strings.
    ///
    /// # Returns
    ///
    /// Returns a vector of strings.
    fn string_vec_to_rust(&self, vec_ptr: *mut *mut c_char) -> Result<Vec<String>> {
        if vec_ptr.is_null() {
            return Err(TesseractError::NullPointerError);
        }
        // The guard frees the array on every exit, including a UTF-8 conversion error. ~keep
        struct TextArrayGuard(*mut *mut c_char);
        impl Drop for TextArrayGuard {
            fn drop(&mut self) {
                // SAFETY: The guard holds the original non-null, null-terminated array
                // from MakeTextArray and drops once, so TessDeleteTextArray frees the
                // array and its strings exactly once. ~keep
                unsafe { TessDeleteTextArray(self.0) };
            }
        }
        let _text_array = TextArrayGuard(vec_ptr);
        let mut result = Vec::new();
        let mut i = 0;
        loop {
            // SAFETY: The guard keeps the array alive. The index starts at zero and
            // advances only after a non-null entry, so it reaches at most the final null. ~keep
            let str_ptr = unsafe { *vec_ptr.offset(i) };
            if str_ptr.is_null() {
                break;
            }
            // SAFETY: Each non-null array entry points to a NUL-terminated allocation.
            // It stays live under the guard while Rust copies it. ~keep
            let c_str = unsafe { CStr::from_ptr(str_ptr) };
            result.push(c_str.to_str()?.to_owned());
            i += 1;
        }
        Ok(result)
    }

    /// Clears the adaptive classifier.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if clearing the adaptive classifier is successful, otherwise returns an error.
    pub fn clear_adaptive_classifier(&self) -> Result<()> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: The call only resets the engine's adaptive classifier.
        // The held handle lock keeps the engine live and unchanged for the call.
        unsafe { TessBaseAPIClearAdaptiveClassifier(*handle) };
        Ok(())
    }

    /// Clears the OCR engine.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if clearing the OCR engine is successful, otherwise returns an error.
    pub fn clear(&self) -> Result<()> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        let _call = NativeCall::start().ok_or(TesseractError::OcrError)?;
        // SAFETY: The shim reaches the same engine through the live handle.
        // The held handle lock keeps the engine live and unchanged for the call.
        #[cfg(all(feature = "build-tesseract", not(target_arch = "wasm32")))]
        let result = unsafe { shim::xberg_tess_clear(*handle) };
        // SAFETY: Same contract as the shim call above: Clear runs on the live engine under the
        // held lock and touches no Rust memory.
        #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
        let result = {
            unsafe { TessBaseAPIClear(*handle) };
            0
        };
        if result == 0 {
            Ok(())
        } else {
            Err(TesseractError::OcrError)
        }
    }

    /// Ends the OCR engine.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if ending the OCR engine is successful, otherwise returns an error.
    pub fn end(&self) -> Result<()> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        // SAFETY: The engine stays allocated; End only releases its recognition state.
        // The held handle lock keeps the engine live and unchanged for the call.
        unsafe { TessBaseAPIEnd(*handle) };
        Ok(())
    }

    /// Whether `utf8_character` is a unichar of the engine's character set.
    ///
    /// The legacy engine's ambiguity tables add n-grams such as `rn` to that set, so this also
    /// reports whether an engine loaded them.
    #[cfg(all(feature = "build-tesseract", not(target_arch = "wasm32")))]
    pub fn is_valid_character(&self, utf8_character: &str) -> Result<bool> {
        let utf8_character = CString::new(utf8_character).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: `utf8_character` keeps its NUL-terminated buffer for the call, which only reads
        // the engine's character set under the held handle lock.
        match unsafe { shim::xberg_tess_is_valid_character(*handle, utf8_character.as_ptr()) } {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(TesseractError::OcrError),
        }
    }

    /// Checks if a word is valid.
    ///
    /// # Arguments
    ///
    /// * `word` - Word to check.
    ///
    /// # Returns
    ///
    /// Returns `true` if the word is valid, otherwise returns `false`.
    pub fn is_valid_word(&self, word: &str) -> Result<i32> {
        let word = CString::new(word).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: `word` keeps its NUL-terminated buffer for the call, which only reads the engine's
        // dictionary.
        Ok(unsafe { TessBaseAPIIsValidWord(*handle, word.as_ptr()) })
    }

    /// Gets the baseline direction of the first text line.
    ///
    /// # Returns
    ///
    /// Returns a tuple of the baseline offset in pixels and its slope. The pair is only returned
    /// when Tesseract reports success; layout analysis failure is an error.
    pub fn get_text_direction(&self) -> Result<(i32, f32)> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        let _call = NativeCall::start().ok_or(TesseractError::AnalyseLayoutError)?;
        // GetTextDirection runs AnalyseLayout, which deletes the page results of a finished recognition. ~keep
        self.invalidate_results();
        let mut out_offset = 0;
        let mut out_slope = 0.0;
        // SAFETY: Both out slots are initialized locals Tesseract writes through; the results were
        // invalidated above because layout analysis replaces them.
        let succeeded = unsafe { TessBaseAPIGetTextDirection(*handle, &mut out_offset, &mut out_slope) } != 0;
        if succeeded {
            Ok((out_offset, out_slope))
        } else {
            Err(TesseractError::AnalyseLayoutError)
        }
    }

    /// Initializes the OCR engine.
    ///
    /// # Arguments
    ///
    /// * `datapath` - Path to the data directory.
    /// * `language` - Language to use.
    /// * `oem` - OCR engine mode.
    /// * `configs` - Configuration strings.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if initializing the OCR engine is successful, otherwise returns an error.
    pub fn init_1(&self, datapath: &str, language: &str, oem: i32, configs: &[&str]) -> Result<()> {
        let datapath = CString::new(datapath).map_err(|_| TesseractError::NullByteInString)?;
        let language = CString::new(language).map_err(|_| TesseractError::NullByteInString)?;
        let config_ptrs: Vec<_> = configs
            .iter()
            .map(|&s| CString::new(s).map_err(|_| TesseractError::NullByteInString))
            .collect::<Result<_>>()?;
        let config_ptr_ptrs: Vec<_> = config_ptrs.iter().map(|cs| cs.as_ptr()).collect();
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        let _call = NativeCall::start().ok_or(TesseractError::InitError)?;
        // SAFETY: `datapath` and `language` are NUL-terminated buffers, `config_ptrs` keeps the config
        // strings alive, and `config_ptr_ptrs` holds their pointers; all outlive the call.
        // The held handle lock keeps the engine live and unchanged for the call.
        let result = unsafe {
            TessBaseAPIInit1(
                *handle,
                datapath.as_ptr(),
                language.as_ptr(),
                oem,
                config_ptr_ptrs.as_ptr(),
                config_ptrs.len() as c_int,
            )
        };
        if result != 0 {
            Err(TesseractError::InitError)
        } else {
            Ok(())
        }
    }

    /// Initializes the OCR engine.
    ///
    /// # Arguments
    ///
    /// * `datapath` - Path to the data directory.
    /// * `language` - Language to use.
    /// * `oem` - OCR engine mode.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if initializing the OCR engine is successful, otherwise returns an error.
    pub fn init_2(&self, datapath: &str, language: &str, oem: i32) -> Result<()> {
        let datapath = CString::new(datapath).map_err(|_| TesseractError::NullByteInString)?;
        let language = CString::new(language).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        let _call = NativeCall::start().ok_or(TesseractError::InitError)?;
        // SAFETY: `datapath` and `language` are NUL-terminated buffers that outlive the call.
        // The held handle lock keeps the engine live and unchanged for the call.
        let result = unsafe { TessBaseAPIInit2(*handle, datapath.as_ptr(), language.as_ptr(), oem) };
        if result != 0 {
            Err(TesseractError::InitError)
        } else {
            Ok(())
        }
    }

    /// Initializes the OCR engine.
    ///
    /// # Arguments
    ///
    /// * `datapath` - Path to the data directory.
    /// * `language` - Language to use.
    /// * `oem` - OCR engine mode.
    /// * `configs` - Configuration strings.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if initializing the OCR engine is successful, otherwise returns an error.
    pub fn init_4(&self, datapath: &str, language: &str, oem: i32, configs: &[&str]) -> Result<()> {
        let datapath = CString::new(datapath).map_err(|_| TesseractError::NullByteInString)?;
        let language = CString::new(language).map_err(|_| TesseractError::NullByteInString)?;
        let config_ptrs: Vec<_> = configs
            .iter()
            .map(|&s| CString::new(s).map_err(|_| TesseractError::NullByteInString))
            .collect::<Result<_>>()?;
        let config_ptr_ptrs: Vec<_> = config_ptrs.iter().map(|cs| cs.as_ptr()).collect();
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        let _call = NativeCall::start().ok_or(TesseractError::InitError)?;
        // SAFETY: `datapath` and `language` are NUL-terminated buffers, `config_ptrs` keeps the config
        // strings alive, and the null var arrays are paired with zero counts, so nothing is read
        // through them.
        // The held handle lock keeps the engine live and unchanged for the call.
        let result = unsafe {
            TessBaseAPIInit4(
                *handle,
                datapath.as_ptr(),
                language.as_ptr(),
                oem,
                config_ptr_ptrs.as_ptr(),
                config_ptrs.len() as c_int,
                std::ptr::null(),
                std::ptr::null(),
                0,
                0,
            )
        };
        if result != 0 {
            Err(TesseractError::InitError)
        } else {
            Ok(())
        }
    }

    /// Initializes the OCR engine.
    ///
    /// # Arguments
    ///
    /// * `data` - Raw data.
    /// * `data_size` - Size of the data.
    /// * `language` - Language to use.
    /// * `oem` - OCR engine mode.
    /// * `configs` - Configuration strings.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if initializing the OCR engine is successful, otherwise returns an error.
    pub fn init_5(&self, data: &[u8], data_size: i32, language: &str, oem: i32, configs: &[&str]) -> Result<()> {
        let language = CString::new(language).map_err(|_| TesseractError::NullByteInString)?;
        let config_ptrs: Vec<_> = configs
            .iter()
            .map(|&s| CString::new(s).map_err(|_| TesseractError::NullByteInString))
            .collect::<Result<_>>()?;
        let config_ptr_ptrs: Vec<_> = config_ptrs.iter().map(|cs| cs.as_ptr()).collect();
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        let _call = NativeCall::start().ok_or(TesseractError::InitError)?;
        // SAFETY: The call reads `data_size` bytes from `data`, a bound the caller must keep within the
        // slice; the language and config strings outlive the call.
        // The held handle lock keeps the engine live and unchanged for the call.
        let result = unsafe {
            TessBaseAPIInit5(
                *handle,
                data.as_ptr(),
                data_size,
                language.as_ptr(),
                oem,
                config_ptr_ptrs.as_ptr(),
                config_ptrs.len() as c_int,
                std::ptr::null(),
                std::ptr::null(),
                0,
                0,
            )
        };
        if result != 0 {
            Err(TesseractError::InitError)
        } else {
            Ok(())
        }
    }

    /// Sets the image for OCR processing.
    ///
    /// # Arguments
    ///
    /// * `image_data` - Raw image data.
    /// * `width` - Width of the image.
    /// * `height` - Height of the image.
    /// * `bytes_per_pixel` - Number of bytes per pixel (e.g., 3 for RGB, 1 for grayscale).
    /// * `bytes_per_line` - Number of bytes per line (usually width * bytes_per_pixel, but might be padded).
    pub fn set_image(
        &self,
        image_data: &[u8],
        width: i32,
        height: i32,
        bytes_per_pixel: i32,
        bytes_per_line: i32,
    ) -> Result<()> {
        validate_image_buffer(image_data.len(), width, height, bytes_per_pixel, bytes_per_line)?;

        // The lock serializes access to the pointer slot. It cannot prove that the
        // pointer is a live TessBaseAPI: the slot is private and only `new` and `clone` fill it, but a
        // Clone whose TessBaseAPICreate failed stores null there (#3228). ~keep
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();

        // SAFETY: Sound only if the handle is a live engine, per the note above.
        // validate_image_buffer checked that `image_data` holds `height` rows of
        // `bytes_per_line` bytes, each at least `width * bytes_per_pixel` wide. The
        // thresholder copies the buffer into its own PIX and keeps no pointer to it.
        #[cfg(all(feature = "build-tesseract", not(target_arch = "wasm32")))]
        let result = unsafe {
            shim::xberg_tess_set_image(
                *handle,
                image_data.as_ptr(),
                width,
                height,
                bytes_per_pixel,
                bytes_per_line,
            )
        };
        // SAFETY: Same contract as the shim call above.
        #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
        let result = {
            unsafe {
                TessBaseAPISetImage(
                    *handle,
                    image_data.as_ptr(),
                    width,
                    height,
                    bytes_per_pixel,
                    bytes_per_line,
                );
            }
            0
        };
        if result == 0 {
            Ok(())
        } else {
            Err(TesseractError::OcrError)
        }
    }

    /// Sets the image for OCR processing.
    ///
    /// # Arguments
    ///
    /// * `pix` - Valid Leptonica `PIX *` pointer that remains alive for this call.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` after Tesseract has synchronously copied the image.
    ///
    /// The caller must also exclude concurrent access while Tesseract can mutate
    /// the input. This raw-pointer contract is tracked in #3228.
    pub fn set_image_2(&self, pix: *mut c_void) -> Result<()> {
        // The lock serializes access to the pointer slot. It cannot prove that the
        // pointer is a live TessBaseAPI: the slot is private and only `new` and `clone` fill it, but a
        // Clone whose TessBaseAPICreate failed stores null there (#3228). ~keep
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        // This safe function cannot check `pix`. Soundness rests on the caller passing a live
        // PIX that no other thread uses during the call, the contract tracked in #3228. The
        // thresholder copies the image and keeps no reference to `pix`, but Tesseract strips
        // a PNG alpha channel by rewriting `pix` in place first. ~keep
        // SAFETY: The safe signature cannot check `pix`: soundness rests on the caller passing a live PIX
        // that no other thread uses during the call (the contract in #3228), and Tesseract may
        // rewrite it in place before copying it.
        #[cfg(all(feature = "build-tesseract", not(target_arch = "wasm32")))]
        let result = unsafe { shim::xberg_tess_set_image_2(*handle, pix) };
        // SAFETY: Same contract as the shim call above.
        #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
        let result = {
            unsafe { TessBaseAPISetImage2(*handle, pix) };
            0
        };
        if result == 0 {
            Ok(())
        } else {
            Err(TesseractError::OcrError)
        }
    }

    /// Sets the source resolution for the image.
    ///
    /// # Arguments
    ///
    /// * `ppi` - PPI of the image.
    ///
    /// # Returns
    ///
    /// Always returns `Ok(())`. Tesseract ignores the value when no image is set, and every
    /// `set_image` resets it, so call this after `set_image`.
    pub fn set_source_resolution(&self, ppi: i32) -> Result<()> {
        // The lock serializes access to the pointer slot. It cannot prove that the
        // pointer is a live TessBaseAPI: the slot is private and only `new` and `clone` fill it, but a
        // Clone whose TessBaseAPICreate failed stores null there (#3228). ~keep
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: Sound only if the handle is a live engine, per the note above. The call
        // passes only a scalar to the thresholder, if one exists.
        unsafe { TessBaseAPISetSourceResolution(*handle, ppi) };
        Ok(())
    }

    /// Sets the rectangle for OCR processing.
    ///
    /// # Arguments
    ///
    /// * `left` - Left coordinate.
    /// * `top` - Top coordinate.
    /// * `width` - Width.
    /// * `height` - Height.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if setting the rectangle is successful, otherwise returns an error.
    pub fn set_rectangle(&self, left: i32, top: i32, width: i32, height: i32) -> Result<()> {
        // The lock serializes access to the pointer slot. It cannot prove that the
        // pointer is a live TessBaseAPI: the slot is private and only `new` and `clone` fill it, but a
        // Clone whose TessBaseAPICreate failed stores null there (#3228). ~keep
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        // SAFETY: Sound only if the handle is a live engine, per the note above. The call
        // passes only scalars to the thresholder and is a no-op when none exists.
        unsafe { TessBaseAPISetRectangle(*handle, left, top, width, height) };
        Ok(())
    }

    /// Performs OCR on the set image and returns the recognized text.
    ///
    /// # Returns
    ///
    /// Returns the recognized text as a String if successful, otherwise returns an error.
    pub fn get_utf8_text(&self) -> Result<String> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.with_lazy_recognition(*handle, || {
            let _call = NativeCall::start().ok_or(TesseractError::OcrError)?;

            if *handle == std::ptr::null_mut() {
                return Err(TesseractError::UninitializedError);
            }

            // SAFETY: The handle was checked for null above and the returned allocation is null-checked below;
            // The held handle lock keeps the engine live and unchanged for the call.
            #[cfg(all(feature = "build-tesseract", not(target_arch = "wasm32")))]
            let text_ptr = unsafe { shim::xberg_tess_get_utf8_text(*handle) };
            // SAFETY: Same contract as the shim call above: a live engine under the held lock, and a
            // returned allocation that is null-checked before it is copied and released.
            #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
            let text_ptr = unsafe { TessBaseAPIGetUTF8Text(*handle) };
            if text_ptr.is_null() {
                return Err(TesseractError::OcrError);
            }

            // SAFETY: `text_ptr` is non-null and was returned by TessBaseAPIGetUTF8Text, which hands over a
            // NUL-terminated allocation released only by TessDeleteText; the guard frees it exactly once. ~keep
            let result = unsafe { copy_owned_native_text(text_ptr) }?;

            ensure_tesseract_cleanup_registered();
            Ok(result)
        })
    }

    /// Gets the iterator for the OCR results.
    ///
    /// # Returns
    ///
    /// Returns the iterator for the OCR results as a `ResultIterator` if successful, otherwise returns an error.
    pub fn get_iterator(&self) -> Result<ResultIterator<'_>> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: A non-null result is a new iterator allocation for the current result; `ResultIterator`
        // adopts it below and the null check rejects failure.
        let iterator = unsafe { TessBaseAPIGetIterator(*handle) };
        if iterator.is_null() {
            Err(TesseractError::NullPointerError)
        } else {
            // SAFETY: `iterator` is non-null and was created by this engine, whose handle lock is held, from
            // the result at the current epoch; nothing else owns it. ~keep
            Ok(unsafe { ResultIterator::from_raw(self, self.results_epoch(), iterator) })
        }
    }

    /// Gets the mutable iterator for the OCR results.
    ///
    /// # Returns
    ///
    /// Returns the mutable iterator for the OCR results as a `MutableIterator` if successful, otherwise returns an error.
    pub fn get_mutable_iterator(&self) -> Result<MutableIterator<'_>> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: A non-null result is a new mutable iterator allocation for the current result; the null
        // check rejects failure and `MutableIterator` adopts it below.
        let iterator = unsafe { TessBaseAPIGetMutableIterator(*handle) };
        if iterator.is_null() {
            Err(TesseractError::NullPointerError)
        } else {
            // SAFETY: `iterator` is non-null and was created by this engine, whose handle lock is held, from
            // the result at the current epoch; nothing else owns it. ~keep
            Ok(unsafe { MutableIterator::from_raw(self, self.results_epoch(), iterator) })
        }
    }

    /// Analyzes the layout of the image.
    ///
    /// # Returns
    ///
    /// Returns the layout of the image as a `PageIterator` if successful, otherwise returns an error.
    pub fn analyse_layout(&self) -> Result<PageIterator<'_>> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        let _call = NativeCall::start().ok_or(TesseractError::AnalyseLayoutError)?;
        // SAFETY: A non-null result is a new iterator over the layout analysis just run; the null check
        // rejects failure and `PageIterator` adopts it below.
        let iterator = unsafe { TessBaseAPIAnalyseLayout(*handle) };
        if iterator.is_null() {
            Err(TesseractError::NullPointerError)
        } else {
            // SAFETY: `iterator` is non-null and was created by this engine, whose handle lock is held, from
            // the result at the current epoch; nothing else owns it. ~keep
            Ok(unsafe { PageIterator::from_raw(self, self.results_epoch(), iterator) })
        }
    }

    /// Gets the Unicode character for a given ID.
    ///
    /// # Arguments
    ///
    /// * `unichar_id` - ID of the Unicode character.
    ///
    /// # Returns
    ///
    /// Returns the Unicode character as a String if successful, otherwise returns an error.
    pub fn get_unichar(&self, unichar_id: i32) -> Result<String> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: A non-null result points at Tesseract's NUL-terminated static string for the id; it is
        // copied below and must not be freed by the caller.
        let char_ptr = unsafe { TessBaseAPIGetUnichar(*handle, unichar_id) };
        if char_ptr.is_null() {
            Err(TesseractError::NullPointerError)
        } else {
            // SAFETY: `char_ptr` is non-null and points at Tesseract's static NUL-terminated string; the copy
            // completes before the pointer is dropped.
            let c_str = unsafe { CStr::from_ptr(char_ptr) };
            Ok(c_str.to_str()?.to_owned())
        }
    }

    /// Gets a page iterator for analyzing layout and getting bounding boxes
    pub fn analyze_layout(&self) -> Result<PageIterator<'_>> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        let _call = NativeCall::start().ok_or(TesseractError::AnalyseLayoutError)?;
        // SAFETY: A non-null result is a new iterator over the layout analysis just run; the null check
        // rejects failure and `PageIterator` adopts it below.
        let iterator = unsafe { TessBaseAPIAnalyseLayout(*handle) };
        if iterator.is_null() {
            return Err(TesseractError::NullPointerError);
        }
        // SAFETY: `iterator` is non-null and was created by this engine, whose handle lock is held, from
        // the result at the current epoch; nothing else owns it. ~keep
        Ok(unsafe { PageIterator::from_raw(self, self.results_epoch(), iterator) })
    }

    /// Get all word bounding boxes in a single FFI call.
    ///
    /// Calls `TessBaseAPIGetWords` and returns every word bounding box as a
    /// [`BoundingBoxArray`].  This is more efficient than iterating via
    /// [`get_iterator`](Self::get_iterator) when only bounding boxes are needed.
    ///
    /// # Returns
    ///
    /// Returns a [`BoundingBoxArray`] containing `(x, y, width, height)` for every
    /// word detected on the current page, or an error if the engine returns null.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use xberg_tesseract::TesseractAPI;
    /// # let api = TesseractAPI::new().unwrap();
    /// # api.init("/tessdata", "eng").unwrap();
    /// # api.set_image(&[], 1, 1, 1, 1).unwrap();
    /// let words = api.get_words().unwrap();
    /// println!("{} words found", words.len());
    /// ```
    pub fn get_words(&self) -> Result<BoundingBoxArray> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: A non-null result is a new Leptonica BOXA this function owns; null is the documented
        // empty result and is returned without touching it.
        // The held handle lock keeps the engine live and unchanged for the call.
        let mut boxa: *mut c_void = std::ptr::null_mut();
        #[cfg(all(feature = "build-tesseract", not(target_arch = "wasm32")))]
        let status = unsafe { shim::xberg_tess_get_words(*handle, &mut boxa) };
        // SAFETY: Same contract as the shim call above.
        #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
        let status = {
            boxa = unsafe { TessBaseAPIGetWords(*handle, std::ptr::null_mut()) };
            0
        };
        if status != 0 {
            self.invalidate_results();
            return Err(TesseractError::OcrError);
        }
        if boxa.is_null() {
            return Ok(BoundingBoxArray {
                boxes: Vec::new(),
                block_ids: None,
                para_ids: None,
            });
        }
        // SAFETY: `boxa` is the non-null BOXA returned above and owned by this function for the rest of the
        // call; the count is read from it before any box is touched.
        let count = unsafe { boxaGetCount(boxa) };
        let mut boxes = Vec::with_capacity(boxa_count_to_usize(count));
        for i in 0..count {
            let mut x = 0_i32;
            let mut y = 0_i32;
            let mut w = 0_i32;
            let mut h = 0_i32;
            // SAFETY: `boxa` owns its boxes and `i` is below the count just read; the returned box is borrowed
            // from `boxa` and only used before `boxaDestroy`.
            let bx = unsafe { boxaGetBox(boxa, i, 0) };
            if !bx.is_null() {
                // SAFETY: `bx` is non-null and borrowed from the live `boxa`; the four out slots are initialized
                // locals, and level 0 returns a reference to `bx` only for the duration of the call.
                let ok = unsafe { boxGetGeometry(bx, &mut x, &mut y, &mut w, &mut h) };
                if ok != 0 {
                    boxes.push((x, y, w, h));
                }
            }
        }
        let mut boxa_mut = boxa;
        // SAFETY: The BOXA is owned by this function and released exactly once, after every geometry has
        // been copied; `boxa_mut` is the only alias.
        unsafe { boxaDestroy(&mut boxa_mut) };
        Ok(BoundingBoxArray {
            boxes,
            block_ids: None,
            para_ids: None,
        })
    }

    /// Get all region bounding boxes in a single FFI call.
    ///
    /// Calls `TessBaseAPIGetRegions` and returns every layout region as a
    /// [`BoundingBoxArray`].
    ///
    /// # Returns
    ///
    /// Returns a [`BoundingBoxArray`] containing `(x, y, width, height)` for every
    /// region on the current page, or an error if the engine returns null.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use xberg_tesseract::TesseractAPI;
    /// # let api = TesseractAPI::new().unwrap();
    /// # api.init("/tessdata", "eng").unwrap();
    /// # api.set_image(&[], 1, 1, 1, 1).unwrap();
    /// let regions = api.get_regions().unwrap();
    /// println!("{} regions found", regions.len());
    /// ```
    pub fn get_regions(&self) -> Result<BoundingBoxArray> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: A non-null result is a new Leptonica BOXA this function owns; null is the documented
        // empty result and is returned without touching it.
        // The held handle lock keeps the engine live and unchanged for the call.
        let mut boxa: *mut c_void = std::ptr::null_mut();
        #[cfg(all(feature = "build-tesseract", not(target_arch = "wasm32")))]
        let status = unsafe { shim::xberg_tess_get_regions(*handle, &mut boxa) };
        // SAFETY: Same contract as the shim call above.
        #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
        let status = {
            boxa = unsafe { TessBaseAPIGetRegions(*handle, std::ptr::null_mut()) };
            0
        };
        if status != 0 {
            self.invalidate_results();
            return Err(TesseractError::OcrError);
        }
        if boxa.is_null() {
            return Ok(BoundingBoxArray {
                boxes: Vec::new(),
                block_ids: None,
                para_ids: None,
            });
        }
        // SAFETY: `boxa` is the non-null BOXA returned above and owned by this function for the rest of the
        // call; the count is read before any box is touched.
        let count = unsafe { boxaGetCount(boxa) };
        let mut boxes = Vec::with_capacity(boxa_count_to_usize(count));
        for i in 0..count {
            let mut x = 0_i32;
            let mut y = 0_i32;
            let mut w = 0_i32;
            let mut h = 0_i32;
            // SAFETY: `boxa` owns its boxes and `i` is below the count just read; the returned box is borrowed
            // from `boxa` and only used before `boxaDestroy`.
            let bx = unsafe { boxaGetBox(boxa, i, 0) };
            if !bx.is_null() {
                // SAFETY: `bx` is non-null and borrowed from the live `boxa`; the four out slots are initialized
                // locals, and level 0 returns a reference to `bx` only for the duration of the call.
                let ok = unsafe { boxGetGeometry(bx, &mut x, &mut y, &mut w, &mut h) };
                if ok != 0 {
                    boxes.push((x, y, w, h));
                }
            }
        }
        let mut boxa_mut = boxa;
        // SAFETY: The BOXA is owned by this function and released exactly once, after every geometry has
        // been copied.
        unsafe { boxaDestroy(&mut boxa_mut) };
        Ok(BoundingBoxArray {
            boxes,
            block_ids: None,
            para_ids: None,
        })
    }

    /// Get all textline bounding boxes with block and paragraph IDs.
    ///
    /// Calls `TessBaseAPIGetTextlines1` with `raw_image=FALSE` and `raw_padding=0`,
    /// capturing both the `blockids` and `paraids` arrays alongside the bounding boxes.
    ///
    /// # Returns
    ///
    /// Returns a [`BoundingBoxArray`] where [`BoundingBoxArray::block_id`] and
    /// [`BoundingBoxArray::para_id`] return the corresponding IDs for each textline.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use xberg_tesseract::TesseractAPI;
    /// # let api = TesseractAPI::new().unwrap();
    /// # api.init("/tessdata", "eng").unwrap();
    /// # api.set_image(&[], 1, 1, 1, 1).unwrap();
    /// let lines = api.get_textlines().unwrap();
    /// for i in 0..lines.len() {
    ///     let (x, y, w, h) = lines.get(i).unwrap();
    ///     let block = lines.block_id(i).unwrap_or(-1);
    ///     println!("Line {i}: ({x},{y},{w},{h}) block={block}");
    /// }
    /// ```
    pub fn get_textlines(&self) -> Result<BoundingBoxArray> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        let mut blockids_ptr: *mut c_int = std::ptr::null_mut();
        let mut paraids_ptr: *mut c_int = std::ptr::null_mut();
        // SAFETY: The two out slots start null and receive owned int arrays (or stay null) exactly as the
        // null checks below expect.
        // The held handle lock keeps the engine live and unchanged for the call.
        let mut boxa: *mut c_void = std::ptr::null_mut();
        #[cfg(all(feature = "build-tesseract", not(target_arch = "wasm32")))]
        let status = unsafe { shim::xberg_tess_get_textlines(*handle, &mut boxa, &mut blockids_ptr, &mut paraids_ptr) };
        // SAFETY: Same contract as the shim call above.
        #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
        let status = {
            boxa = unsafe {
                TessBaseAPIGetTextlines1(*handle, 0, 0, std::ptr::null_mut(), &mut blockids_ptr, &mut paraids_ptr)
            };
            0
        };
        if status != 0 {
            self.invalidate_results();
            return Err(TesseractError::OcrError);
        }
        if boxa.is_null() {
            return Ok(BoundingBoxArray {
                boxes: Vec::new(),
                block_ids: None,
                para_ids: None,
            });
        }
        // SAFETY: `boxa` is the non-null BOXA returned above and owned by this function for the rest of the
        // call.
        let count = unsafe { boxaGetCount(boxa) };
        let n = boxa_count_to_usize(count);
        let mut boxes = Vec::with_capacity(n);
        let mut block_ids_vec: Option<Vec<i32>> = if blockids_ptr.is_null() {
            None
        } else {
            Some(Vec::with_capacity(n))
        };
        let mut para_ids_vec: Option<Vec<i32>> = if paraids_ptr.is_null() {
            None
        } else {
            Some(Vec::with_capacity(n))
        };
        for i in 0..count {
            let mut x = 0_i32;
            let mut y = 0_i32;
            let mut w = 0_i32;
            let mut h = 0_i32;
            // SAFETY: `boxa` owns its boxes and `i` is below the count just read; the returned box is borrowed
            // from `boxa` and only used before `boxaDestroy`.
            let bx = unsafe { boxaGetBox(boxa, i, 0) };
            if !bx.is_null() {
                // SAFETY: `bx` is non-null and borrowed from the live `boxa`; the four out slots are initialized
                // locals, and level 0 returns a reference to `bx` only for the duration of the call.
                let ok = unsafe { boxGetGeometry(bx, &mut x, &mut y, &mut w, &mut h) };
                if ok != 0 {
                    boxes.push((x, y, w, h));
                    if let Some(ref mut ids) = block_ids_vec {
                        // SAFETY: `blockids_ptr` is the non-null array Tesseract returned for this boxa, with one
                        // box, and `i` is below that count.
                        ids.push(unsafe { *blockids_ptr.offset(i as isize) });
                    }
                    if let Some(ref mut ids) = para_ids_vec {
                        // SAFETY: `paraids_ptr` is the non-null array Tesseract returned for this boxa, with one
                        // box, and `i` is below that count.
                        ids.push(unsafe { *paraids_ptr.offset(i as isize) });
                    }
                }
            }
        }
        if !blockids_ptr.is_null() {
            // SAFETY: The array was returned by Tesseract for this call and is released once, after every id has
            // been copied.
            unsafe { TessDeleteIntArray(blockids_ptr) };
        }
        if !paraids_ptr.is_null() {
            // SAFETY: The array was returned by Tesseract for this call and is released once, after every id has
            // been copied.
            unsafe { TessDeleteIntArray(paraids_ptr) };
        }
        let mut boxa_mut = boxa;
        // SAFETY: The BOXA is owned by this function and released exactly once, after every geometry and id
        // has been copied.
        unsafe { boxaDestroy(&mut boxa_mut) };
        Ok(BoundingBoxArray {
            boxes,
            block_ids: block_ids_vec,
            para_ids: para_ids_vec,
        })
    }

    /// Get all component bounding boxes at the specified iterator level.
    ///
    /// Calls `TessBaseAPIGetComponentImages` and returns every matching component as a
    /// [`BoundingBoxArray`].
    ///
    /// # Arguments
    ///
    /// * `level` - The [`TessPageIteratorLevel`] granularity (block, paragraph, line, word, symbol).
    /// * `text_only` - If `true`, only text components are returned; if `false`, all components.
    ///
    /// # Returns
    ///
    /// Returns a [`BoundingBoxArray`] containing `(x, y, width, height)` for every
    /// matching component, or an error if the engine returns null.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use xberg_tesseract::{TesseractAPI, TessPageIteratorLevel};
    /// # let api = TesseractAPI::new().unwrap();
    /// # api.init("/tessdata", "eng").unwrap();
    /// # api.set_image(&[], 1, 1, 1, 1).unwrap();
    /// let components = api.get_component_images(TessPageIteratorLevel::RIL_WORD, true).unwrap();
    /// println!("{} text components at word level", components.len());
    /// ```
    pub fn get_component_images(&self, level: TessPageIteratorLevel, text_only: bool) -> Result<BoundingBoxArray> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        let mut blockids_ptr: *mut c_int = std::ptr::null_mut();
        // SAFETY: The block-id out slot starts null and receives an owned array (or stays null) exactly as
        // the null check below expects.
        // The held handle lock keeps the engine live and unchanged for the call.
        let mut boxa: *mut c_void = std::ptr::null_mut();
        #[cfg(all(feature = "build-tesseract", not(target_arch = "wasm32")))]
        let status = unsafe {
            shim::xberg_tess_get_component_images(
                *handle,
                level as c_int,
                text_only as c_int,
                &mut boxa,
                &mut blockids_ptr,
            )
        };
        // SAFETY: Same contract as the shim call above.
        #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
        let status = {
            boxa = unsafe {
                TessBaseAPIGetComponentImages(
                    *handle,
                    level as c_int,
                    text_only as c_int,
                    std::ptr::null_mut(),
                    &mut blockids_ptr,
                )
            };
            0
        };
        if status != 0 {
            self.invalidate_results();
            return Err(TesseractError::OcrError);
        }
        if boxa.is_null() {
            return Ok(BoundingBoxArray {
                boxes: Vec::new(),
                block_ids: None,
                para_ids: None,
            });
        }
        // SAFETY: `boxa` is the non-null BOXA returned above and owned by this function for the rest of the
        // call.
        let count = unsafe { boxaGetCount(boxa) };
        let n = boxa_count_to_usize(count);
        let mut boxes = Vec::with_capacity(n);
        let mut block_ids_vec: Option<Vec<i32>> = if blockids_ptr.is_null() {
            None
        } else {
            Some(Vec::with_capacity(n))
        };
        for i in 0..count {
            let mut x = 0_i32;
            let mut y = 0_i32;
            let mut w = 0_i32;
            let mut h = 0_i32;
            // SAFETY: `boxa` owns its boxes and `i` is below the count just read; the returned box is borrowed
            // from `boxa` and only used before `boxaDestroy`.
            let bx = unsafe { boxaGetBox(boxa, i, 0) };
            if !bx.is_null() {
                // SAFETY: `bx` is non-null and borrowed from the live `boxa`; the four out slots are initialized
                // locals, and level 0 returns a reference to `bx` only for the duration of the call.
                let ok = unsafe { boxGetGeometry(bx, &mut x, &mut y, &mut w, &mut h) };
                if ok != 0 {
                    boxes.push((x, y, w, h));
                    if let Some(ref mut ids) = block_ids_vec {
                        // SAFETY: `blockids_ptr` is the non-null array Tesseract returned for this boxa, with one
                        // box, and `i` is below that count.
                        ids.push(unsafe { *blockids_ptr.offset(i as isize) });
                    }
                }
            }
        }
        if !blockids_ptr.is_null() {
            // SAFETY: The array was returned by Tesseract for this call and is released once, after every id has
            // been copied.
            unsafe { TessDeleteIntArray(blockids_ptr) };
        }
        let mut boxa_mut = boxa;
        // SAFETY: The BOXA is owned by this function and released exactly once, after every geometry and id
        // has been copied.
        unsafe { boxaDestroy(&mut boxa_mut) };
        Ok(BoundingBoxArray {
            boxes,
            block_ids: block_ids_vec,
            para_ids: None,
        })
    }

    /// Gets a page iterator from a fresh layout analysis and a result iterator from the engine's results.
    ///
    /// The layout analysis replaces the recognition result, so the iterators describe the layout
    /// pass, not the finished recognition; recognized text is only reliable through the engine's getters.
    pub fn get_iterators(&self) -> Result<(PageIterator<'_>, ResultIterator<'_>)> {
        self.recognize()?;

        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        self.invalidate_results();
        let _call = NativeCall::start().ok_or(TesseractError::AnalyseLayoutError)?;

        // SAFETY: The result is checked together with the result iterator below; on partial failure the
        // non-null iterator is deleted there.
        let page_iter = unsafe { TessBaseAPIAnalyseLayout(*handle) };
        // SAFETY: The result is checked together with the page iterator below; on partial failure the
        // non-null iterator is deleted there.
        let result_iter = unsafe { TessBaseAPIGetIterator(*handle) };

        if page_iter.is_null() || result_iter.is_null() {
            if !page_iter.is_null() {
                // SAFETY: `page_iter` is non-null here, was created by this engine under the held lock, and is
                // deleted once because it is not handed to a wrapper.
                unsafe { TessPageIteratorDelete(page_iter) };
            }
            if !result_iter.is_null() {
                // SAFETY: `result_iter` is non-null here, was created by this engine under the held lock, and is
                // deleted once because it is not handed to a wrapper.
                unsafe { TessResultIteratorDelete(result_iter) };
            }
            return Err(TesseractError::NullPointerError);
        }

        let epoch = self.results_epoch();
        // SAFETY: both iterators are non-null, were created by this engine under its held handle lock from the
        // result at `epoch`, and nothing else owns them. ~keep
        Ok(unsafe {
            (
                PageIterator::from_raw(self, epoch, page_iter),
                ResultIterator::from_raw(self, epoch, result_iter),
            )
        })
    }
}

#[cfg(any(feature = "build-tesseract", feature = "build-tesseract-wasm"))]
impl Drop for TesseractAPI {
    /// Frees the engine, unless the process-exit cleanup already freed it or exit has begun.
    ///
    /// The engine leaves the registry, and the free is counted in [`FREES_IN_FLIGHT`],
    /// under the registry lock and only while [`PROCESS_EXITING`] is unset. The exit
    /// cleanup sets that flag under the same lock and then waits for the count to reach
    /// zero, so a free either finishes before `exit()` destroys tesseract's `DawgCache`,
    /// which `End` releases dictionaries into, or does not start and leaks the engine.
    /// Drop never panics, so a poisoned lock also leaks the engine.
    fn drop(&mut self) {
        let Ok(handle) = self.handle.lock() else {
            return;
        };
        if handle.is_null() {
            return;
        }
        let Some(_free) = FreeInFlight::start(*handle, self.generation) else {
            return;
        };
        // SAFETY: the handle came from `TessBaseAPICreate` and was still registered, so no
        // one freed it; removing it under the registry lock makes this the only free. The
        // handle lock keeps every other method of this engine out, and the exit cleanup
        // waits for the counted free to finish. ~keep
        unsafe {
            TessBaseAPIEnd(*handle);
            TessBaseAPIDelete(*handle);
        }
        ENGINES_FREED_BY_DROP.fetch_add(1, Ordering::SeqCst);
    }
}

#[cfg(any(feature = "build-tesseract", feature = "build-tesseract-wasm"))]
impl Clone for TesseractAPI {
    /// Clones the TesseractAPI instance, attempting to clone its configuration and state.
    ///
    /// If the mutex is poisoned, defaults to empty configuration.
    /// Initialization errors during cloning are silently ignored to prevent panics
    /// in Clone::clone() (which returns Self, not Result).
    fn clone(&self) -> Self {
        let config = self
            .config
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_else(|_| TesseractConfiguration {
                datapath: String::new(),
                language: String::new(),
                variables: HashMap::new(),
            });

        // SAFETY: The constructor takes no pointers; a non-null result is a new engine allocation stored in
        // the clone's own handle slot.
        let new_handle = unsafe { TessBaseAPICreate() };
        let generation = if new_handle.is_null() {
            0
        } else {
            register_engine(new_handle)
        };
        let new_api = TesseractAPI {
            handle: Arc::new(Mutex::new(new_handle)),
            results_epoch: AtomicU64::new(0),
            recognized: AtomicBool::new(false),
            generation,
            config: Arc::new(Mutex::new(config.clone())),
        };

        if !config.datapath.is_empty() && new_api.init(&config.datapath, &config.language).is_ok() {
            for (name, value) in &config.variables {
                let _ = new_api.set_variable(name, value);
            }
        }

        new_api
    }
}

/// One live Tesseract engine, as the process-exit cleanup sees it.
struct LiveEngine {
    /// The `TessBaseAPICreate` pointer, held as `usize`.
    addr: usize,
    /// Unique per registration. The allocator can hand out the address of a freed engine
    /// again, so a stale owner must match on the generation too, or it would act on the
    /// new engine at that address.
    generation: u64,
    /// `true` once the owner has declared that no thread holds the engine. The exit
    /// cleanup frees only idle engines.
    idle: bool,
}

/// Live Tesseract engine handles.
///
/// A pool of initialized engines keeps tessdata from loading per image. When the
/// process exits through C `exit()` — as an embedded extension does at interpreter
/// shutdown — Rust does not drop that pool, so its engines never call `TessBaseAPIEnd`.
/// Their shared dictionary DAWG references then stay in tesseract's process-global
/// `DawgCache`, whose C++ static destructor reports them as leaks. The `atexit` handler
/// `End`s the idle engines first, so the cache is empty at teardown.
///
/// A new engine is in use: `exit()` can run on any thread while another thread still
/// recognizes with an engine, and freeing that engine under the thread crashes the
/// process. The owner calls [`TesseractAPI::mark_idle`] when it parks the engine and
/// [`TesseractAPI::mark_in_use`] when it takes the engine again. The handler skips an
/// engine in use. It stops running recognitions, refuses new native calls that load or
/// read recognition state, and waits up to [`EXIT_NATIVE_CALL_GRACE`] for the running ones
/// to return. An engine dropped after the handler has started is leaked. Native calls that
/// do not take a [`NativeCall`] guard, and guarded calls still running when the grace
/// ends, can overlap the C++ static destructors.
static LIVE_ENGINES: Mutex<Vec<LiveEngine>> = Mutex::new(Vec::new());

/// `true` once the process-exit cleanup has started. It is set under the [`LIVE_ENGINES`]
/// lock, so an owner that holds the lock sees a value that does not change under it.
static PROCESS_EXITING: AtomicBool = AtomicBool::new(false);

/// Guarded native calls that have started and not yet returned.
static NATIVE_CALLS: AtomicUsize = AtomicUsize::new(0);

/// Engine frees by `Drop` that have started and not yet returned.
static FREES_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// Engines that `Drop` has freed. Read through [`TesseractAPI::engines_freed_by_drop`].
static ENGINES_FREED_BY_DROP: AtomicU64 = AtomicU64::new(0);

/// How long the exit cleanup waits for guarded native calls to return. A recognition
/// stops at its next stop check, which tesseract makes before each word; initialization,
/// layout analysis and the other guarded calls cannot be stopped. A call still running
/// after this keeps its engine, which the cleanup then skips.
#[cfg(not(target_arch = "wasm32"))]
const EXIT_NATIVE_CALL_GRACE: Duration = Duration::from_secs(2);

/// How often the exit cleanup looks at a counter while it waits.
#[cfg(not(target_arch = "wasm32"))]
const EXIT_WAIT_POLL: Duration = Duration::from_millis(5);

/// Counts one native call in [`NATIVE_CALLS`] until it is dropped. Calls that load
/// models, recognize, or read results that tesseract may recognize on demand take it.
struct NativeCall;

impl NativeCall {
    /// Counts a native call about to start, or returns `None` once process exit has begun.
    ///
    /// The count goes up before the flag is read, and the exit cleanup sets the flag before
    /// it reads the count. Both use sequentially consistent ordering, so either this call
    /// sees the flag and does not start, or the cleanup sees it and waits.
    fn start() -> Option<Self> {
        NATIVE_CALLS.fetch_add(1, Ordering::SeqCst);
        let call = Self;
        if PROCESS_EXITING.load(Ordering::SeqCst) {
            return None;
        }
        Some(call)
    }
}

impl Drop for NativeCall {
    fn drop(&mut self) {
        NATIVE_CALLS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Counts one engine free in [`FREES_IN_FLIGHT`] until it is dropped.
struct FreeInFlight;

impl FreeInFlight {
    /// Removes the engine `handle` of this `generation` from the registry and counts its
    /// free, both under the registry lock. Returns `None`, and the caller must not free
    /// the engine, when the exit cleanup already freed it, exit has begun, or the lock is
    /// poisoned.
    fn start(handle: *mut c_void, generation: u64) -> Option<Self> {
        let mut live = LIVE_ENGINES.lock().ok()?;
        if !remove_live_engine(&mut live, handle, generation) || PROCESS_EXITING.load(Ordering::SeqCst) {
            return None;
        }
        FREES_IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
        Some(Self)
    }
}

impl Drop for FreeInFlight {
    fn drop(&mut self) {
        FREES_IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Waits until `counter` is zero, or until `grace` has passed when it is `Some`.
fn wait_until_zero(counter: &AtomicUsize, grace: Option<Duration>) {
    if counter.load(Ordering::SeqCst) == 0 {
        return;
    }
    let deadline = grace.map(|grace| Instant::now() + grace);
    while counter.load(Ordering::SeqCst) > 0 && deadline.is_none_or(|deadline| Instant::now() < deadline) {
        std::thread::sleep(EXIT_WAIT_POLL);
    }
}

/// Records a freshly created engine handle as live and in use. Returns its generation,
/// or 0 when the registry lock is poisoned: no live entry carries generation 0.
fn register_engine(handle: *mut c_void) -> u64 {
    static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    match LIVE_ENGINES.lock() {
        Ok(mut live) => {
            live.push(LiveEngine {
                addr: handle as usize,
                generation,
                idle: false,
            });
            generation
        }
        Err(_) => 0,
    }
}

/// Removes the engine `handle` of this `generation` from the live set. Returns `true` if
/// it was present — meaning the caller now owns finalizing it; `false` means the
/// process-exit cleanup already did, even when a newer engine now has the same address.
#[cfg(test)]
fn unregister_engine(handle: *mut c_void, generation: u64) -> bool {
    LIVE_ENGINES
        .lock()
        .is_ok_and(|mut live| remove_live_engine(&mut live, handle, generation))
}

/// Removes the engine `handle` of this `generation` from `live`, the locked live set.
/// Returns `true` if it was present.
fn remove_live_engine(live: &mut Vec<LiveEngine>, handle: *mut c_void, generation: u64) -> bool {
    match live
        .iter()
        .position(|engine| engine.addr == handle as usize && engine.generation == generation)
    {
        Some(pos) => {
            live.swap_remove(pos);
            true
        }
        None => false,
    }
}

/// Sets the idle flag of a live engine. Returns `Some(false)` when the engine is not live,
/// because the process-exit cleanup already freed it. A newer engine at the same address
/// does not count. Once process exit has begun, it also returns `Some(false)` instead of
/// taking an engine back: work started then would run while `exit()` destroys tesseract's
/// statics. Returns `None` when a panic poisoned the registry lock.
fn set_engine_idle(handle: *mut c_void, generation: u64, idle: bool) -> Option<bool> {
    let Ok(mut live) = LIVE_ENGINES.lock() else {
        return None;
    };
    if !idle && PROCESS_EXITING.load(Ordering::SeqCst) {
        return Some(false);
    }
    match live
        .iter_mut()
        .find(|engine| engine.addr == handle as usize && engine.generation == generation)
    {
        Some(engine) => {
            engine.idle = idle;
            Some(true)
        }
        None => Some(false),
    }
}

/// Finalizes every idle engine: `End` (releases its DAWG refs) then `Delete`. An engine
/// in use stays registered and is not touched.
///
/// The registry lock is held across the frees. [`set_engine_idle`] takes the same lock,
/// so an owner cannot take back an engine that this function is freeing, and a taker
/// that arrives later finds the engine gone and gets an error instead of a freed handle.
#[cfg(not(target_arch = "wasm32"))]
fn finalize_idle_engines() {
    let Ok(mut live) = LIVE_ENGINES.lock() else {
        return;
    };
    live.retain(|engine| {
        if !engine.idle {
            return true;
        }
        let handle = engine.addr as *mut c_void;
        if !handle.is_null() {
            // SAFETY: The registry lock is held and the entry is idle, so no owner can take the engine back
            // while it is ended and freed here; the address came from the same entry.
            unsafe {
                TessBaseAPIEnd(handle);
                TessBaseAPIDelete(handle);
            }
        }
        false
    });
}

#[cfg(not(target_arch = "wasm32"))]
static TESSERACT_CLEANUP: OnceLock<()> = OnceLock::new();

// SAFETY: Declaration only: `atexit` is the C runtime's registration function with this
// signature, and the handler it receives is `extern "C"` and never unwinds.
#[cfg(not(target_arch = "wasm32"))]
unsafe extern "C" {
    fn atexit(f: extern "C" fn()) -> c_int;
}

/// Process-exit handler: finalize every idle engine whose owner never ran `Drop`, so
/// tesseract's global `DawgCache` static destructor finds an empty cache.
///
/// It first sets [`PROCESS_EXITING`], which stops running recognitions, refuses new
/// engines and guarded native calls, and makes every later `Drop` leak its engine. It
/// then waits up to [`EXIT_NATIVE_CALL_GRACE`] for guarded calls to return, so that fewer
/// threads are inside tesseract when its statics are destroyed, and without a limit for
/// frees that `Drop` has already started: an `End` cut short by the `DawgCache` destructor
/// crashes, and a free takes no lock that `exit()` holds. An engine in use is skipped.
///
/// This handler takes the registry mutex and calls into C++. It is safe as an `atexit`
/// hook only. Never call it, or `exit()`, from a signal handler: it can deadlock on the
/// mutex the interrupted thread holds. A thread that calls `exit()` from inside a
/// recognition's stop check waits out the whole grace.
#[cfg(not(target_arch = "wasm32"))]
extern "C" fn tesseract_atexit_cleanup() {
    {
        let _live = LIVE_ENGINES.lock().unwrap_or_else(PoisonError::into_inner);
        PROCESS_EXITING.store(true, Ordering::SeqCst);
    }
    wait_until_zero(&NATIVE_CALLS, Some(EXIT_NATIVE_CALL_GRACE));
    wait_until_zero(&FREES_IN_FLIGHT, None);
    finalize_idle_engines();
}

/// Registers [`tesseract_atexit_cleanup`] once.
///
/// Called only *after* a successful recognition (not at engine creation) so the handler
/// is registered after tesseract's function-local `DawgCache` static is constructed.
/// C++ destroys atexit-registered work in reverse order, so registering later makes this
/// handler run *before* the `DawgCache` destructor — while its mutex is still alive, so
/// the `End` calls are safe. Registering at engine creation instead runs the handler
/// after the `DawgCache` destructor, which both misses the leak and crashes on a
/// destroyed mutex.
///
/// wasm has no process exit to clean up for, and its libc runs `atexit` handlers as module
/// destructors after an exported call returns. Registering there would set
/// [`PROCESS_EXITING`] after the first recognition and refuse every later engine.
fn ensure_tesseract_cleanup_registered() {
    // SAFETY: `atexit` only stores the function pointer, and a failed registration is ignored; the
    // handler itself is safe to install once per process.
    #[cfg(not(target_arch = "wasm32"))]
    let _ = TESSERACT_CLEANUP.get_or_init(|| unsafe {
        let _ = atexit(tesseract_atexit_cleanup);
    });
}

#[cfg(any(feature = "build-tesseract", feature = "build-tesseract-wasm"))]
ffi_extern! {
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIMeanTextConf")]
    fn TessBaseAPIMeanTextConf(handle: *mut c_void) -> c_int;
    fn TessBaseAPISetVariable(handle: *mut c_void, name: *const c_char, value: *const c_char) -> c_int;
    fn TessBaseAPIGetStringVariable(handle: *mut c_void, name: *const c_char) -> *const c_char;
    // These three return `BOOL` = "the variable exists" and deliver the value through the
    // third out-pointer; tesseract's `BOOL` is `int` (capi.h). Omitting the out-pointer
    // makes tesseract store through an uninitialized argument register. ~keep
    fn TessBaseAPIGetIntVariable(handle: *mut c_void, name: *const c_char, value: *mut c_int) -> c_int;
    fn TessBaseAPIGetBoolVariable(handle: *mut c_void, name: *const c_char, value: *mut c_int) -> c_int;
    fn TessBaseAPIGetDoubleVariable(handle: *mut c_void, name: *const c_char, value: *mut c_double) -> c_int;
    fn TessBaseAPISetPageSegMode(handle: *mut c_void, mode: c_int);
    fn TessBaseAPIGetPageSegMode(handle: *mut c_void) -> c_int;
    #[cfg(any(target_arch = "wasm32", not(feature = "build-tesseract")))]
    fn TessBaseAPIRecognize(handle: *mut c_void, monitor: *mut c_void) -> c_int;
    #[cfg(any(target_arch = "wasm32", not(feature = "build-tesseract")))]
    fn TessBaseAPIGetHOCRText(handle: *mut c_void, page: c_int) -> *mut c_char;

    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIGetAltoText")]
    fn TessBaseAPIGetAltoText(handle: *mut c_void, page: c_int) -> *mut c_char;
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIGetTsvText")]
    fn TessBaseAPIGetTsvText(handle: *mut c_void, page: c_int) -> *mut c_char;
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIGetBoxText")]
    fn TessBaseAPIGetBoxText(handle: *mut c_void, page: c_int) -> *mut c_char;
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIGetLSTMBoxText")]
    fn TessBaseAPIGetLSTMBoxText(handle: *mut c_void, page: c_int) -> *mut c_char;
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIGetWordStrBoxText")]
    fn TessBaseAPIGetWordStrBoxText(handle: *mut c_void, page: c_int) -> *mut c_char;
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIGetUNLVText")]
    fn TessBaseAPIGetUNLVText(handle: *mut c_void) -> *mut c_char;
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIAllWordConfidences")]
    fn TessBaseAPIAllWordConfidences(handle: *mut c_void) -> *const c_int;
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIAdaptToWordStr")]
    fn TessBaseAPIAdaptToWordStr(handle: *mut c_void, mode: c_int, wordstr: *const c_char) -> c_int;
    #[cfg(any(target_arch = "wasm32", not(feature = "build-tesseract")))]
    fn TessBaseAPIDetectOrientationScript(
        handle: *mut c_void,
        orient_deg: *mut c_int,
        orient_conf: *mut c_float,
        script_name: *mut *const c_char,
        script_conf: *mut c_float,
    ) -> c_int;
    fn TessBaseAPISetMinOrientationMargin(handle: *mut c_void, margin: c_double);
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIGetMutableIterator")]
    fn TessBaseAPIGetMutableIterator(handle: *mut c_void) -> *mut c_void;
    fn TessDeleteIntArray(arr: *const c_int);
    fn TessBaseAPISetInputImage(handle: *mut c_void, pix: *mut c_void);
    fn TessBaseAPIGetInputImage(handle: *mut c_void) -> *mut c_void;
    fn TessBaseAPISetOutputName(handle: *mut c_void, name: *const c_char);
    fn TessBaseAPISetDebugVariable(handle: *mut c_void, name: *const c_char, value: *const c_char) -> c_int;
    fn TessBaseAPIPrintVariablesToFile(handle: *mut c_void, filename: *const c_char) -> c_int;
    #[cfg(any(target_arch = "wasm32", not(feature = "build-tesseract")))]
    fn TessBaseAPIInitForAnalysePage(handle: *mut c_void);
    fn TessBaseAPIReadConfigFile(handle: *mut c_void, filename: *const c_char);
    fn TessBaseAPIReadDebugConfigFile(handle: *mut c_void, filename: *const c_char);
    fn TessBaseAPIGetThresholdedImageScaleFactor(handle: *mut c_void) -> c_int;
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIAnalyseLayout")]
    fn TessBaseAPIAnalyseLayout(handle: *mut c_void) -> *mut c_void;
    fn TessBaseAPIGetInitLanguagesAsString(handle: *mut c_void) -> *const c_char;
    fn TessBaseAPIGetLoadedLanguagesAsVector(handle: *mut c_void) -> *mut *mut c_char;
    fn TessBaseAPIGetAvailableLanguagesAsVector(handle: *mut c_void) -> *mut *mut c_char;
    fn TessBaseAPIClearAdaptiveClassifier(handle: *mut c_void);
    fn TessDeleteTextArray(arr: *mut *mut c_char);

    fn TessVersion() -> *const c_char;
    fn TessBaseAPICreate() -> *mut c_void;
    fn TessBaseAPIDelete(handle: *mut c_void);
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIInit3")]
    fn TessBaseAPIInit3(handle: *mut c_void, datapath: *const c_char, language: *const c_char) -> c_int;
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIInit1")]
    fn TessBaseAPIInit1(
        handle: *mut c_void,
        datapath: *const c_char,
        language: *const c_char,
        oem: c_int,
        configs: *const *const c_char,
        configs_size: c_int,
    ) -> c_int;
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIInit2")]
    fn TessBaseAPIInit2(handle: *mut c_void, datapath: *const c_char, language: *const c_char, oem: c_int) -> c_int;
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIInit4")]
    fn TessBaseAPIInit4(
        handle: *mut c_void,
        datapath: *const c_char,
        language: *const c_char,
        oem: c_int,
        configs: *const *const c_char,
        configs_size: c_int,
        vars_vec: *const *const c_char,
        vars_values: *const *const c_char,
        vars_vec_size: usize,
        set_only_non_debug_params: c_int,
    ) -> c_int;
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIInit5")]
    fn TessBaseAPIInit5(
        handle: *mut c_void,
        data: *const u8,
        data_size: c_int,
        language: *const c_char,
        oem: c_int,
        configs: *const *const c_char,
        configs_size: c_int,
        vars_vec: *const *const c_char,
        vars_values: *const *const c_char,
        vars_vec_size: usize,
        set_only_non_debug_params: c_int,
    ) -> c_int;
    #[cfg(any(target_arch = "wasm32", not(feature = "build-tesseract")))]
    fn TessBaseAPISetImage(
        handle: *mut c_void,
        imagedata: *const u8,
        width: c_int,
        height: c_int,
        bytes_per_pixel: c_int,
        bytes_per_line: c_int,
    );
    #[cfg(any(target_arch = "wasm32", not(feature = "build-tesseract")))]
    fn TessBaseAPISetImage2(handle: *mut c_void, pix: *mut c_void);
    fn TessBaseAPISetSourceResolution(handle: *mut c_void, ppi: c_int);
    fn TessBaseAPISetRectangle(handle: *mut c_void, left: c_int, top: c_int, width: c_int, height: c_int);
    #[cfg(any(target_arch = "wasm32", not(feature = "build-tesseract")))]
    fn TessBaseAPIGetUTF8Text(handle: *mut c_void) -> *mut c_char;
    #[cfg(any(target_arch = "wasm32", not(feature = "build-tesseract")))]
    fn TessBaseAPIClear(handle: *mut c_void);
    fn TessBaseAPIEnd(handle: *mut c_void);
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIIsValidWord")]
    fn TessBaseAPIIsValidWord(handle: *mut c_void, word: *const c_char) -> c_int;
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIGetTextDirection")]
    fn TessBaseAPIGetTextDirection(handle: *mut c_void, out_offset: *mut c_int, out_slope: *mut c_float) -> c_int;
    pub fn TessDeleteText(text: *mut c_char);

    fn TessBaseAPIGetUnichar(handle: *mut c_void, unichar_id: c_int) -> *const c_char;

    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIProcessPages")]
    fn TessBaseAPIProcessPages(
        handle: *mut c_void,
        filename: *const c_char,
        retry_config: *const c_char,
        timeout_millisec: c_int,
        renderer: *mut c_void,
    ) -> c_int;

    fn TessBaseAPIGetInputName(handle: *mut c_void) -> *const c_char;
    fn TessBaseAPISetInputName(handle: *mut c_void, name: *const c_char);
    fn TessBaseAPIGetSourceYResolution(handle: *mut c_void) -> c_int;
    fn TessBaseAPIGetDatapath(handle: *mut c_void) -> *const c_char;
    #[cfg_attr(all(feature = "build-tesseract", not(target_arch = "wasm32")), link_name = "xberg_TessBaseAPIGetThresholdedImage")]
    fn TessBaseAPIGetThresholdedImage(handle: *mut c_void) -> *mut c_void;

    #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
    fn TessBaseAPIGetWords(handle: *mut c_void, pixa: *mut *mut c_void) -> *mut c_void;
    #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
    fn TessBaseAPIGetRegions(handle: *mut c_void, pixa: *mut *mut c_void) -> *mut c_void;
    #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
    fn TessBaseAPIGetTextlines1(
        handle: *mut c_void,
        raw_image: c_int,
        raw_padding: c_int,
        pixa: *mut *mut c_void,
        blockids: *mut *mut c_int,
        paraids: *mut *mut c_int,
    ) -> *mut c_void;
    #[cfg(not(all(feature = "build-tesseract", not(target_arch = "wasm32"))))]
    fn TessBaseAPIGetComponentImages(
        handle: *mut c_void,
        level: c_int,
        text_only: c_int,
        pixa: *mut *mut c_void,
        blockids: *mut *mut c_int,
    ) -> *mut c_void;

    fn boxaGetCount(boxa: *mut c_void) -> c_int;
    fn boxaGetBox(boxa: *mut c_void, index: c_int, accessflag: c_int) -> *mut c_void;
    fn boxGetGeometry(bx: *mut c_void, px: *mut c_int, py: *mut c_int, pw: *mut c_int, ph: *mut c_int) -> c_int;
    fn boxaDestroy(pboxa: *mut *mut c_void);

}

#[cfg(all(feature = "build-tesseract", not(target_arch = "wasm32")))]
mod shim {
    use std::os::raw::{c_char, c_float, c_int, c_void};
    // SAFETY: Declaration only: these are the C++ shim entry points built by `build.rs`, and
    // each call site passes a live engine handle and the out slots the signature expects.
    unsafe extern "C" {
        pub(super) fn xberg_tess_recognize(handle: *mut c_void, monitor: *mut c_void) -> c_int;
        pub(super) fn xberg_tess_get_hocr_text(handle: *mut c_void, page: c_int) -> *mut c_char;
        pub(super) fn xberg_tess_get_utf8_text(handle: *mut c_void) -> *mut c_char;
        pub(super) fn xberg_tess_clear(handle: *mut c_void) -> c_int;
        pub(super) fn xberg_tess_init_for_analyse_page(handle: *mut c_void) -> c_int;
        pub(super) fn xberg_tess_set_image(
            handle: *mut c_void,
            imagedata: *const u8,
            width: c_int,
            height: c_int,
            bytes_per_pixel: c_int,
            bytes_per_line: c_int,
        ) -> c_int;
        pub(super) fn xberg_tess_set_image_2(handle: *mut c_void, pix: *mut c_void) -> c_int;
        pub(super) fn xberg_tess_is_valid_character(handle: *mut c_void, utf8_character: *const c_char) -> c_int;
        pub(super) fn xberg_tess_get_words(handle: *mut c_void, boxes: *mut *mut c_void) -> c_int;
        pub(super) fn xberg_tess_get_regions(handle: *mut c_void, boxes: *mut *mut c_void) -> c_int;
        pub(super) fn xberg_tess_get_textlines(
            handle: *mut c_void,
            boxes: *mut *mut c_void,
            blockids: *mut *mut c_int,
            paraids: *mut *mut c_int,
        ) -> c_int;
        pub(super) fn xberg_tess_get_component_images(
            handle: *mut c_void,
            level: c_int,
            text_only: c_int,
            boxes: *mut *mut c_void,
            blockids: *mut *mut c_int,
        ) -> c_int;
        pub(super) fn xberg_tess_detect_orientation_script(
            handle: *mut c_void,
            orient_deg: *mut c_int,
            orient_conf: *mut c_float,
            script_name: *mut *const c_char,
            script_conf: *mut c_float,
        ) -> c_int;
    }
}

#[cfg(all(test, feature = "build-tesseract", not(target_arch = "wasm32")))]
mod live_engine_tests {
    use super::*;

    /// The tests that call the exit cleanup free every idle engine in the process, so they
    /// run one at a time.
    static EXIT_CLEANUP_TESTS: Mutex<()> = Mutex::new(());

    fn is_registered(handle: usize) -> bool {
        LIVE_ENGINES.lock().unwrap().iter().any(|engine| engine.addr == handle)
    }

    #[test]
    fn should_report_an_error_when_word_confidences_cannot_be_read() {
        let api = TesseractAPI::new().expect("create engine");
        assert!(matches!(api.get_word_confidences(), Err(TesseractError::OcrError)));
    }

    #[test]
    fn engine_registered_on_create_and_released_on_drop() {
        let _serial = EXIT_CLEANUP_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let api = TesseractAPI::new().expect("create engine");
        let addr = *api.handle.lock().unwrap() as usize;
        assert!(is_registered(addr), "a new engine should be tracked as live");
        let freed = TesseractAPI::engines_freed_by_drop();
        drop(api);
        assert!(!is_registered(addr), "a dropped engine should be unregistered");
        assert!(
            TesseractAPI::engines_freed_by_drop() > freed,
            "a dropped engine should be counted as freed"
        );
    }

    #[test]
    fn clear_reaches_the_linked_native_implementation_without_initialization() {
        let api = TesseractAPI::new().expect("create engine");
        api.clear().expect("clear engine");
    }

    #[test]
    fn clear_rejects_a_null_native_handle() {
        let api = TesseractAPI::new().expect("create engine");
        let original = {
            let mut handle = api.handle.lock().expect("lock engine handle");
            std::mem::replace(&mut *handle, std::ptr::null_mut())
        };

        assert!(matches!(api.clear(), Err(TesseractError::OcrError)));

        *api.handle.lock().expect("restore engine handle") = original;
    }

    #[test]
    fn a_failed_box_read_is_an_error_and_not_an_empty_page() {
        let api = TesseractAPI::new().expect("create engine");
        assert!(
            api.get_words()
                .expect("an engine without an image has no words")
                .boxes
                .is_empty()
        );
        let original = std::mem::replace(
            &mut *api.handle.lock().expect("lock engine handle"),
            std::ptr::null_mut(),
        );

        let reads: [fn(&TesseractAPI) -> Result<BoundingBoxArray>; 4] = [
            TesseractAPI::get_words,
            TesseractAPI::get_regions,
            TesseractAPI::get_textlines,
            |api| api.get_component_images(TessPageIteratorLevel::RIL_WORD, true),
        ];
        let outcomes = reads.map(|read| {
            let epoch = api.results_epoch();
            (read(&api), api.results_epoch() - epoch)
        });

        *api.handle.lock().expect("restore engine handle") = original;
        for (read, ended_epochs) in outcomes {
            assert!(matches!(read, Err(TesseractError::OcrError)));
            assert_eq!(ended_epochs, 1, "iterators over the discarded result must end");
        }
    }

    #[test]
    fn exit_cleanup_frees_an_idle_engine_and_skips_an_engine_in_use() {
        let _serial = EXIT_CLEANUP_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let busy = TesseractAPI::new().expect("create engine");
        let idle = TesseractAPI::new().expect("create engine");
        let busy_addr = *busy.handle.lock().unwrap() as usize;
        let idle_addr = *idle.handle.lock().unwrap() as usize;
        assert!(!idle.is_idle(), "a new engine counts as in use");
        // SAFETY: the test owns the engine and no other thread uses it.
        unsafe { idle.mark_idle() };
        assert!(idle.is_idle());

        finalize_idle_engines();

        assert!(is_registered(busy_addr), "the cleanup must not free an engine in use");
        assert!(!is_registered(idle_addr), "the cleanup must free an idle engine");
        drop(idle);
        drop(busy);
        assert!(
            !is_registered(busy_addr),
            "the owner still frees an engine the cleanup skipped"
        );
    }

    #[test]
    fn taking_an_engine_back_fails_once_the_exit_cleanup_freed_it() {
        let _serial = EXIT_CLEANUP_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let api = TesseractAPI::new().expect("create engine");
        // SAFETY: the test owns the engine and no other thread uses it.
        unsafe { api.mark_idle() };
        finalize_idle_engines();
        assert!(matches!(api.mark_in_use(), Err(TesseractError::NullPointerError)));
    }

    /// Removes a made-up engine from the registry when the test ends, even by a failed
    /// assertion, so the exit cleanup never tries to free it.
    struct ForgetFakeEngine(usize);

    impl Drop for ForgetFakeEngine {
        fn drop(&mut self) {
            if let Ok(mut live) = LIVE_ENGINES.lock() {
                live.retain(|engine| engine.addr != self.0);
            }
        }
    }

    const POISON_CHILD_ENV: &str = "XBERG_TESSERACT_POISON_CHILD";
    const POISON_CHILD_DONE: &str = "poison checks done";

    /// Poisons the registry of the process that runs it, and never repairs it. Only the
    /// child process of the next test sets `POISON_CHILD_ENV`, so no other test shares a
    /// process with a poisoned registry.
    #[test]
    fn poisoned_registry_child() {
        if std::env::var_os(POISON_CHILD_ENV).is_none() {
            return;
        }
        let api = TesseractAPI::new().expect("create engine");
        // SAFETY: the test owns the engine and no other thread uses it.
        unsafe { api.mark_idle() };
        let poisoner = std::thread::spawn(|| {
            let _held = LIVE_ENGINES.lock().unwrap();
            panic!("poison the registry on purpose");
        });
        assert!(poisoner.join().is_err());
        // ~keep: a made-up address; the lookup fails on the lock before it reads the list.
        let outcome = set_engine_idle(0x7100_usize as *mut c_void, 1, false);
        assert_eq!(outcome, None, "a poisoned registry is not the same as a freed engine");
        assert!(
            matches!(api.mark_in_use(), Err(TesseractError::MutexLockError)),
            "taking an engine back on a poisoned registry reports the lock error"
        );
        assert!(
            !api.is_idle(),
            "an engine on a poisoned registry does not count as idle"
        );
        println!("{POISON_CHILD_DONE}");
    }

    #[test]
    fn a_poisoned_registry_is_reported_and_not_read_as_a_freed_engine() {
        // ~keep: module_path! starts with the crate name; a test filter does not.
        let module = module_path!().split_once("::").map_or("", |(_, rest)| rest);
        let child = format!("{module}::poisoned_registry_child");
        let output = std::process::Command::new(std::env::current_exe().expect("test binary path"))
            .args(["--exact", child.as_str(), "--test-threads=1", "--nocapture"])
            .env(POISON_CHILD_ENV, "1")
            .output()
            .expect("run the child process");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains(POISON_CHILD_DONE),
            "child did not run its poison checks to the end: {stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    const EXITING_CHILD_ENV: &str = "XBERG_TESSERACT_EXITING_CHILD";
    const EXITING_CHILD_DONE: &str = "exiting checks done";

    /// Marks the process that runs it as exiting, and never undoes that. Only the child
    /// process of the next test sets `EXITING_CHILD_ENV`, so no other test shares a process
    /// with the flag set.
    #[test]
    fn exiting_process_child() {
        if std::env::var_os(EXITING_CHILD_ENV).is_none() {
            return;
        }
        let parked = TesseractAPI::new().expect("create engine");
        // SAFETY: the test owns the engine and no other thread uses it.
        unsafe { parked.mark_idle() };
        let busy = TesseractAPI::new().expect("create engine");
        let busy_addr = *busy.handle.lock().unwrap() as usize;
        {
            let _live = LIVE_ENGINES.lock().unwrap();
            PROCESS_EXITING.store(true, Ordering::SeqCst);
        }
        assert!(TesseractAPI::exit_cleanup_started());
        assert!(
            matches!(parked.mark_in_use(), Err(TesseractError::NullPointerError)),
            "a parked engine cannot be taken back once exit has begun"
        );
        assert!(
            matches!(TesseractAPI::new(), Err(TesseractError::NullPointerError)),
            "no engine is created once exit has begun"
        );
        assert!(matches!(busy.init_2("", "eng", 1), Err(TesseractError::InitError)));
        assert!(matches!(busy.recognize(), Err(TesseractError::OcrError)));
        assert!(matches!(busy.clear(), Err(TesseractError::OcrError)));
        assert!(matches!(busy.get_utf8_text(), Err(TesseractError::OcrError)));
        assert!(matches!(busy.get_word_confidences(), Err(TesseractError::OcrError)));
        assert!(matches!(busy.all_word_confidences(), Err(TesseractError::OcrError)));
        assert!(matches!(busy.mean_text_conf(), Err(TesseractError::OcrError)));
        assert!(busy.get_iterators().is_err());
        assert_eq!(NATIVE_CALLS.load(Ordering::SeqCst), 0, "a refused call leaves no count");
        let freed = TesseractAPI::engines_freed_by_drop();
        drop(busy);
        assert_eq!(
            TesseractAPI::engines_freed_by_drop(),
            freed,
            "an engine dropped once exit has begun is leaked, not freed"
        );
        assert!(!is_registered(busy_addr), "a leaked engine still leaves the registry");
        println!("{EXITING_CHILD_DONE}");
    }

    #[test]
    fn once_exit_has_begun_engines_are_refused_and_leaked() {
        // ~keep: module_path! starts with the crate name; a test filter does not.
        let module = module_path!().split_once("::").map_or("", |(_, rest)| rest);
        let child = format!("{module}::exiting_process_child");
        let output = std::process::Command::new(std::env::current_exe().expect("test binary path"))
            .args(["--exact", child.as_str(), "--test-threads=1", "--nocapture"])
            .env(EXITING_CHILD_ENV, "1")
            .output()
            .expect("run the child process");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains(EXITING_CHILD_DONE),
            "child did not run its exit checks to the end: {stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn a_newer_engine_at_the_same_address_does_not_count_as_idle() {
        let _serial = EXIT_CLEANUP_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let api = TesseractAPI::new().expect("create engine");
        // SAFETY: the test owns the engine and no other thread uses it.
        unsafe { api.mark_idle() };
        assert!(api.is_idle());
        let addr = *api.handle.lock().unwrap() as usize;
        let reissue = |generation: u64| {
            let mut live = LIVE_ENGINES.lock().unwrap();
            let engine = live.iter_mut().find(|engine| engine.addr == addr).expect("live entry");
            std::mem::replace(&mut engine.generation, generation)
        };
        let own = reissue(u64::MAX);
        assert!(!api.is_idle(), "an entry of another generation is not this engine");
        reissue(own);
        assert!(api.is_idle());
    }

    #[test]
    fn a_stale_owner_cannot_reach_a_newer_engine_at_the_same_address() {
        let _serial = EXIT_CLEANUP_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // ~keep: a made-up address; nothing here calls into tesseract with it.
        let address = 0x7000_usize as *mut c_void;
        let _forget = ForgetFakeEngine(address as usize);
        let stale = register_engine(address);
        assert!(unregister_engine(address, stale), "the cleanup freed the first engine");
        let newer = register_engine(address);
        assert_ne!(stale, newer);

        assert!(
            set_engine_idle(address, stale, true) == Some(false),
            "the stale owner must not flag the newer engine idle"
        );
        assert!(
            !unregister_engine(address, stale),
            "the stale owner must not free the newer engine"
        );
        assert!(
            LIVE_ENGINES
                .lock()
                .unwrap()
                .iter()
                .any(|engine| engine.generation == newer && !engine.idle),
            "the newer engine stays registered and in use"
        );
        assert_eq!(set_engine_idle(address, newer, true), Some(true));
        assert!(unregister_engine(address, newer));
    }

    #[test]
    fn taking_an_idle_engine_back_makes_the_exit_cleanup_skip_it() {
        let _serial = EXIT_CLEANUP_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let api = TesseractAPI::new().expect("create engine");
        let addr = *api.handle.lock().unwrap() as usize;
        // SAFETY: the test owns the engine and no other thread uses it.
        unsafe { api.mark_idle() };
        api.mark_in_use().expect("a live engine can be taken back");
        finalize_idle_engines();
        assert!(is_registered(addr));
    }

    #[test]
    fn forgotten_engine_stays_registered_for_exit_cleanup() {
        let api = TesseractAPI::new().expect("create engine");
        let addr = *api.handle.lock().unwrap() as usize;
        let generation = api.generation;
        std::mem::forget(api);
        assert!(
            is_registered(addr),
            "a forgotten engine must stay registered so the exit cleanup can End it"
        );
        assert!(unregister_engine(addr as *mut c_void, generation));
        // SAFETY: The engine was forgotten, so this test is its only owner; it is ended and deleted once
        // after the registry entry was removed.
        unsafe {
            TessBaseAPIEnd(addr as *mut c_void);
            TessBaseAPIDelete(addr as *mut c_void);
        }
        assert!(!is_registered(addr));
    }

    /// `TessBaseAPIGet{Bool,Int,Double}Variable` return only *whether the variable
    /// exists* and deliver the value through a third out-pointer. Declaring them
    /// without that parameter left the argument register holding whatever the previous
    /// call had put there, and tesseract stored through it — a wild write that
    /// corrupted the engine's own `Mutex` and killed the process on `Drop`
    /// (SIGSEGV on Linux, SIGBUS on macOS). Reading a variable back after flipping it
    /// pins both halves: the value must be the one that was set, not the constant
    /// "this variable exists".
    ///
    /// Tesseract's parameter vectors are populated by the `TessBaseAPI` constructor, so
    /// every assertion below holds on an engine that was never `init`ed. That matters:
    /// gating this test on loadable `eng` tessdata made it exit before its first
    /// assertion on any machine without a trained-data file, which is the one way it
    /// could pass while the bug was present. ~keep
    #[test]
    fn get_variable_accessors_return_the_stored_value() {
        /// `set_variable` writes a decimal string; the parsed double must round-trip
        /// exactly, so this only absorbs a formatting difference, never a wrong value. ~keep
        const DOUBLE_TOLERANCE: f64 = 1e-12;
        const EXPECTED_INT: i32 = 17;
        const EXPECTED_DOUBLE: f64 = 0.5;

        let api = TesseractAPI::new().expect("create engine");

        // A bool variable must track both states. The pre-fix code returned the C
        // "this variable exists" flag, which is 1 for both, so only the `false` leg
        // distinguishes a real read from that constant. ~keep
        api.set_variable("hocr_font_info", "1").expect("set hocr_font_info");
        assert!(
            api.get_bool_variable("hocr_font_info").expect("read hocr_font_info"),
            "hocr_font_info was set to 1 and must read back as true"
        );
        api.set_variable("hocr_font_info", "0").expect("clear hocr_font_info");
        assert!(
            !api.get_bool_variable("hocr_font_info").expect("read hocr_font_info"),
            "hocr_font_info was set to 0 and must read back as false, not the existence flag"
        );

        // 17 is neither 0 nor 1, so it cannot be confused with the existence flag. ~keep
        api.set_variable("edges_max_children_per_outline", &EXPECTED_INT.to_string())
            .expect("set int variable");
        assert_eq!(
            api.get_int_variable("edges_max_children_per_outline")
                .expect("read int variable"),
            EXPECTED_INT,
            "the int accessor must yield the stored value, not the existence flag"
        );

        api.set_variable("classify_min_slope", &EXPECTED_DOUBLE.to_string())
            .expect("set double variable");
        let read_double = api
            .get_double_variable("classify_min_slope")
            .expect("read double variable");
        assert!(
            (read_double - EXPECTED_DOUBLE).abs() < DOUBLE_TOLERANCE,
            "the double accessor must yield {EXPECTED_DOUBLE}, got {read_double}"
        );

        // An absent variable has no value to report, so each accessor must surface the
        // miss rather than hand back a default that reads as real data. ~keep
        let missing = "xberg_no_such_tesseract_variable";
        assert!(
            matches!(api.get_bool_variable(missing), Err(TesseractError::GetVariableError)),
            "an unknown bool variable must be GetVariableError, not a silent default"
        );
        assert!(
            matches!(api.get_int_variable(missing), Err(TesseractError::GetVariableError)),
            "an unknown int variable must be GetVariableError, not a silent default"
        );
        assert!(
            matches!(api.get_double_variable(missing), Err(TesseractError::GetVariableError)),
            "an unknown double variable must be GetVariableError, not a silent default"
        );
    }
}

#[cfg(all(test, any(feature = "build-tesseract", feature = "build-tesseract-wasm")))]
mod set_image_validation_tests {
    use super::*;

    /// Positive control: an ordinary tightly-packed RGB buffer (no row
    /// padding) must still be accepted byte-for-byte the same as before the
    /// overflow fix, since none of these values are anywhere near i32
    /// overflow range.
    #[test]
    fn accepts_ordinary_tightly_packed_rgb_buffer() {
        let width = 4;
        let height = 4;
        let bytes_per_pixel = 3;
        let bytes_per_line = width * bytes_per_pixel;
        let data = vec![0u8; (height * bytes_per_line) as usize];

        assert!(validate_image_buffer(data.len(), width, height, bytes_per_pixel, bytes_per_line).is_ok());
    }

    /// Positive control: a padded row (`bytes_per_line` wider than
    /// `width * bytes_per_pixel`, as the docs on `set_image` say is allowed)
    /// must still be accepted, proving the fix didn't tighten the padded-row
    /// case that ordinary callers rely on.
    #[test]
    fn accepts_padded_row_stride() {
        let width = 4;
        let height = 2;
        let bytes_per_pixel = 3;
        let min_bytes_per_line = width * bytes_per_pixel;
        let bytes_per_line = min_bytes_per_line + 4; // padded to a 16-byte stride
        let data = vec![0u8; (height * bytes_per_line) as usize];

        assert!(validate_image_buffer(data.len(), width, height, bytes_per_pixel, bytes_per_line).is_ok());
    }

    /// Negative control: a buffer one byte short of what tightly-packed
    /// dimensions require must still be rejected, proving the fix didn't
    /// loosen the ordinary short-buffer case.
    #[test]
    fn rejects_buffer_one_byte_short() {
        let width = 4;
        let height = 4;
        let bytes_per_pixel = 3;
        let bytes_per_line = width * bytes_per_pixel;
        let data = vec![0u8; (height * bytes_per_line) as usize - 1];

        let result = validate_image_buffer(data.len(), width, height, bytes_per_pixel, bytes_per_line);
        assert!(matches!(result, Err(TesseractError::InvalidImageData)));
    }

    /// `width * bytes_per_pixel` (100_000 * 100_000 = 10_000_000_000)
    /// overflows `i32::MAX` (2_147_483_647) and wraps to 1_410_065_408 under
    /// plain `i32` multiplication. Against the unfixed code this either
    /// panics with "attempt to multiply with overflow" (debug/test builds,
    /// which enable overflow checks by default) or, in a release build
    /// (overflow checks off), silently wraps and lets a `bytes_per_line` of
    /// 1 pass the `bytes_per_line < width * bytes_per_pixel` guard — the
    /// exact FFI buffer-over-read this fix closes. The `i64` arithmetic used
    /// here must instead cleanly return `InvalidBytesPerLine`.
    #[test]
    fn rejects_oversized_dimensions_without_overflow_panic() {
        let width = 100_000;
        let height = 1;
        let bytes_per_pixel = 100_000;
        let bytes_per_line = 1;
        let data = [0u8; 1];

        let result = validate_image_buffer(data.len(), width, height, bytes_per_pixel, bytes_per_line);
        assert!(matches!(result, Err(TesseractError::InvalidBytesPerLine)));
    }

    /// Same overflow-magnitude inputs as above, but with `bytes_per_line`
    /// itself set to the wrapped i32 value (1_410_065_408) that the unfixed
    /// `i32 * i32` comparison would have produced. Under the unfixed code in
    /// a release build this satisfies `bytes_per_line < width * bytes_per_pixel`
    /// (comparing the wrapped value to itself) and then computes
    /// `expected_size = height * bytes_per_line` with `height = 1`, which
    /// also fits in `i32` here — so the buffer-length check alone would not
    /// have caught it either. The fixed function must still reject it
    /// because the true required row width (10_000_000_000 bytes) vastly
    /// exceeds any real buffer.
    #[test]
    fn rejects_bytes_per_line_equal_to_wrapped_i32_product() {
        let width = 100_000;
        let height = 1;
        let bytes_per_pixel = 100_000;
        let wrapped_i32_product: i32 = 1_410_065_408;
        // No real buffer is allocated: only the *length* participates in the
        // arithmetic under test, and a genuine 1.4 GiB allocation would make
        // this test needlessly slow/memory-hungry without exercising anything
        // `wrapped_i32_product as usize` doesn't already cover.
        let claimed_data_len = wrapped_i32_product as usize;

        let result = validate_image_buffer(claimed_data_len, width, height, bytes_per_pixel, wrapped_i32_product);
        assert!(matches!(result, Err(TesseractError::InvalidBytesPerLine)));
    }

    #[test]
    fn rejects_non_positive_width_or_height() {
        assert!(matches!(
            validate_image_buffer(0, 0, 10, 3, 30),
            Err(TesseractError::InvalidDimensions)
        ));
        assert!(matches!(
            validate_image_buffer(0, 10, 0, 3, 30),
            Err(TesseractError::InvalidDimensions)
        ));
        assert!(matches!(
            validate_image_buffer(0, -1, 10, 3, 30),
            Err(TesseractError::InvalidDimensions)
        ));
    }

    #[test]
    fn rejects_non_positive_bytes_per_pixel() {
        assert!(matches!(
            validate_image_buffer(0, 10, 10, 0, 30),
            Err(TesseractError::InvalidBytesPerPixel)
        ));
        assert!(matches!(
            validate_image_buffer(0, 10, 10, -3, 30),
            Err(TesseractError::InvalidBytesPerPixel)
        ));
    }
}

#[cfg(all(test, any(feature = "build-tesseract", feature = "build-tesseract-wasm")))]
mod boxa_count_tests {
    use super::*;

    /// Positive control: an ordinary non-negative count must convert exactly,
    /// unchanged from the plain `as usize` cast it replaces.
    #[test]
    fn converts_non_negative_count_exactly() {
        assert_eq!(boxa_count_to_usize(0), 0);
        assert_eq!(boxa_count_to_usize(42), 42);
        assert_eq!(boxa_count_to_usize(c_int::MAX), c_int::MAX as usize);
    }

    /// Against the unfixed `count as usize` cast, a negative `boxaGetCount`
    /// result wraps to a `usize` near `usize::MAX` (e.g. `-1i32 as usize` is
    /// `18446744073709551615` on 64-bit targets), which panics with "capacity
    /// overflow" the moment it reaches `Vec::with_capacity`. The fixed
    /// conversion must instead treat any negative count as empty, matching
    /// the empty `BoundingBoxArray` every caller already returns for a null
    /// `boxa`.
    #[test]
    fn treats_negative_count_as_zero() {
        assert_eq!(boxa_count_to_usize(-1), 0);
        assert_eq!(boxa_count_to_usize(c_int::MIN), 0);
    }
}

#[cfg(test)]
mod native_signature_contract_tests {
    use super::*;

    #[test]
    fn text_direction_returns_a_boolean_status() {
        #[cfg(not(target_arch = "wasm32"))]
        type NativeFunction = unsafe extern "C-unwind" fn(*mut c_void, *mut c_int, *mut c_float) -> c_int;
        #[cfg(target_arch = "wasm32")]
        type NativeFunction = unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_float) -> c_int;

        let _: NativeFunction = super::TessBaseAPIGetTextDirection;
    }

    #[test]
    fn process_pages_returns_a_boolean_status_instead_of_text() {
        #[cfg(not(target_arch = "wasm32"))]
        type NativeFunction =
            unsafe extern "C-unwind" fn(*mut c_void, *const c_char, *const c_char, c_int, *mut c_void) -> c_int;
        #[cfg(target_arch = "wasm32")]
        type NativeFunction =
            unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char, c_int, *mut c_void) -> c_int;

        let _: NativeFunction = super::TessBaseAPIProcessPages;
    }
}

fn copy_borrowed_script_name(script_name: &CStr) -> Result<String> {
    Ok(script_name.to_str()?.to_owned())
}

#[cfg(test)]
mod borrowed_script_name_tests {
    use super::*;

    #[test]
    fn should_copy_osd_script_name_without_taking_ownership_gh2300() {
        let owner = CString::new("Han").unwrap();
        let copied = copy_borrowed_script_name(owner.as_c_str()).unwrap();
        assert_eq!(copied, "Han");
        assert_eq!(owner.as_bytes_with_nul(), b"Han\0");
        drop(copied);
        assert_eq!(owner.as_bytes(), b"Han");
    }

    #[test]
    fn should_reject_non_utf8_osd_script_names_without_freeing_them_gh2300() {
        let owner = CString::new(vec![0xff]).unwrap();
        assert!(copy_borrowed_script_name(owner.as_c_str()).is_err());
        assert_eq!(owner.as_bytes(), [0xff]);
    }
}
