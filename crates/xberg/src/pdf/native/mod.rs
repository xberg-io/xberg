//! xberg_native_pdf backend for PDF extraction.
//!
//! Provides text extraction,
//! metadata parsing, annotation extraction, image extraction, table detection,
//! form field extraction, and font metrics for heading hierarchy detection.

pub(crate) mod annotations;
pub(crate) mod forms;
pub(crate) mod geometry;
pub(crate) mod hierarchy;
pub(crate) mod images;
pub(crate) mod math_latex;
pub(crate) mod metadata;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) mod proven_dpi;
pub(crate) mod span_geometry;
pub(crate) mod table;
pub(crate) mod text;

use crate::Result;
use crate::error::XbergError;

/// Environment variable that sets the entry cap of the process-wide parsed-font cache.
/// `0` disables the cache; an unset, empty or unparseable value keeps the library default.
const FONT_CACHE_ENTRIES_ENV: &str = "XBERG_PDF_FONT_CACHE_ENTRIES";

/// Apply [`FONT_CACHE_ENTRIES_ENV`] to the global font cache, once per process, before the first
/// document is opened.
fn configure_font_cache() {
    static CONFIGURED: std::sync::Once = std::sync::Once::new();
    CONFIGURED.call_once(|| apply_font_cache_entries(std::env::var(FONT_CACHE_ENTRIES_ENV).ok().as_deref()));
}

fn apply_font_cache_entries(value: Option<&str>) {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return;
    };
    match value.parse::<usize>() {
        Ok(entries) => xberg_native_pdf::set_global_font_cache_capacity(entries),
        Err(error) => {
            tracing::warn!(variable = FONT_CACHE_ENTRIES_ENV, value, %error, "ignoring an unparseable font cache size");
        }
    }
}

/// Run a synchronous `xberg_native_pdf` operation under [`std::panic::catch_unwind`],
/// converting a panic into an ordinary error produced by `on_panic`.
///
/// `xberg_native_pdf`'s reading-order span sort — and the tategaki table strategy —
/// can panic with *"user-provided comparison function does not correctly
/// implement a total order"* on PDFs whose glyph geometry yields NaN or
/// non-antisymmetric comparison keys (xberg #1198). Because these calls run
/// synchronously on a Tokio worker, an uncaught panic unwinds through the async
/// boundary and surfaces to language bindings as an opaque `RustPanic`, aborting
/// the whole extraction. Catching it here turns a bad file into a recoverable
/// `Err` the caller can skip-and-log, and lets table extraction fall back to an
/// empty result while preserving the page text.
///
/// The closure is wrapped in [`std::panic::AssertUnwindSafe`]: the caught panic
/// originates in a self-contained `xberg_native_pdf` sort over a local `Vec`, so the
/// borrowed `PdfDocument` is not left in an observably-inconsistent state.
pub(crate) fn guard_native_panic<T, E>(
    op: impl FnOnce() -> std::result::Result<T, E>,
    on_panic: impl FnOnce(String) -> E,
) -> std::result::Result<T, E> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(op)) {
        Ok(result) => result,
        Err(payload) => Err(on_panic(panic_message(payload.as_ref()))),
    }
}

/// Extract a human-readable message from a caught panic payload.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

/// Wraps a [`xberg_native_pdf::PdfDocument`] with convenient constructors that map
/// xberg_native_pdf errors into [`XbergError::Parsing`].
pub(crate) struct NativeDocument {
    pub doc: xberg_native_pdf::PdfDocument,
}

/// Open the view used by page-based probes and renderers that reopen the source bytes.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline", feature = "layout-detection"))]
pub(crate) fn open_page_prefix(
    bytes: impl Into<bytes::Bytes>,
    limit: Option<usize>,
) -> xberg_native_pdf::Result<xberg_native_pdf::PdfDocument> {
    configure_font_cache();
    let mut doc = xberg_native_pdf::PdfDocument::from_bytes(bytes)?;
    if let Some(limit) = limit {
        doc.limit_pages(limit)?;
    }
    Ok(doc)
}

impl NativeDocument {
    /// Open a PDF from in-memory bytes with no password. Test-only convenience;
    /// production opens through `open_bytes_with_passwords` so configured
    /// passwords are always consulted.
    #[cfg(test)]
    pub(crate) fn open_bytes(bytes: &[u8]) -> Result<Self> {
        Self::open_bytes_with_passwords(bytes, &[])
    }

    /// Open a PDF from in-memory bytes, trying each candidate password for
    /// encrypted documents.
    ///
    /// xberg_native_pdf auto-authenticates with the empty password (the common default
    /// for lightly-encrypted PDFs). When that fails and the document is
    /// user-password protected, extraction previously returned an empty success
    /// because `PdfConfig.passwords` was never consulted (xberg-io/xberg#1223).
    /// Each candidate is tried in order; the first that authenticates wins. If
    /// the document is encrypted and none work, an error is returned rather than
    /// silently yielding empty text.
    #[cfg(test)]
    pub(crate) fn open_bytes_with_passwords(bytes: &[u8], passwords: &[String]) -> Result<Self> {
        Self::open_owned_bytes_with_passwords(bytes::Bytes::copy_from_slice(bytes), passwords)
    }

    pub(crate) fn open_owned_bytes_with_passwords(bytes: bytes::Bytes, passwords: &[String]) -> Result<Self> {
        configure_font_cache();
        let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes).map_err(|e| XbergError::Parsing {
            message: format!("xberg_native_pdf: failed to load bytes: {e}"),
            source: None,
        })?;

        let opened = doc.authenticate(b"").unwrap_or(false);
        if !opened {
            let mut authenticated = false;
            for password in passwords {
                if doc.authenticate(password.as_bytes()).unwrap_or(false) {
                    authenticated = true;
                    break;
                }
            }
            if !authenticated {
                return Err(XbergError::Parsing {
                    message: if passwords.is_empty() {
                        "PDF is encrypted and requires a password; set pdf_options.passwords".to_string()
                    } else {
                        "PDF is encrypted and none of the supplied passwords authenticated".to_string()
                    },
                    source: None,
                });
            }
        }

        Ok(Self { doc })
    }
}

#[cfg(test)]
mod font_cache_config_tests {
    use super::apply_font_cache_entries;

    #[test]
    fn the_font_cache_entry_cap_follows_the_configured_value_and_ignores_bad_input() {
        let (_, default_cap) = xberg_native_pdf::global_font_cache_stats();

        apply_font_cache_entries(Some("not a number"));
        apply_font_cache_entries(Some("  "));
        apply_font_cache_entries(None);
        assert_eq!(xberg_native_pdf::global_font_cache_stats().1, default_cap);

        apply_font_cache_entries(Some(" 37 "));
        assert_eq!(xberg_native_pdf::global_font_cache_stats().1, 37);

        xberg_native_pdf::set_global_font_cache_capacity(default_cap);
        assert_eq!(xberg_native_pdf::global_font_cache_stats().1, default_cap);
    }
}
