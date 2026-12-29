//! xberg_native_pdf backend for PDF extraction.
//!
//! Provides text extraction,
//! metadata parsing, annotation extraction, image extraction, table detection,
//! form field extraction, and font metrics for heading hierarchy detection.

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) mod added_page_work;
pub(crate) mod annotations;
pub(crate) mod captions;
pub(crate) mod forms;
pub(crate) mod geometry;
pub(crate) mod hierarchy;
pub(crate) mod images;
pub(crate) mod limits;
pub(crate) mod math_latex;
pub(crate) mod metadata;
pub(crate) mod placed_additions;
#[cfg(feature = "pdf")]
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

/// How a probe or renderer reopens the source bytes: authenticated with the configured passwords
/// and truncated to the page limit, so it sees the document the main extraction sees. A reopen
/// that skipped authentication read a user-password PDF as pages with no text.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline", feature = "layout-detection"))]
#[derive(Clone, Default)]
pub(crate) struct PdfReopen {
    pub(crate) passwords: Vec<String>,
    pub(crate) page_limit: Option<usize>,
    pub(crate) limits: xberg_native_pdf::ResourceLimits,
    /// The document the native read parsed, which [`Self::open_shared`] hands out in place of
    /// parsing the same buffer again.
    pub(crate) shared: Option<std::sync::Arc<xberg_native_pdf::PdfDocument>>,
}

/// Prints how many passwords there are, never the passwords: a `{:?}` of a config that holds one
/// reaches logs and error chains.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline", feature = "layout-detection"))]
impl std::fmt::Debug for PdfReopen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PdfReopen")
            .field("passwords", &format_args!("[{} redacted]", self.passwords.len()))
            .field("page_limit", &self.page_limit)
            .field("limits", &self.limits)
            .finish()
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline", feature = "layout-detection"))]
impl PdfReopen {
    #[cfg(all(test, feature = "layout-detection"))]
    pub(crate) fn with_page_limit(page_limit: Option<usize>) -> Self {
        Self {
            passwords: Vec::new(),
            page_limit,
            limits: Default::default(),
            shared: None,
        }
    }

    /// The shared document when `content` is the buffer it was parsed from, which carries the
    /// passwords, page limit and engine limits already.
    pub(crate) fn shared_for(&self, content: &bytes::Bytes) -> Option<&std::sync::Arc<xberg_native_pdf::PdfDocument>> {
        self.shared.as_ref().filter(|document| {
            let source = document.source_bytes();
            std::ptr::eq(source.as_ptr(), content.as_ptr()) && source.len() == content.len()
        })
    }

    /// [`Self::shared_for`], or [`Self::open`] when no shared document matches.
    pub(crate) fn open_shared(&self, content: &bytes::Bytes) -> Result<std::sync::Arc<xberg_native_pdf::PdfDocument>> {
        match self.shared_for(content) {
            Some(document) => Ok(std::sync::Arc::clone(document)),
            None => self.open(content.clone()).map(std::sync::Arc::new),
        }
    }

    pub(crate) fn open(&self, bytes: impl Into<bytes::Bytes>) -> Result<xberg_native_pdf::PdfDocument> {
        configure_font_cache();
        let bytes: bytes::Bytes = bytes.into();
        #[cfg(test)]
        record_native_document_open(&bytes);
        let mut doc =
            xberg_native_pdf::PdfDocument::from_bytes_with_limits(bytes, self.limits.clone()).map_err(|e| {
                XbergError::Parsing {
                    message: format!("xberg_native_pdf: failed to load bytes: {e}"),
                    source: None,
                }
            })?;
        authenticate_with_passwords(&doc, &self.passwords)?;
        if let Some(limit) = self.page_limit {
            doc.limit_pages(limit).map_err(|e| XbergError::Parsing {
                message: format!("xberg_native_pdf: failed to limit pages: {e}"),
                source: None,
            })?;
        }
        Ok(doc)
    }
}

/// Authenticate with the empty password, then each candidate in order; the first that works wins.
/// An encrypted document nothing opens is an error rather than silently empty text.
pub(crate) fn authenticate_with_passwords(doc: &xberg_native_pdf::PdfDocument, passwords: &[String]) -> Result<()> {
    if doc.authenticate(b"").unwrap_or(false) {
        return Ok(());
    }
    if passwords
        .iter()
        .any(|password| doc.authenticate(password.as_bytes()).unwrap_or(false))
    {
        return Ok(());
    }
    Err(XbergError::Parsing {
        message: if passwords.is_empty() {
            "PDF is encrypted and requires a password; set pdf_options.passwords".to_string()
        } else {
            "PDF is encrypted and none of the supplied passwords authenticated".to_string()
        },
        source: None,
    })
}

#[cfg(test)]
static NATIVE_DOCUMENT_OPENS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<u64, usize>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
fn native_document_open_key(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// Reset the test-only count of native document opens that parse these PDF bytes.
#[cfg(test)]
pub(crate) fn reset_native_document_opens(bytes: &[u8]) {
    NATIVE_DOCUMENT_OPENS
        .lock()
        .expect("native open counter lock")
        .remove(&native_document_open_key(bytes));
}

/// Count one parse of these bytes.
#[cfg(test)]
pub(crate) fn record_native_document_open(bytes: &[u8]) {
    *NATIVE_DOCUMENT_OPENS
        .lock()
        .expect("native open counter lock")
        .entry(native_document_open_key(bytes))
        .or_default() += 1;
}

/// Number of native documents parsed from these bytes since the last reset.
#[cfg(test)]
pub(crate) fn native_document_opens(bytes: &[u8]) -> usize {
    NATIVE_DOCUMENT_OPENS
        .lock()
        .expect("native open counter lock")
        .get(&native_document_open_key(bytes))
        .copied()
        .unwrap_or(0)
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
        Self::open_owned_bytes_with_passwords(bytes::Bytes::copy_from_slice(bytes), passwords, Default::default())
    }

    #[cfg(any(test, feature = "ocr", feature = "ocr-pipeline"))]
    pub(crate) fn open_owned_bytes_with_passwords(
        bytes: bytes::Bytes,
        passwords: &[String],
        limits: xberg_native_pdf::ResourceLimits,
    ) -> Result<Self> {
        Self::open_owned_bytes_with_passwords_counting(bytes, passwords, limits).1
    }

    /// Open an owned-byte document and also return the native page count observed with the same
    /// bytes, configured passwords and authentication state the main extraction will use.
    ///
    /// The caller can enforce `security_limits.max_pages` from the count and hand the opened
    /// document to [`Self::open_owned_bytes_with_passwords`]'s consumer without parsing the file
    /// twice. A failed open/auth still leaves the count `None` so page-limit enforcement keeps
    /// its lopdf fallback and the stored result reports the original open error.
    pub(crate) fn open_owned_bytes_with_passwords_counting(
        bytes: bytes::Bytes,
        passwords: &[String],
        limits: xberg_native_pdf::ResourceLimits,
    ) -> (Option<usize>, Result<Self>) {
        configure_font_cache();
        #[cfg(test)]
        record_native_document_open(&bytes);
        let opened = xberg_native_pdf::PdfDocument::from_bytes_with_limits(bytes, limits);
        let (native_count, auth) = match &opened {
            Ok(doc) => {
                let auth = authenticate_with_passwords(doc, passwords);
                let count = doc.page_count().ok();
                (count, Some(auth))
            }
            Err(_) => (None, None),
        };
        let result = match opened {
            Ok(doc) => match auth.expect("a successful open records its authentication result") {
                Ok(()) => Ok(Self { doc }),
                Err(error) => Err(error),
            },
            Err(error) => Err(XbergError::Parsing {
                message: format!("xberg_native_pdf: failed to load bytes: {error}"),
                source: None,
            }),
        };
        (native_count, result)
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

#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline", feature = "layout-detection")))]
mod reopen_tests {
    use super::PdfReopen;

    const ENCRYPTED: &[u8] = include_bytes!("../../../tests/fixtures/pdf/encrypted_needs_password.pdf");

    fn reopen(passwords: &[&str], page_limit: Option<usize>) -> PdfReopen {
        PdfReopen {
            passwords: passwords.iter().map(|p| (*p).to_string()).collect(),
            page_limit,
            limits: Default::default(),
            shared: None,
        }
    }

    fn text_of(doc: &xberg_native_pdf::PdfDocument) -> String {
        format!("{:?}", doc.extract_page_text(0).expect("page 0 reads"))
    }

    #[test]
    fn debug_output_never_holds_a_password() {
        let shown = format!("{:?}", reopen(&["hunter2-secret", "other"], Some(3)));
        assert!(!shown.contains("hunter2") && !shown.contains("other"), "{shown}");
        assert!(shown.contains("2 redacted") && shown.contains("Some(3)"), "{shown}");
    }

    #[test]
    fn reopen_authenticates_with_the_configured_password() {
        let doc = reopen(&["secret"], None)
            .open(bytes::Bytes::from_static(ENCRYPTED))
            .unwrap();
        assert!(text_of(&doc).contains("Hello Encrypted World"));
    }

    #[test]
    fn reopen_without_the_password_errors_instead_of_reading_empty_pages() {
        let error = reopen(&[], None)
            .open(bytes::Bytes::from_static(ENCRYPTED))
            .unwrap_err();
        assert!(error.to_string().contains("requires a password"), "{error}");
        let error = reopen(&["wrong"], None)
            .open(bytes::Bytes::from_static(ENCRYPTED))
            .unwrap_err();
        assert!(error.to_string().contains("none of the supplied passwords"), "{error}");
    }

    #[test]
    fn a_shared_document_is_handed_out_only_for_the_buffer_it_was_parsed_from() {
        let content = bytes::Bytes::from(ENCRYPTED.to_vec());
        let mut reopener = reopen(&["secret"], None);
        let parsed = std::sync::Arc::new(reopener.open(content.clone()).unwrap());
        reopener.shared = Some(std::sync::Arc::clone(&parsed));

        let same_buffer = reopener.open_shared(&content.clone()).unwrap();
        let equal_copy = reopener.open_shared(&bytes::Bytes::copy_from_slice(ENCRYPTED)).unwrap();

        assert!(std::sync::Arc::ptr_eq(&parsed, &same_buffer));
        assert!(!std::sync::Arc::ptr_eq(&parsed, &equal_copy));
    }

    #[test]
    fn reopen_applies_the_page_limit_after_authenticating() {
        let doc = reopen(&["secret"], Some(1))
            .open(bytes::Bytes::from_static(ENCRYPTED))
            .unwrap();
        assert_eq!(doc.page_count().unwrap(), 1);
    }
}
