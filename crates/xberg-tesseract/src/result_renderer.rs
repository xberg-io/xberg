use crate::TesseractAPI;
use crate::error::{Result, TesseractError};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::sync::Arc;
use std::sync::Mutex;

pub struct TessResultRenderer {
    handle: Arc<Mutex<*mut c_void>>,
}

// SAFETY: The native renderer has no thread affinity. Calls use the lock or an exclusively owned renderer. ~keep
unsafe impl Send for TessResultRenderer {}
// SAFETY: The native renderer has no thread affinity. Calls use the lock or an exclusively owned renderer. ~keep
unsafe impl Sync for TessResultRenderer {}

impl TessResultRenderer {
    /// Creates a new instance of the TessResultRenderer.
    ///
    /// # Arguments
    ///
    /// * `outputbase` - Output base path.
    ///
    /// # Returns
    ///
    /// Returns the new instance of the TessResultRenderer.
    pub fn new_text_renderer(outputbase: &str) -> Result<Self> {
        let outputbase = CString::new(outputbase).map_err(|_| TesseractError::NullByteInString)?;
        // SAFETY: The constructor reads a live NUL-terminated path during the call and returns an owned renderer. ~keep
        let handle = unsafe { TessTextRendererCreate(outputbase.as_ptr()) };
        if handle.is_null() {
            Err(TesseractError::NullPointerError)
        } else {
            Ok(TessResultRenderer {
                handle: Arc::new(Mutex::new(handle)),
            })
        }
    }

    /// Creates a new instance of the TessResultRenderer for HOCR.
    ///
    /// # Arguments
    ///
    /// * `outputbase` - Output base path.
    ///
    /// # Returns
    ///
    /// Returns the new instance of the TessResultRenderer.
    pub fn new_hocr_renderer(outputbase: &str) -> Result<Self> {
        let outputbase = CString::new(outputbase).map_err(|_| TesseractError::NullByteInString)?;
        // SAFETY: The constructor reads a live NUL-terminated path during the call and returns an owned renderer. ~keep
        let handle = unsafe { TessHOcrRendererCreate(outputbase.as_ptr()) };
        if handle.is_null() {
            Err(TesseractError::NullPointerError)
        } else {
            Ok(TessResultRenderer {
                handle: Arc::new(Mutex::new(handle)),
            })
        }
    }

    /// Creates a new instance of the TessResultRenderer for PDF.
    ///
    /// # Arguments
    ///
    /// * `outputbase` - Output base path.
    /// * `datadir` - Data directory path.
    /// * `textonly` - Whether to include text only.
    ///
    /// # Returns
    ///
    /// Returns the new instance of the TessResultRenderer.
    pub fn new_pdf_renderer(outputbase: &str, datadir: &str, textonly: bool) -> Result<Self> {
        let outputbase = CString::new(outputbase).map_err(|_| TesseractError::NullByteInString)?;
        let datadir = CString::new(datadir).map_err(|_| TesseractError::NullByteInString)?;
        // SAFETY: The native constructor consumes the path contents during the call and expects an integer BOOL. ~keep
        let handle = unsafe { TessPDFRendererCreate(outputbase.as_ptr(), datadir.as_ptr(), textonly as c_int) };
        if handle.is_null() {
            Err(TesseractError::NullPointerError)
        } else {
            Ok(TessResultRenderer {
                handle: Arc::new(Mutex::new(handle)),
            })
        }
    }

    // The caller must exclude simultaneous renderer access after this lock is released. ~keep
    pub(crate) fn raw_handle(&self) -> Result<*mut c_void> {
        Ok(*self.handle.lock().map_err(|_| TesseractError::MutexLockError)?)
    }

    /// Begins a new document.
    ///
    /// # Arguments
    ///
    /// * `title` - Title of the document.
    ///
    /// # Returns
    ///
    /// Returns `true` if the document was created successfully, otherwise returns `false`.
    ///
    /// # Errors
    ///
    /// Returns a `TesseractError` if the string contains a null byte or if the mutex lock fails.
    pub fn begin_document(&self, title: &str) -> Result<bool> {
        let title = CString::new(title).map_err(|_| TesseractError::NullByteInString)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: The owned renderer is locked and the native call copies the live NUL-terminated title. ~keep
        Ok(unsafe { TessResultRendererBeginDocument(*handle, title.as_ptr()) != 0 })
    }

    /// Adds an image to the document.
    ///
    /// # Arguments
    ///
    /// * `api` - The TesseractAPI instance.
    ///
    /// # Returns
    ///
    /// Returns `true` if the image was added successfully, otherwise returns `false`.
    ///
    /// # Errors
    ///
    /// Returns a `TesseractError::MutexLockError` if either mutex lock fails.
    pub fn add_image(&self, api: &TesseractAPI) -> Result<bool> {
        let api_handle = api.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // Rendering recognizes on demand, which replaces the page result that iterators read. ~keep
        api.with_lazy_recognition(*api_handle, || {
            // SAFETY: Both guards are held. The call borrows the renderer and requires a live, initialized
            // TessBaseAPI. ~keep
            Ok(unsafe { TessResultRendererAddImage(*handle, *api_handle) != 0 })
        })
    }

    /// Ends the document.
    ///
    /// # Returns
    ///
    /// Returns `true` if the document was ended successfully, otherwise returns `false`.
    ///
    /// # Errors
    ///
    /// Returns a `TesseractError::MutexLockError` if the mutex lock fails.
    pub fn end_document(&self) -> Result<bool> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: The guard provides serialized access to the owned native renderer. ~keep
        Ok(unsafe { TessResultRendererEndDocument(*handle) != 0 })
    }

    /// Gets the extension of the document.
    ///
    /// # Returns
    ///
    /// Returns the extension as a `String` if successful, otherwise returns an error.
    ///
    /// # Errors
    ///
    /// Returns a `TesseractError::MutexLockError` if the mutex lock fails,
    /// `TesseractError::NullPointerError` if the extension pointer is null,
    /// or `TesseractError::Utf8Error` if the extension contains invalid UTF-8.
    pub fn get_extension(&self) -> Result<String> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: The owned renderer is locked while obtaining its borrowed extension pointer. ~keep
        let ext_ptr = unsafe { TessResultRendererExtention(*handle) };
        if ext_ptr.is_null() {
            Err(TesseractError::NullPointerError)
        } else {
            // SAFETY: The non-null extension points to NUL-terminated native storage; copy it under the lock. ~keep
            let c_str = unsafe { CStr::from_ptr(ext_ptr) };
            Ok(c_str.to_str()?.to_owned())
        }
    }

    /// Gets the title of the document.
    ///
    /// # Returns
    ///
    /// Returns the title as a `String` if successful, otherwise returns an error.
    ///
    /// # Errors
    ///
    /// Returns a `TesseractError::MutexLockError` if the mutex lock fails,
    /// `TesseractError::NullPointerError` if the title pointer is null,
    /// or `TesseractError::Utf8Error` if the title contains invalid UTF-8.
    pub fn get_title(&self) -> Result<String> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: The owned renderer is locked while obtaining the pointer to its internal title string. ~keep
        let title_ptr = unsafe { TessResultRendererTitle(*handle) };
        if title_ptr.is_null() {
            Err(TesseractError::NullPointerError)
        } else {
            // SAFETY: The non-null title is NUL-terminated and the lock prevents another wrapper call from replacing
            // it. ~keep
            let c_str = unsafe { CStr::from_ptr(title_ptr) };
            Ok(c_str.to_str()?.to_owned())
        }
    }

    /// Gets the number of images in the document.
    ///
    /// # Returns
    ///
    /// Returns the number of images as an `i32`.
    ///
    /// # Errors
    ///
    /// Returns a `TesseractError::MutexLockError` if the mutex lock fails.
    pub fn get_image_num(&self) -> Result<i32> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: The guard serializes reading the image count from the owned native renderer. ~keep
        Ok(unsafe { TessResultRendererImageNum(*handle) })
    }
}

impl Drop for TessResultRenderer {
    fn drop(&mut self) {
        if let Ok(handle) = self.handle.lock() {
            // SAFETY: The wrapper owns the renderer allocated by a native constructor; this is its matching deleter.
            // ~keep
            unsafe { TessDeleteResultRenderer(*handle) };
        }
    }
}

ffi_extern! {
    pub fn TessTextRendererCreate(outputbase: *const c_char) -> *mut c_void;
    pub fn TessHOcrRendererCreate(outputbase: *const c_char) -> *mut c_void;
    pub fn TessPDFRendererCreate(outputbase: *const c_char, datadir: *const c_char, textonly: c_int) -> *mut c_void;
    pub fn TessDeleteResultRenderer(renderer: *mut c_void);
    pub fn TessResultRendererBeginDocument(renderer: *mut c_void, title: *const c_char) -> c_int;
    #[cfg_attr(
        all(feature = "build-tesseract", not(target_arch = "wasm32")),
        link_name = "xberg_TessResultRendererAddImage"
    )]
    pub fn TessResultRendererAddImage(renderer: *mut c_void, api: *mut c_void) -> c_int;
    pub fn TessResultRendererEndDocument(renderer: *mut c_void) -> c_int;
    pub fn TessResultRendererExtention(renderer: *mut c_void) -> *const c_char;
    pub fn TessResultRendererTitle(renderer: *mut c_void) -> *const c_char;
    pub fn TessResultRendererImageNum(renderer: *mut c_void) -> c_int;
}
