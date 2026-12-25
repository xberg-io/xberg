use crate::error::{Result, TesseractError};
use std::os::raw::{c_int, c_void};
use std::sync::{Arc, Mutex};

pub struct TessMonitor {
    handle: Arc<Mutex<*mut c_void>>,
}

// SAFETY: The owned ETEXT_DESC has no thread affinity. Native recognition uses it under the guard. ~keep
unsafe impl Send for TessMonitor {}
// SAFETY: The owned ETEXT_DESC has no thread affinity. Native recognition uses it under the guard. ~keep
unsafe impl Sync for TessMonitor {}

impl TessMonitor {
    /// Creates a new instance of the TessMonitor.
    ///
    /// # Returns
    ///
    /// Returns the new instance of the TessMonitor.
    ///
    /// # Errors
    ///
    /// Returns [`TesseractError::NullPointerError`] when the native allocation fails.
    pub fn new() -> Result<Self> {
        // SAFETY: The constructor takes no arguments and returns null or an owned ETEXT_DESC allocation. ~keep
        Self::from_handle(unsafe { TessMonitorCreate() })
    }

    /// Takes ownership of `handle`, which is null or an owned ETEXT_DESC allocation.
    fn from_handle(handle: *mut c_void) -> Result<Self> {
        if handle.is_null() {
            return Err(TesseractError::NullPointerError);
        }
        Ok(TessMonitor {
            handle: Arc::new(Mutex::new(handle)),
        })
    }

    /// Sets the deadline for the monitor.
    ///
    /// # Arguments
    ///
    /// * `deadline` - Deadline in milliseconds.
    ///
    /// # Errors
    ///
    /// Returns a `TesseractError::MutexLockError` if the mutex lock fails.
    pub fn set_deadline(&self, deadline: i32) -> Result<()> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        // SAFETY: The monitor owns its native allocation and the guard serializes writes to the deadline. ~keep
        unsafe { TessMonitorSetDeadlineMSecs(*handle, deadline) };
        Ok(())
    }

    pub(crate) fn with_handle<T>(&self, action: impl FnOnce(*mut c_void) -> T) -> Result<T> {
        let handle = self.handle.lock().map_err(|_| TesseractError::MutexLockError)?;
        if handle.is_null() {
            return Err(TesseractError::OcrError);
        }
        Ok(action(*handle))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn with_cancel<F: Fn() -> bool>(
        &self,
        stop: &F,
        recognize: impl FnOnce(*mut c_void) -> Result<()>,
    ) -> Result<()> {
        unsafe extern "C" fn cancelled<F: Fn() -> bool>(data: *mut c_void, _: c_int) -> bool {
            // SAFETY: with_cancel borrows the callback for the synchronous recognition call.
            let stop = unsafe { &*data.cast::<F>() };
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(stop)).unwrap_or(true)
        }

        self.with_handle(|handle| {
            // SAFETY: this private monitor is locked for the call and the callback outlives it.
            unsafe {
                TessMonitorSetCancelThis(handle, std::ptr::from_ref(stop).cast_mut().cast());
                TessMonitorSetCancelFunc(handle, Some(cancelled::<F>));
            }
            let result = recognize(handle);
            // SAFETY: the native call returned and no callback can still be running.
            unsafe {
                TessMonitorSetCancelFunc(handle, None);
                TessMonitorSetCancelThis(handle, std::ptr::null_mut());
            }
            result
        })?
    }
}

impl Drop for TessMonitor {
    fn drop(&mut self) {
        if let Ok(handle) = self.handle.lock() {
            // SAFETY: No operation can hold the monitor through this wrapper at drop; the native deleter frees its
            // allocation. ~keep
            unsafe { TessMonitorDelete(*handle) };
        }
    }
}

#[cfg(all(test, any(feature = "build-tesseract", feature = "build-tesseract-wasm")))]
mod tests {
    use super::*;

    #[test]
    fn a_failed_native_allocation_is_an_error() {
        assert!(matches!(
            TessMonitor::from_handle(std::ptr::null_mut()),
            Err(TesseractError::NullPointerError)
        ));
    }
}

ffi_extern! {
    pub fn TessMonitorCreate() -> *mut c_void;
    pub fn TessMonitorDelete(monitor: *mut c_void);
    pub fn TessMonitorSetDeadlineMSecs(monitor: *mut c_void, deadline: c_int);
    #[cfg(not(target_arch = "wasm32"))]
    fn TessMonitorSetCancelFunc(monitor: *mut c_void, callback: Option<unsafe extern "C" fn(*mut c_void, c_int) -> bool>);
    #[cfg(not(target_arch = "wasm32"))]
    fn TessMonitorSetCancelThis(monitor: *mut c_void, data: *mut c_void);
}
