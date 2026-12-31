//! The resource bounds one [`PdfDocument`](crate::PdfDocument) applies to the data it reads.

use std::sync::Arc;

use crate::error::{Error, Result};

/// A caller's "stop now" question, asked while a page is read or rendered.
pub(crate) type Interrupt = dyn Fn() -> bool + Send + Sync;

/// Operators read between two questions to the interrupt.
pub(crate) const INTERRUPT_STRIDE: usize = 4_096;

/// The byte bound shared by the decoders, image expanders and page readers.
pub(crate) const DEFAULT_MAX_BYTES: usize = 256 * 1024 * 1024;

/// Operators read from one content stream by default.
pub(crate) const DEFAULT_MAX_OPERATORS: usize = 1_000_000;

/// Form XObjects read inside one another by default.
const DEFAULT_MAX_FORM_DEPTH: u32 = 16;

/// A tiny Form still consumes this much of a page walk's Form content budget.
pub(crate) const MIN_FORM_CONTENT_CHARGE: usize = 4_096;

/// Form XObject content bytes the text of one page is read from by default.
const DEFAULT_MAX_FORM_CONTENT_BYTES: usize = 4 * DEFAULT_MAX_BYTES;

/// Bytes of clip masks the open graphics states of one page render save by default.
const DEFAULT_MAX_SAVED_CLIP_BYTES: usize = 4 * DEFAULT_MAX_BYTES;

/// Longest side of a rendered page in pixels by default.
const DEFAULT_MAX_CANVAS_EDGE: u32 = 16_384;

/// Pixels of a rendered page by default. An A0 page at 300 dpi is about 139 million.
const DEFAULT_MAX_CANVAS_PIXELS: u64 = 200_000_000;

/// Largest ratio of decoded to encoded bytes a stream may reach by default.
pub(crate) const DEFAULT_MAX_DECOMPRESSION_RATIO: u32 = 100;

/// Internal Core bridge: a limit on the work that all renders of a page do together.
#[doc(hidden)]
pub trait RenderWork: Send + Sync {
    /// The units that the page of index `page` may still use. `None` for a page without a limit.
    fn left(&self, page: usize) -> Option<u64>;

    /// Reports the `units` that a render of a limited page used. A render that needed more than were
    /// left reports all of them.
    fn spend(&self, page: usize, units: u64);
}

/// Bounds on the work one document may cause.
///
/// Set them when the document is opened, with
/// [`PdfDocument::from_bytes_with_limits`](crate::PdfDocument::from_bytes_with_limits).
/// A value of `0` disables the bound it belongs to, except for [`Self::max_form_depth`],
/// where it reads no Form XObject at all.
///
/// ```
/// use xberg_native_pdf::ResourceLimits;
///
/// let limits = ResourceLimits::default().with_max_decompression_ratio(20);
/// assert_eq!(limits.max_decompression_ratio, 20);
/// ```
#[non_exhaustive]
#[derive(Clone)]
pub struct ResourceLimits {
    /// Largest decoded size of one stream, in bytes. Defaults to 256 MB, or to
    /// `XBERG_NATIVE_PDF_MAX_DECOMPRESS_MB` when that variable is set.
    pub max_decompressed_size: usize,

    /// Largest ratio of decoded to encoded bytes of one stream. Defaults to 100.
    pub max_decompression_ratio: u32,

    /// Most operators read from one content stream; the rest are dropped with a warning.
    /// Defaults to 1,000,000.
    pub max_operators: usize,

    /// Most Form XObjects read inside one another. Defaults to 16.
    pub max_form_depth: u32,

    /// Most bytes of Form XObject content one page walk reads, a Form counted each time it is
    /// walked and as at least 4 KiB; the Forms past it are skipped with a warning. Defaults to
    /// 1 GiB.
    pub max_form_content_bytes: usize,

    /// Largest raster one image may be expanded to, in bytes of samples. Defaults to 256 MB.
    /// An image of 1, 2 or 4 bits a sample that would unpack past it stays packed.
    /// Some image decoders also keep a fixed 256 MB ceiling, so a higher value may have no
    /// effect on them. Images passed through still encoded as JPEG or JPEG 2000 are not expanded.
    /// The images one page returns also hold at most four times this many bytes together.
    pub max_image_bytes: usize,

    /// Most bytes of clip masks that the open graphics states of one page render save together, a mask
    /// counted once however many states share it. Past it the render ends with
    /// [`Error::LimitExceeded`](crate::Error::LimitExceeded). Defaults to 1 GiB.
    pub max_saved_clip_bytes: usize,

    /// Longest side of a rendered page, in pixels. Defaults to 16,384.
    pub max_canvas_edge: u32,

    /// Most pixels of a rendered page. Defaults to 200,000,000.
    pub max_canvas_pixels: u64,

    /// Asked before the first operator of a content stream and every 4,096 operators after it
    /// while a page is parsed, read or rendered; `true` ends the call with
    /// [`Error::Cancelled`](crate::Error::Cancelled). Once it has returned `true` it must keep
    /// doing so. The caller owns any deadline. Defaults to `None`.
    ///
    /// It is not asked while a font is loaded, including the parse of its Type 3 glyph
    /// procedures; [`Self::max_operators`] still bounds each of those.
    pub interrupt: Option<Arc<dyn Fn() -> bool + Send + Sync>>,

    /// Internal Core bridge: the work that the renders of chosen pages may do. A page that needs more fails
    /// with [`Error::LimitExceeded`](crate::Error::LimitExceeded).
    #[doc(hidden)]
    pub render_work: Option<Arc<dyn RenderWork>>,
}

impl std::fmt::Debug for ResourceLimits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResourceLimits")
            .field("max_decompressed_size", &self.max_decompressed_size)
            .field("max_decompression_ratio", &self.max_decompression_ratio)
            .field("max_operators", &self.max_operators)
            .field("max_form_depth", &self.max_form_depth)
            .field("max_form_content_bytes", &self.max_form_content_bytes)
            .field("max_image_bytes", &self.max_image_bytes)
            .field("max_saved_clip_bytes", &self.max_saved_clip_bytes)
            .field("max_canvas_edge", &self.max_canvas_edge)
            .field("max_canvas_pixels", &self.max_canvas_pixels)
            .field("interrupt", &self.interrupt.is_some())
            .field("render_work", &self.render_work.is_some())
            .finish()
    }
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_decompressed_size: crate::decoders::default_max_decompressed_size(),
            max_decompression_ratio: DEFAULT_MAX_DECOMPRESSION_RATIO,
            max_operators: DEFAULT_MAX_OPERATORS,
            max_form_depth: DEFAULT_MAX_FORM_DEPTH,
            max_form_content_bytes: DEFAULT_MAX_FORM_CONTENT_BYTES,
            max_image_bytes: DEFAULT_MAX_BYTES,
            max_saved_clip_bytes: DEFAULT_MAX_SAVED_CLIP_BYTES,
            max_canvas_edge: DEFAULT_MAX_CANVAS_EDGE,
            max_canvas_pixels: DEFAULT_MAX_CANVAS_PIXELS,
            interrupt: None,
            render_work: None,
        }
    }
}

impl ResourceLimits {
    /// Replace [`Self::max_decompressed_size`].
    #[must_use]
    pub fn with_max_decompressed_size(mut self, bytes: usize) -> Self {
        self.max_decompressed_size = bytes;
        self
    }

    /// Replace [`Self::max_decompression_ratio`].
    #[must_use]
    pub fn with_max_decompression_ratio(mut self, ratio: u32) -> Self {
        self.max_decompression_ratio = ratio;
        self
    }

    /// Replace [`Self::max_operators`].
    #[must_use]
    pub fn with_max_operators(mut self, operators: usize) -> Self {
        self.max_operators = operators;
        self
    }

    /// Replace [`Self::max_form_depth`].
    #[must_use]
    pub fn with_max_form_depth(mut self, depth: u32) -> Self {
        self.max_form_depth = depth;
        self
    }

    /// Replace [`Self::max_form_content_bytes`].
    #[must_use]
    pub fn with_max_form_content_bytes(mut self, bytes: usize) -> Self {
        self.max_form_content_bytes = bytes;
        self
    }

    /// Replace [`Self::max_image_bytes`].
    #[must_use]
    pub fn with_max_image_bytes(mut self, bytes: usize) -> Self {
        self.max_image_bytes = bytes;
        self
    }

    /// Replace [`Self::max_saved_clip_bytes`].
    #[must_use]
    pub fn with_max_saved_clip_bytes(mut self, bytes: usize) -> Self {
        self.max_saved_clip_bytes = bytes;
        self
    }

    /// Replace [`Self::max_canvas_edge`].
    #[must_use]
    pub fn with_max_canvas_edge(mut self, pixels: u32) -> Self {
        self.max_canvas_edge = pixels;
        self
    }

    /// Replace [`Self::max_canvas_pixels`].
    #[must_use]
    pub fn with_max_canvas_pixels(mut self, pixels: u64) -> Self {
        self.max_canvas_pixels = pixels;
        self
    }

    /// Replace [`Self::interrupt`].
    #[must_use]
    pub fn with_interrupt(mut self, interrupt: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.interrupt = Some(Arc::new(interrupt));
        self
    }

    /// Replace [`Self::render_work`].
    #[doc(hidden)]
    #[must_use]
    pub fn with_render_work(mut self, work: Arc<dyn RenderWork>) -> Self {
        self.render_work = Some(work);
        self
    }

    /// [`Self::interrupt`], borrowed.
    pub(crate) fn interrupt(&self) -> Option<&Interrupt> {
        self.interrupt.as_deref()
    }

    /// Fail with [`Error::Cancelled`] when the interrupt asks to stop.
    pub(crate) fn check_interrupt(&self) -> Result<()> {
        check_interrupt_at(self.interrupt(), 0)
    }

    /// [`Self::max_operators`] as a count to compare against.
    pub(crate) fn operator_cap(&self) -> usize {
        operator_cap(self.max_operators)
    }

    /// The canvas bounds as the `(edge, pixels)` pair the renderer takes.
    pub(crate) fn canvas(&self) -> (u32, u64) {
        (self.max_canvas_edge, self.max_canvas_pixels)
    }

    /// Refuse an image raster of `bytes` bytes past [`Self::max_image_bytes`].
    pub(crate) fn check_image_bytes(&self, bytes: u64) -> Result<()> {
        check("image_bytes", bytes, self.max_image_bytes as u64)
    }
}

/// Ask `interrupt` before operator `index` when the index is a multiple of the stride.
pub(crate) fn check_interrupt_at(interrupt: Option<&Interrupt>, index: usize) -> Result<()> {
    match interrupt {
        Some(stop) if index.is_multiple_of(INTERRUPT_STRIDE) && stop() => Err(Error::Cancelled),
        _ => Ok(()),
    }
}

/// An operator limit as a count to compare against, where `0` means no limit.
pub(crate) fn operator_cap(max_operators: usize) -> usize {
    match max_operators {
        0 => usize::MAX,
        cap => cap,
    }
}

/// Refuse a page canvas past the `(edge, pixels)` bounds.
pub(crate) fn check_canvas(width: u32, height: u32, (max_edge, max_pixels): (u32, u64)) -> Result<()> {
    check("canvas_edge", u64::from(width.max(height)), u64::from(max_edge))?;
    check("canvas_pixels", u64::from(width) * u64::from(height), max_pixels)
}

fn check(limit: &'static str, value: u64, max: u64) -> Result<()> {
    if max > 0 && value > max {
        return Err(Error::LimitExceeded {
            limit,
            value,
            max,
            filter: None,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GH#1754: the environment override must reach the default limit too.
    #[test]
    fn max_decompressed_size_tracks_the_crate_wide_default() {
        let default_cap = crate::decoders::default_max_decompressed_size();
        assert_eq!(ResourceLimits::default().max_decompressed_size, default_cap);
        assert_eq!(ResourceLimits::default().max_decompression_ratio, 100);
    }

    #[test]
    fn defaults_of_the_document_bounds() {
        let limits = ResourceLimits::default();
        assert_eq!(limits.max_operators, 1_000_000);
        assert_eq!(limits.max_form_depth, 16);
        assert_eq!(limits.max_form_content_bytes, 1_073_741_824);
        assert_eq!(limits.max_image_bytes, 268_435_456);
        assert_eq!(limits.max_saved_clip_bytes, 1_073_741_824);
        assert_eq!(limits.max_canvas_edge, 16_384);
        assert_eq!(limits.max_canvas_pixels, 200_000_000);
        assert!(limits.interrupt.is_none());
        assert!(limits.render_work.is_none());
    }

    #[test]
    fn the_interrupt_is_asked_before_the_first_operator_and_each_stride_after_it() {
        let asked = Arc::new(std::sync::Mutex::new(0_usize));
        let counter = Arc::clone(&asked);
        let limits = ResourceLimits::default().with_interrupt(move || {
            *counter.lock().unwrap() += 1;
            false
        });
        for index in 0..10_000 {
            check_interrupt_at(limits.interrupt(), index).unwrap();
        }
        assert_eq!(*asked.lock().unwrap(), 3);

        let stopped = ResourceLimits::default().with_interrupt(|| true);
        assert!(matches!(stopped.check_interrupt(), Err(Error::Cancelled)));
        assert!(check_interrupt_at(stopped.interrupt(), 1).is_ok());
    }
}
