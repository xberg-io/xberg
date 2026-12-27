//! OCR backend plugin trait.
//!
//! This module defines the trait for implementing custom OCR backends.

use crate::Result;
use crate::core::config::OcrConfig;
use crate::ocr_receipt::OcrReadReceipt;
use crate::plugins::Plugin;
use crate::types::ExtractedDocument;
use async_trait::async_trait;
use bytes::Bytes;
use std::path::Path;
use std::sync::Arc;

#[cfg(not(feature = "tokio-runtime"))]
use crate::XbergError;

/// Share a rendered raster with an [`OcrBackend::process_image_owned`] call without copying it.
#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub(crate) fn shared_image_bytes(data: &Arc<Vec<u8>>) -> Bytes {
    struct Shared(Arc<Vec<u8>>);
    impl AsRef<[u8]> for Shared {
        fn as_ref(&self) -> &[u8] {
            self.0.as_slice()
        }
    }
    Bytes::from_owner(Shared(Arc::clone(data)))
}

/// An uncompressed RGB8 page raster handed to an OCR backend without an encode/decode round trip.
///
/// Built-in backends that can read pixels directly override [`OcrBackend::process_rgb_pixels`] and
/// never touch the encoded form. Every other backend (plugins, foreign-language bindings) is
/// served by [`OcrRaster::encoded_png`], which encodes the raster as a PNG once, on first use, and
/// shares the result with every later consumer (retries, other backends). A raster whose pixels
/// are only ever read directly is therefore never encoded at all.
///
/// Excluded from the polyglot binding surface: it is a host-side perf type; foreign backends
/// receive the encoded bytes through [`OcrBackend::process_image`].
#[cfg_attr(alef, alef(skip))]
#[derive(Debug)]
pub struct OcrRaster {
    #[cfg(paddle_ocr)]
    rgb: Arc<image::RgbImage>,
    #[cfg(not(paddle_ocr))]
    rgb: Arc<Vec<u8>>,
    width: u32,
    height: u32,
    png: std::sync::OnceLock<Arc<Vec<u8>>>,
}

/// Width and height from a PNG's signature and leading IHDR chunk, without decoding.
fn png_header_dimensions(png: &[u8]) -> Option<(u32, u32)> {
    const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    let header = png.get(..24)?;
    if &header[..8] != SIGNATURE || &header[12..16] != b"IHDR" {
        return None;
    }
    Some((
        u32::from_be_bytes(header[16..20].try_into().ok()?),
        u32::from_be_bytes(header[20..24].try_into().ok()?),
    ))
}

impl OcrRaster {
    /// Wrap tightly packed RGB8 pixels (`width * height * 3` bytes).
    ///
    /// # Errors
    ///
    /// `XbergError::Validation` when the buffer length does not match the dimensions.
    pub fn from_rgb8(rgb: Vec<u8>, width: u32, height: u32) -> Result<Self> {
        let expected = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|pixels| pixels.checked_mul(3));
        if width == 0 || height == 0 || expected != Some(rgb.len() as u64) {
            return Err(crate::XbergError::validation(format!(
                "RGB8 raster of {} bytes does not match {width}x{height} pixels",
                rgb.len()
            )));
        }
        #[cfg(paddle_ocr)]
        let rgb = image::RgbImage::from_raw(width, height, rgb)
            .ok_or_else(|| crate::XbergError::validation("RGB8 raster does not match its dimensions"))?;

        Ok(Self {
            rgb: Arc::new(rgb),
            width,
            height,
            png: std::sync::OnceLock::new(),
        })
    }

    /// Wrap an RGB8 raster whose PNG form already exists, so no backend ever encodes it again.
    ///
    /// The PNG is trusted to encode exactly these pixels; only its IHDR width and height are
    /// checked (a constant-time header read, no decode). A caller that passes a PNG of different
    /// pixels would have backends read the PNG while the pipeline reads the raster.
    ///
    /// # Errors
    ///
    /// `XbergError::Validation` when the pixel buffer does not match the dimensions, or the PNG
    /// header is missing or declares other dimensions.
    pub fn from_rgb8_with_png(rgb: Vec<u8>, width: u32, height: u32, png: Arc<Vec<u8>>) -> Result<Self> {
        if png_header_dimensions(&png) != Some((width, height)) {
            return Err(crate::XbergError::validation(format!(
                "PNG form of an RGB8 raster does not declare {width}x{height} pixels"
            )));
        }
        let raster = Self::from_rgb8(rgb, width, height)?;
        let _ = raster.png.set(png);
        Ok(raster)
    }

    /// Tightly packed RGB8 pixels.
    pub fn rgb(&self) -> &[u8] {
        &self.rgb
    }

    /// Shares the same pixels with the PaddleOCR worker.
    #[cfg(paddle_ocr)]
    pub(crate) fn shared_rgb_image(&self) -> Arc<image::RgbImage> {
        Arc::clone(&self.rgb)
    }

    /// Raster width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Raster height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Whether the PNG form has been produced yet.
    pub fn is_encoded(&self) -> bool {
        self.png.get().is_some()
    }

    /// Bytes of the PNG form once it exists, else zero.
    pub fn encoded_len(&self) -> usize {
        self.png.get().map_or(0, |png| png.capacity())
    }

    /// The raster as PNG bytes, encoded on first call and shared afterwards.
    ///
    /// # Errors
    ///
    /// `XbergError::Other` when encoding fails or PNG encoding is not compiled in.
    pub fn encoded_png(&self) -> Result<Arc<Vec<u8>>> {
        if let Some(png) = self.png.get() {
            return Ok(Arc::clone(png));
        }
        // A failed encode is not stored, so it cannot poison the raster for later consumers. ~keep
        let png = encode_rgb8_png(self.rgb(), self.width, self.height).map_err(crate::XbergError::Other)?;
        Ok(Arc::clone(self.png.get_or_init(|| png)))
    }

    /// The raster as PNG bytes meant to leave the library (a captured page raster): the default
    /// compression and adaptive filtering, so the result is as small as the PNG the pipeline
    /// encoded eagerly before pages were handed to backends as raw pixels.
    ///
    /// Unlike [`Self::encoded_png`] this is not cached: the fast transient encode stays what a
    /// backend decodes, and the caller owns the output form. The bytes are not charged to any
    /// retained-memory budget; they exist only until the caller moves them into its result.
    ///
    /// # Errors
    ///
    /// `XbergError::Other` when encoding fails or PNG encoding is not compiled in.
    pub fn encoded_png_for_output(&self) -> Result<Arc<Vec<u8>>> {
        encode_rgb8_png_for_output(self.rgb(), self.width, self.height).map_err(crate::XbergError::Other)
    }

    /// [`Self::encoded_png_for_output`] without stalling an async executor.
    ///
    /// # Errors
    ///
    /// As [`Self::encoded_png_for_output`], plus `XbergError::Other` if the blocking task fails.
    pub async fn encoded_png_for_output_async(self: &Arc<Self>) -> Result<Arc<Vec<u8>>> {
        #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if self.rgb().len() >= BLOCKING_ENCODE_MIN_BYTES && tokio::runtime::Handle::try_current().is_ok() {
            let raster = Arc::clone(self);
            return tokio::task::spawn_blocking(move || raster.encoded_png_for_output())
                .await
                .map_err(crate::core::runtime::join_error)?;
        }
        self.encoded_png_for_output()
    }

    /// [`Self::encoded_png`] without stalling an async executor: a raster large enough for the
    /// encode to take noticeable time is encoded on the blocking pool.
    ///
    /// # Errors
    ///
    /// As [`Self::encoded_png`], plus `XbergError::Other` if the blocking task fails.
    pub async fn encoded_png_async(self: &Arc<Self>) -> Result<Arc<Vec<u8>>> {
        if let Some(png) = self.png.get() {
            return Ok(Arc::clone(png));
        }
        #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if self.rgb().len() >= BLOCKING_ENCODE_MIN_BYTES && tokio::runtime::Handle::try_current().is_ok() {
            let raster = Arc::clone(self);
            return tokio::task::spawn_blocking(move || raster.encoded_png())
                .await
                .map_err(crate::core::runtime::join_error)?;
        }
        self.encoded_png()
    }
}

/// Rasters from this size up are PNG-encoded off the async executor.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
const BLOCKING_ENCODE_MIN_BYTES: usize = 256 * 1024;

#[cfg(feature = "image-encode")]
fn encode_rgb8_png(rgb: &[u8], width: u32, height: u32) -> std::result::Result<Arc<Vec<u8>>, String> {
    use image::ImageEncoder;

    let mut png = std::io::Cursor::new(Vec::new());
    // A transient buffer decoded by a backend, so compression ratio does not matter.
    image::codecs::png::PngEncoder::new_with_quality(
        &mut png,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::NoFilter,
    )
    .write_image(rgb, width, height, image::ExtendedColorType::Rgb8)
    .map_err(|error| format!("Failed to encode raster as PNG: {error}"))?;
    Ok(Arc::new(png.into_inner()))
}

#[cfg(feature = "image-encode")]
fn encode_rgb8_png_for_output(rgb: &[u8], width: u32, height: u32) -> std::result::Result<Arc<Vec<u8>>, String> {
    use image::ImageEncoder;

    let mut png = std::io::Cursor::new(Vec::new());
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|error| format!("Failed to encode raster as PNG: {error}"))?;
    Ok(Arc::new(png.into_inner()))
}

#[cfg(not(feature = "image-encode"))]
fn encode_rgb8_png_for_output(_: &[u8], _: u32, _: u32) -> std::result::Result<Arc<Vec<u8>>, String> {
    Err("PNG encoding requires the image-encode feature".to_string())
}

#[cfg(not(feature = "image-encode"))]
fn encode_rgb8_png(_: &[u8], _: u32, _: u32) -> std::result::Result<Arc<Vec<u8>>, String> {
    Err("PNG encoding requires the image-encode feature".to_string())
}

#[cfg(not(target_arch = "wasm32"))]
fn shared_png(data: &Arc<Vec<u8>>) -> Bytes {
    struct Shared(Arc<Vec<u8>>);
    impl AsRef<[u8]> for Shared {
        fn as_ref(&self) -> &[u8] {
            self.0.as_slice()
        }
    }
    Bytes::from_owner(Shared(Arc::clone(data)))
}

/// OCR backend types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize, serde::Serialize)]
#[non_exhaustive]
pub enum OcrBackendType {
    /// Tesseract OCR (native Rust binding)
    #[default]
    Tesseract,
    /// PaddleOCR (Python-based, via FFI)
    PaddleOCR,
    /// Candle-based VLM OCR (TrOCR, PaddleOCR-VL).
    Candle,
    /// Name-selected built-in or third-party OCR backend.
    Custom,
}

/// How a backend's reported page-level confidence must be interpreted.
///
/// Backend confidence scores are not interchangeable. Tesseract's mean word confidence is a
/// classifier score validated to track legibility on a 0-100 scale. Sceptre (EasyOCR-based)
/// reports a length-penalised `custom_mean` that is rescaled into the same 0-100 range but is
/// *not* comparable — its ordering can be inverted relative to legibility (a dense prose page
/// can score lower than a nearly-blank one). A page-rejection gate calibrated on Tesseract's
/// scale was once applied unconditionally to sceptre's output and rejected every page of a
/// 16-page document, emptying it. This descriptor exists so gating code can ask a backend what
/// its number means instead of assuming.
// `Default` is `Uncalibrated`, matching `OcrCapabilities::default`'s `confidence_semantics`
// exactly. It reinforces that invariant rather than competing with it: the one value it is
// never safe to fall back to is `Legibility`, which would let an undeclared backend inherit
// Tesseract's gate threshold. `serde` and `Default` are required because the `Legibility`
// variant carries a payload. The payload is NOT what forces the JSON marshalling, though: the
// generated bridge marshals every trait method's return value that way, which is why the
// unit-only `PageOrientationHandling` below needs exactly the same derives. ~keep
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Deserialize, serde::Serialize)]
pub enum ConfidenceSemantics {
    /// Validated to track legibility on a known scale — usable as an absolute quality gate.
    Legibility {
        /// The upper bound of the reported confidence scale (e.g. `100.0` for Tesseract).
        scale_max: f64,
    },
    /// A number is reported, but it is not validated to correlate with legibility.
    /// Never gate on it.
    #[default]
    Uncalibrated,
    /// No page-level confidence is reported at all.
    None,
}

/// How a backend copes with a page raster whose text is not upright.
///
/// Rotated-page handling is a backend capability, not a universal guarantee. An A/B run this
/// session against `/Rotate 270` scanned pages showed the three handled cases genuinely differ:
/// a `SelfCorrecting` backend reconstructs correct reading order on a sideways raster outright;
/// a `RecognisesRotatedText` backend recognises rotated text correctly but leaves its block list
/// in raw raster `(y, x)` order, so the caller or backend must reorder; `RequiresUpright`
/// backends (including Tesseract, PaddleOCR, and sceptre) need the page rendered upright first,
/// because a sideways raster produces garbled output or silent garbage rather than an error.
///
/// # Only one variant is discriminated (#657)
///
/// Read this before "simplifying" the type. There is exactly one decision point in the
/// codebase that inspects this value: `upright_raster_for_backend`
/// (`crate::extractors::pdf::ocr`), which tests `orientation_handling != RequiresUpright` and
/// otherwise does nothing. Every other mention forwards the value to that test. So, *to that
/// codepath*, `SelfCorrecting` and `RecognisesRotatedText` are behaviourally identical — the
/// enum is a boolean at the point of use, and the three variants describe measured backend
/// behaviour rather than three dispatch paths.
///
/// `RecognisesRotatedText`'s actual remedy is not this enum. The block-order fix is the
/// `backend_options["page_rotation_degrees"]` hint, which the PDF OCR routes give **every
/// backend that is not built in**, together with `source_dpi` and `page_number` when they know
/// them. A backend declaring `RecognisesRotatedText` must read that hint and reorder its blocks
/// internally; declaring `RecognisesRotatedText` changes nothing on its own.
/// (`PaddleOcrBackend` previously used this pattern, but now declares `RequiresUpright` so the
/// PDF OCR pipeline pre-rotates `/Rotate`d pages upright before recognition.)
///
/// # PDF-route-only
///
/// Only the PDF OCR routes read `OcrCapabilities::page_orientation_handling` (the `--force-ocr`
/// route via `extract_with_ocr` and the scanned-pages route via `extract_mixed_ocr_native`).
/// The raw-image route (`crate::extractors::image`) never calls it: there is no `/Rotate` to
/// consult, and orientation there is handled by the PP-LCNet document-orientation classifier
/// (`crate::doc_orientation`) gated on `OcrConfig::auto_rotate`.
///
/// # Cost of the default
///
/// The trait default is `RequiresUpright` (deliberately the least capable option, see
/// [`OcrCapabilities::page_orientation_handling`]). A backend that does not declare therefore pays,
/// on every page with `/Rotate != 0`, a re-encode plus rotation of the raster in
/// `upright_raster_for_backend` and a bounding-box round-trip back through
/// `undo_upright_raster_correction`. That is the safe direction to be wrong in, but it is not
/// free, and for a backend that never got measured it is not known to be necessary either.
// `Default` and `serde` are required by the generated FFI bridge, which marshals the return value
// of EVERY `OcrBackend` trait method through JSON -- see `XbergOcrBackendBridge` in
// `crates/xberg-ffi/src/lib.rs`, where `page_orientation_handling` does
// `serde_json::from_str::<PageOrientationHandling>(&json)` and falls back to `Default::default()`
// on an uninitialised vtable slot, a failing host callback, or a null result. Whether a variant
// carries a payload makes no difference to that. `RequiresUpright` is the default so it matches
// `OcrCapabilities::default`'s `page_orientation_handling` exactly. ~keep
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize, serde::Serialize)]
pub enum PageOrientationHandling {
    /// Reconstructs reading order regardless of page rotation — safe to hand a
    /// raster in any orientation.
    SelfCorrecting,
    /// Recognises rotated text correctly but emits blocks in raw raster order,
    /// so the caller must reorder.
    RecognisesRotatedText,
    /// Requires an upright raster; rotated text produces garbage.
    #[default]
    RequiresUpright,
}

/// What an [`OcrBackend`] can do beyond plain text recognition, returned by
/// [`OcrBackend::capabilities`].
///
/// Every field defaults to the least capable and least trusting value: a backend that declares
/// nothing is treated as one that detects no tables, has no document-level path, emits plain
/// text, reports an [`ConfidenceSemantics::Uncalibrated`] confidence and needs an upright raster
/// ([`PageOrientationHandling::RequiresUpright`]).
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct OcrCapabilities {
    /// The backend detects and extracts tables.
    pub table_detection: bool,
    /// The backend has an optimized document-level path ([`OcrBackend::process_document`]).
    ///
    /// PDF extraction uses it only when both effective page margins are zero; nonzero margins
    /// require per-page image processing so geometry can be filtered correctly.
    pub document_processing: bool,
    /// The backend emits structured markdown (tables, headings, lists) in one pass, so downstream
    /// layout reconstruction is skipped. Classical OCR backends return plain text per detected
    /// region; end-to-end VLM backends (PaddleOCR-VL, GOT-OCR 2.0) set this.
    pub emits_structured_markdown: bool,
    /// How the backend's page-level confidence must be interpreted. The default is deliberately
    /// not [`ConfidenceSemantics::Legibility`]: a backend that reports *some* number is not
    /// thereby safe to gate on, and a threshold calibrated for one backend's scale must not be
    /// inherited silently. Override only after validating that the number tracks legibility.
    pub confidence_semantics: ConfidenceSemantics,
    /// How the backend copes with a page raster whose text is not upright. The default is
    /// deliberately the least capable option; override only after validating the backend on a
    /// rotated page. See [`PageOrientationHandling`].
    pub page_orientation_handling: PageOrientationHandling,
    /// The backend levels a skewed raster itself when `backend_options.deskew` or the
    /// preprocessing `deskew` setting asks for it, so its boxes are in the leveled frame. PDF
    /// input refuses such a request, because the boxes could not be mapped back to the page.
    pub deskews_raster: bool,
    /// Extraction applies the built-in Tesseract's page profile to this backend: it chooses the
    /// page segmentation mode in `tesseract_config` when the caller set none, and takes the
    /// recovery reads chosen for Tesseract.
    pub stock_tesseract_profile: bool,
}

/// One page read by an OCR backend, with its read receipt typed, returned by
/// [`OcrBackend::process_page`].
///
/// The receipt is what a backend published in `document.metadata.additional`: the size of the raster
/// the document's geometry counts pixels of, and the page segmentation mode it read with. A value the
/// backend left out, or wrote with another type or out of range, is `None`.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct OcrPageRead {
    /// The document the backend returned, unchanged.
    pub document: ExtractedDocument,
    /// Width and height of the raster that was read, when both were published.
    pub processed_size: Option<(u32, u32)>,
    /// The page segmentation mode.
    pub psm: Option<i32>,
}

impl From<ExtractedDocument> for OcrPageRead {
    fn from(document: ExtractedDocument) -> Self {
        let receipt = OcrReadReceipt::from_metadata(&document.metadata);
        Self {
            processed_size: receipt.processed_size,
            psm: receipt.psm,
            document,
        }
    }
}

/// Trait for OCR backend plugins.
///
/// Implement this trait to add custom OCR capabilities. OCR backends can be:
/// - Native Rust implementations (like Tesseract)
/// - FFI bridges to external libraries (like PaddleOCR)
/// - Cloud-based OCR services (Google Vision, AWS Textract, etc.)
///
/// # Thread Safety
///
/// OCR backends must be thread-safe (`Send + Sync`) to support concurrent processing.
///
/// # Example
///
/// ```rust
/// use xberg::plugins::{Plugin, OcrBackend, OcrBackendType};
/// use xberg::{Result, OcrConfig};
/// use async_trait::async_trait;
/// use std::borrow::Cow;
/// use std::path::Path;
/// use xberg::types::{ExtractedDocument, Metadata};
///
/// struct CustomOcrBackend;
///
/// impl Plugin for CustomOcrBackend {
///     fn name(&self) -> &str { "custom-ocr" }
///     fn version(&self) -> String { "1.0.0".to_string() }
///     fn initialize(&self) -> Result<()> { Ok(()) }
///     fn shutdown(&self) -> Result<()> { Ok(()) }
/// }
///
/// #[async_trait]
/// impl OcrBackend for CustomOcrBackend {
///     async fn process_image(&self, image_bytes: &[u8], config: &OcrConfig) -> Result<ExtractedDocument> {
///         // Implement OCR logic here
///         let mut document = ExtractedDocument::default();
///         document.content = "Extracted text".to_string();
///         document.mime_type = Cow::Borrowed("text/plain");
///         Ok(document)
///     }
///
///     async fn process_image_file(&self, path: &Path, config: &OcrConfig) -> Result<ExtractedDocument> {
///         let bytes = std::fs::read(path)?;
///         self.process_image(&bytes, config).await
///     }
///
///     fn supports_language(&self, lang: &str) -> bool {
///         matches!(lang, "eng" | "deu" | "fra")
///     }
///
///     fn backend_type(&self) -> OcrBackendType {
///         OcrBackendType::Custom
///     }
/// }
/// ```
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait OcrBackend: Plugin {
    /// Process an image and extract text via OCR.
    ///
    /// # Arguments
    ///
    /// * `image_bytes` - Raw image data (JPEG, PNG, TIFF, etc.)
    /// * `config` - OCR configuration (language, PSM mode, etc.)
    ///
    /// # Returns
    ///
    /// An `ExtractedDocument` containing the extracted text and metadata.
    ///
    /// ~keep Image and PDF page OCR also accept an explicit `document` contribution:
    /// a flat, ordered list of `Title`, `Heading` (levels 1–6), `Paragraph`,
    /// `Code`, `Formula`, `Footnote`, `Comment`, `Citation` and HTML `RawBlock`
    /// nodes. Keep `content` as the page transcript: the existing quality and
    /// whole-page replacement decisions still use it. Literal markup in ordinary
    /// paragraph text is not promoted to raw HTML.
    /// HTML raw blocks are emitted verbatim: supply trusted markup, not an
    /// ordinary OCR transcript relabeled as HTML.
    /// Unsupported nested/container, table-grid and image nodes fail with
    /// `Validation`, rather than flattening.
    /// For string-only output leave `document` unset; a nonempty transcript with
    /// an empty explicit structure is invalid, not a request to flatten it.
    ///
    /// Node annotation ranges must be UTF-8 byte boundaries; relationship indices
    /// must reference nodes in this contribution. Optional boxes are top-left OCR
    /// raster coordinates (the processed dimensions in backend metadata, when
    /// supplied); absent boxes/confidence are not fabricated. PDF owners convert
    /// the boxes to their page coordinate frame. The image extractor retains its
    /// own source format and source-image reference, not `document.source_format`.
    /// Node IDs, node types and result counts are derived by the host extractor.
    ///
    /// Structured contributions do not accept backend table/image/URI inventories,
    /// document-level annotations, pre-rendered output or derived enrichment/page
    /// fields. Leave those fields unset; they fail explicitly instead of being
    /// discarded. Inline node annotations, `metadata`, `processing_warnings`,
    /// `ocr_elements`, `formulas` and `llm_usage` remain subject to their existing
    /// extractor aggregation/selection policies. A selected whole-page contribution
    /// replaces superseded native flow, not retained native asset inventories.
    /// Security limits bound serialized payload size, recursive metadata nesting and
    /// node/annotation/reference work. These checks apply only when `document` is present; string-only results
    /// and built-in private hOCR results retain their existing contract.
    ///
    /// # Errors
    ///
    /// - `XbergError::Ocr` - OCR processing failed
    /// - `XbergError::Validation` - Invalid image format or configuration
    /// - `XbergError::Io` - I/O errors (these always bubble up)
    ///
    /// # Reading `backend_options`
    ///
    /// Backends that support runtime tuning can read `config.backend_options` and
    /// deserialize only the keys they care about. A custom backend receives the object
    /// unchanged and should ignore keys it does not know; built-in backends reject them.
    ///
    /// ```rust
    /// # use xberg::plugins::{Plugin, OcrBackend};
    /// # use xberg::{Result, OcrConfig};
    /// # use async_trait::async_trait;
    /// # use std::borrow::Cow;
    /// # use std::path::Path;
    /// # use xberg::types::{ExtractedDocument, Metadata};
    /// # struct MyOcr;
    /// # impl Plugin for MyOcr {
    /// #     fn name(&self) -> &str { "my-ocr" }
    /// #     fn version(&self) -> String { "1.0.0".to_string() }
    /// #     fn initialize(&self) -> Result<()> { Ok(()) }
    /// #     fn shutdown(&self) -> Result<()> { Ok(()) }
    /// # }
    /// # use xberg::plugins::OcrBackendType;
    /// # #[async_trait]
    /// # impl OcrBackend for MyOcr {
    /// #     fn supports_language(&self, _: &str) -> bool { true }
    /// #     fn backend_type(&self) -> OcrBackendType { OcrBackendType::Custom }
    /// #     async fn process_image_file(&self, _: &Path, _: &OcrConfig) -> Result<ExtractedDocument> {
    /// #         Ok(ExtractedDocument::default())
    /// #     }
    /// async fn process_image(&self, image_bytes: &[u8], config: &OcrConfig) -> Result<ExtractedDocument> {
    ///     // Read backend-specific options; unknown keys are silently ignored.
    ///     let fast_mode = config.backend_options
    ///         .as_ref()
    ///         .and_then(|v| v.get("mode"))
    ///         .and_then(|v| v.as_str())
    ///         .map(|s| s == "fast")
    ///         .unwrap_or(false);
    ///
    ///     if image_bytes.is_empty() {
    ///         return Err(xberg::XbergError::Validation {
    ///             message: "Empty image data".to_string(),
    ///             source: None,
    ///         });
    ///     }
    ///
    ///     let text = if fast_mode {
    ///         "Fast OCR result".to_string()
    ///     } else {
    ///         format!("Extracted text in language: {:?}", config.language)
    ///     };
    ///
    ///     let mut document = ExtractedDocument::default();
    ///     document.content = text;
    ///     document.mime_type = Cow::Borrowed("text/plain");
    ///     Ok(document)
    /// }
    /// # }
    /// ```
    async fn process_image(&self, image_bytes: &[u8], config: &OcrConfig) -> Result<ExtractedDocument>;

    /// Process an owned image buffer and extract text via OCR.
    ///
    /// The default implementation delegates to [`Self::process_image`]. Backends
    /// that hand work to an owned blocking task can override this method to avoid
    /// copying the image buffer.
    ///
    /// Excluded from the polyglot binding surface: it is an owned-buffer perf
    /// override whose `Bytes` parameter has no binding representation, and
    /// foreign backends satisfy the trait through [`Self::process_image`] via this
    /// default delegation.
    #[cfg_attr(alef, alef(skip))]
    async fn process_image_owned(&self, image_bytes: Bytes, config: &OcrConfig) -> Result<ExtractedDocument> {
        self.process_image(&image_bytes[..], config).await
    }

    /// Process an uncompressed RGB8 page raster.
    ///
    /// Built-in backends override this to read the pixels directly, skipping the PNG encode and
    /// decode of every page. The default encodes the raster once through
    /// [`OcrRaster::encoded_png`] (shared with any later retry) and delegates to
    /// [`Self::process_image_owned`], so plugin backends keep receiving encoded bytes and need no
    /// change.
    ///
    /// Excluded from the polyglot binding surface, like [`Self::process_image_owned`].
    #[cfg_attr(alef, alef(skip))]
    async fn process_rgb_pixels(&self, raster: Arc<OcrRaster>, config: &OcrConfig) -> Result<ExtractedDocument> {
        let png = raster.encoded_png_async().await?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.process_image_owned(shared_png(&png), config).await
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.process_image(png.as_slice(), config).await
        }
    }

    /// Read one page image and return the document with its read receipt typed.
    ///
    /// The default calls [`Self::process_image_owned`] and takes the receipt from the document's
    /// metadata. A backend publishes its receipt there: extraction reads it from the metadata and
    /// does not call this method, so overriding it changes only what a direct caller receives.
    ///
    /// Excluded from the polyglot binding surface, like [`Self::process_image_owned`].
    #[cfg_attr(alef, alef(skip))]
    async fn process_page(&self, image_bytes: Bytes, config: &OcrConfig) -> Result<OcrPageRead> {
        self.process_image_owned(image_bytes, config)
            .await
            .map(OcrPageRead::from)
    }

    /// Process a file and extract text via OCR.
    ///
    /// Default implementation reads the file and calls `process_image`.
    /// Override for custom file handling or optimizations.
    ///
    /// # Arguments
    ///
    /// * `path` - Path to the image file
    /// * `config` - OCR configuration
    ///
    /// # Errors
    ///
    /// Same as `process_image`, plus file I/O errors.
    async fn process_image_file(&self, path: &Path, config: &OcrConfig) -> Result<ExtractedDocument> {
        #[cfg(feature = "tokio-runtime")]
        {
            use crate::core::io;
            let bytes = io::read_file_async(path).await?;
            self.process_image(&bytes, config).await
        }
        #[cfg(not(feature = "tokio-runtime"))]
        {
            let _ = (path, config);
            Err(XbergError::Other(
                "File-based OCR processing requires the tokio-runtime feature".to_string(),
            ))
        }
    }

    /// Check if this backend supports a given language code.
    ///
    /// # Arguments
    ///
    /// * `lang` - ISO 639-2/3 language code (e.g., "eng", "deu", "fra")
    ///
    /// # Returns
    ///
    /// `true` if the language is supported, `false` otherwise.
    ///
    /// # Example
    ///
    /// ```rust
    /// # use xberg::plugins::{Plugin, OcrBackend};
    /// # use xberg::Result;
    /// # use async_trait::async_trait;
    /// # use std::path::Path;
    /// # struct MyOcr { languages: Vec<String> }
    /// # impl Plugin for MyOcr {
    /// #     fn name(&self) -> &str { "my-ocr" }
    /// #     fn version(&self) -> String { "1.0.0".to_string() }
    /// #     fn initialize(&self) -> Result<()> { Ok(()) }
    /// #     fn shutdown(&self) -> Result<()> { Ok(()) }
    /// # }
    /// # use xberg::plugins::OcrBackendType;
    /// # use xberg::{ExtractedDocument, OcrConfig};
    /// # #[async_trait]
    /// # impl OcrBackend for MyOcr {
    /// #     fn backend_type(&self) -> OcrBackendType { OcrBackendType::Custom }
    /// #     async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
    /// #         Ok(ExtractedDocument::default())
    /// #     }
    /// #     async fn process_image_file(&self, _: &Path, _: &OcrConfig) -> Result<ExtractedDocument> {
    /// #         Ok(ExtractedDocument::default())
    /// #     }
    /// fn supports_language(&self, lang: &str) -> bool {
    ///     self.languages.contains(&lang.to_string())
    /// }
    /// # }
    /// ```
    fn supports_language(&self, lang: &str) -> bool;

    /// Get the backend type identifier.
    ///
    /// # Returns
    ///
    /// The backend type enum value.
    ///
    /// # Example
    ///
    /// ```rust
    /// # use xberg::plugins::{Plugin, OcrBackend, OcrBackendType};
    /// # use xberg::Result;
    /// # use async_trait::async_trait;
    /// # use std::path::Path;
    /// # struct TesseractBackend;
    /// # impl Plugin for TesseractBackend {
    /// #     fn name(&self) -> &str { "tesseract" }
    /// #     fn version(&self) -> String { "1.0.0".to_string() }
    /// #     fn initialize(&self) -> Result<()> { Ok(()) }
    /// #     fn shutdown(&self) -> Result<()> { Ok(()) }
    /// # }
    /// # use xberg::{ExtractedDocument, OcrConfig};
    /// # #[async_trait]
    /// # impl OcrBackend for TesseractBackend {
    /// #     fn supports_language(&self, _: &str) -> bool { true }
    /// #     async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
    /// #         Ok(ExtractedDocument::default())
    /// #     }
    /// #     async fn process_image_file(&self, _: &Path, _: &OcrConfig) -> Result<ExtractedDocument> {
    /// #         Ok(ExtractedDocument::default())
    /// #     }
    /// fn backend_type(&self) -> OcrBackendType {
    ///     OcrBackendType::Tesseract
    /// }
    /// # }
    /// ```
    fn backend_type(&self) -> OcrBackendType;

    /// Optional: Get a list of all supported languages.
    ///
    /// Defaults to empty list. Override to provide comprehensive language support info.
    fn supported_languages(&self) -> Vec<String> {
        vec![]
    }

    /// Optional: languages usable under `config`, defaulting to ignoring it. GH#1857. ~keep
    fn supported_languages_for(&self, config: &OcrConfig) -> Vec<String> {
        let _ = config;
        self.supported_languages()
    }

    /// Optional: whether `language` is supported under `config`. GH#1857.
    fn supports_language_for(&self, config: &OcrConfig, language: &str) -> bool {
        let _ = config;
        self.supports_language(language)
    }

    /// Declare what this backend can do beyond plain text recognition.
    ///
    /// Defaults to [`OcrCapabilities::default`], the least capable and least trusting answer for
    /// every field. Override it to set only the fields that differ, for example
    /// `OcrCapabilities { table_detection: true, ..Default::default() }`.
    ///
    /// The default reads the per-capability hooks below, which are how a backend written in
    /// another language declares its capabilities: the generated bridges bind those method
    /// names and inherit this default. Rust backends override this method instead, and Rust
    /// callers read it: the hooks of a built-in backend return the defaults.
    ///
    /// Excluded from the polyglot binding surface: a generated host interface would require it, so
    /// every existing plugin would stop compiling.
    #[cfg_attr(alef, alef(skip))]
    fn capabilities(&self) -> OcrCapabilities {
        OcrCapabilities {
            table_detection: self.supports_table_detection(),
            document_processing: self.supports_document_processing(),
            emits_structured_markdown: self.emits_structured_markdown(),
            confidence_semantics: self.confidence_semantics(),
            page_orientation_handling: self.page_orientation_handling(),
            ..OcrCapabilities::default()
        }
    }

    /// The host-language hook for [`OcrCapabilities::table_detection`]: a backend written in another
    /// language declares it here. Rust backends override [`OcrBackend::capabilities`] instead.
    fn supports_table_detection(&self) -> bool {
        OcrCapabilities::default().table_detection
    }

    /// The host-language hook for [`OcrCapabilities::document_processing`]: a backend written in another
    /// language declares it here. Rust backends override [`OcrBackend::capabilities`] instead.
    fn supports_document_processing(&self) -> bool {
        OcrCapabilities::default().document_processing
    }

    /// The host-language hook for [`OcrCapabilities::emits_structured_markdown`]: a backend written in another
    /// language declares it here. Rust backends override [`OcrBackend::capabilities`] instead.
    fn emits_structured_markdown(&self) -> bool {
        OcrCapabilities::default().emits_structured_markdown
    }

    /// The host-language hook for [`OcrCapabilities::confidence_semantics`]: a backend written in another
    /// language declares it here. Rust backends override [`OcrBackend::capabilities`] instead.
    fn confidence_semantics(&self) -> ConfidenceSemantics {
        OcrCapabilities::default().confidence_semantics
    }

    /// The host-language hook for [`OcrCapabilities::page_orientation_handling`]: a backend written in another
    /// language declares it here. Rust backends override [`OcrBackend::capabilities`] instead.
    fn page_orientation_handling(&self) -> PageOrientationHandling {
        OcrCapabilities::default().page_orientation_handling
    }

    /// Process a document file directly via OCR.
    ///
    /// Only called if `supports_document_processing` returns `true`.
    ///
    /// # Arguments
    ///
    /// * `path` - Path to the document file (e.g. .pdf)
    /// * `config` - OCR configuration
    async fn process_document(&self, _path: &Path, _config: &OcrConfig) -> Result<ExtractedDocument> {
        Err(crate::XbergError::Other(
            "Document-level OCR processing not supported by this backend".to_string(),
        ))
    }

    /// Optional: Probe whether this backend will actually execute on this host
    /// with the given configuration.
    ///
    /// Used by `doctor` diagnostics. Implementations must not download models
    /// or make billable API calls; anything not yet local is reported as
    /// `ProbeStatus::Skip`. Defaults to `Skip` so custom backends need no
    /// changes; implement it to give users real environment diagnostics.
    ///
    /// Excluded from the polyglot binding surface: doctor results are produced
    /// by the generated `doctor()` function, not per-backend calls.
    #[cfg_attr(alef, alef(skip))]
    fn probe(&self, _config: &OcrConfig) -> crate::doctor::DoctorCheck {
        crate::doctor::DoctorCheck::skip(self.name(), "no probe implemented for this backend")
    }
}

/// Register an OCR backend with the global registry.
///
/// The OCR backend will be registered with its name from the `name()` method
/// and can be used for OCR processing via the extraction pipeline.
///
/// # Arguments
///
/// * `backend` - The OCR backend implementation wrapped in Arc
///
/// # Returns
///
/// - `Ok(())` if registration succeeded
/// - `Err(...)` if the name is taken, or validation or initialization failed
///
/// # Errors
///
/// - `XbergError::Validation` - Invalid backend name (empty or contains whitespace)
/// - `XbergError::Plugin` - A backend with that name is already registered
/// - Any error from the backend's `initialize()` method
///
/// # Example
///
/// ```rust
/// use xberg::plugins::{Plugin, OcrBackend, register_ocr_backend, OcrBackendType};
/// use xberg::{Result, OcrConfig};
/// use xberg::types::{ExtractedDocument, Metadata};
/// use async_trait::async_trait;
/// use std::borrow::Cow;
/// use std::sync::Arc;
/// use std::path::Path;
///
/// struct CustomOcr;
///
/// impl Plugin for CustomOcr {
///     fn name(&self) -> &str { "custom-ocr" }
///     fn version(&self) -> String { "1.0.0".to_string() }
///     fn initialize(&self) -> Result<()> { Ok(()) }
///     fn shutdown(&self) -> Result<()> { Ok(()) }
/// }
///
/// #[async_trait]
/// impl OcrBackend for CustomOcr {
///     async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
///         let mut document = ExtractedDocument::default();
///         document.content = "text".to_string();
///         document.mime_type = Cow::Borrowed("text/plain");
///         Ok(document)
///     }
///     fn supports_language(&self, _: &str) -> bool { true }
///     fn backend_type(&self) -> OcrBackendType { OcrBackendType::Custom }
/// }
///
/// # tokio_test::block_on(async {
/// let backend = Arc::new(CustomOcr);
/// register_ocr_backend(backend)?;
/// # Ok::<(), xberg::XbergError>(())
/// # });
/// ```
#[cfg_attr(alef, alef(skip))]
pub fn register_ocr_backend(backend: Arc<dyn OcrBackend>) -> crate::Result<()> {
    use crate::plugins::registry::{get_ocr_backend_registry, register_unlocked};

    register_unlocked(&get_ocr_backend_registry(), backend)
}

/// Register an OCR backend, replacing and shutting down any backend of the same name.
///
/// [`register_ocr_backend`] rejects a name in use. Use this function to swap a backend, for
/// example to override a built-in one such as `"tesseract"`, and release the old one's resources.
///
/// The new backend is validated and initialized first; if that fails, the previous backend stays
/// registered. If the displaced backend's `shutdown()` fails, the new backend is already
/// registered and the error is returned.
///
/// # Returns
///
/// `Ok(true)` when a backend was replaced, `Ok(false)` when the name was not registered.
///
/// # Errors
///
/// - `XbergError::Validation` - Invalid backend name (empty or contains whitespace)
/// - Any error from the new backend's `initialize()` or the displaced backend's `shutdown()`
#[cfg_attr(alef, alef(skip))]
pub fn replace_ocr_backend(backend: Arc<dyn OcrBackend>) -> crate::Result<bool> {
    use crate::plugins::registry::{get_ocr_backend_registry, replace_unlocked};

    replace_unlocked(&get_ocr_backend_registry(), backend)
}

/// Unregister an OCR backend by name.
///
/// Removes the OCR backend from the global registry and calls its `shutdown()` method.
///
/// # Arguments
///
/// * `name` - Name of the OCR backend to unregister
///
/// # Returns
///
/// - `Ok(())` if the backend was unregistered or didn't exist
/// - `Err(...)` if the shutdown method failed
///
/// # Example
///
/// ```rust
/// use xberg::plugins::unregister_ocr_backend;
///
/// # tokio_test::block_on(async {
/// unregister_ocr_backend("custom-ocr")?;
/// # Ok::<(), xberg::XbergError>(())
/// # });
/// ```
#[cfg_attr(alef, alef(skip))]
pub fn unregister_ocr_backend(name: &str) -> crate::Result<()> {
    use crate::plugins::registry::{get_ocr_backend_registry, unregister_unlocked};

    unregister_unlocked(&get_ocr_backend_registry(), name)
}

/// List all registered OCR backends.
///
/// Returns the names of all OCR backends currently registered in the global registry.
///
/// # Returns
///
/// A vector of OCR backend names.
///
/// # Example
///
/// ```rust
/// use xberg::plugins::list_ocr_backends;
///
/// # tokio_test::block_on(async {
/// let backends = list_ocr_backends()?;
/// for name in backends {
///     println!("Registered OCR backend: {}", name);
/// }
/// # Ok::<(), xberg::XbergError>(())
/// # });
/// ```
pub fn list_ocr_backends() -> crate::Result<Vec<String>> {
    use crate::plugins::registry::get_ocr_backend_registry;

    let registry = get_ocr_backend_registry();
    let registry = registry.read();

    Ok(registry.list())
}

/// A registered OCR backend's declared name and language capabilities.
///
/// Returned by [`list_ocr_backend_capabilities`]. See that function's documentation for the
/// determinism guarantees and the important caveat about what an empty `supported_languages`
/// means.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct OcrBackendCapabilities {
    /// The backend's registered name, as returned by [`list_ocr_backends`].
    pub name: String,
    /// The languages this backend declares support for, via
    /// [`OcrBackend::supported_languages`].
    ///
    /// An empty list means the backend does not enumerate its languages — it is *not* a
    /// statement that the backend supports no languages. [`OcrBackend::supported_languages`]
    /// is a defaulted trait method that returns `vec![]`, and not every backend overrides it:
    /// the VLM backend (`llm::vlm_ocr::VlmOcrBackend`) accepts every language via
    /// `supports_language` while inheriting the empty default here. Use
    /// [`ocr_backend_supports_language`] to decide whether one specific language is usable —
    /// never infer "unsupported" from an empty list.
    ///
    /// The order of this list is preserved exactly as the backend reported it and is *not*
    /// re-sorted. Tesseract's order comes from enumerating installed tessdata files; PaddleOCR's
    /// comes from its own `SUPPORTED_LANGUAGES` constant. Re-sorting would disagree with the
    /// precedence each backend's own `supports_language` implementation uses internally.
    ///
    /// This is the no-override answer ([`list_ocr_backend_capabilities`]). Use
    /// [`list_ocr_backend_capabilities_for`] when the caller sets `OcrConfig.tessdata_path`: for
    /// Tesseract the language list is a property of the resolved tessdata directory, and the
    /// no-override chain can name a different directory than the one a job using that config
    /// will load from. See GH#1857.
    pub supported_languages: Vec<String>,
}

/// List every registered OCR backend's name alongside its declared supported languages.
///
/// This is the capability-enumeration counterpart to [`list_ocr_backends`]: where that function
/// exposes only backend names, this exposes each backend's `supported_languages()` too, so a
/// consumer (for example, a job-acceptance gate) does not need to hardcode a second list of
/// backend languages.
///
/// # Determinism
///
/// The returned vector is sorted by `name`, regardless of registration order or the order
/// reported by the underlying registry. `supported_languages` within each entry is **not**
/// sorted — see [`OcrBackendCapabilities::supported_languages`] for why.
///
/// # Cost
///
/// Calling this is not free for every backend. In particular, `TesseractBackend`'s
/// `supported_languages()` allocates a Tesseract API and initializes it against the same
/// tessdata directory a real OCR job resolves (`resolve_tessdata_path`), the first time it
/// is called, to enumerate installed tessdata languages; subsequent calls are served from a
/// cache.
///
/// # Errors
///
/// Returns an error only if the registry lock cannot be acquired in the current environment.
///
/// # Example
///
/// ```rust
/// use xberg::plugins::list_ocr_backend_capabilities;
///
/// # tokio_test::block_on(async {
/// for capability in list_ocr_backend_capabilities()? {
///     println!("{}: {:?}", capability.name, capability.supported_languages);
/// }
/// # Ok::<(), xberg::XbergError>(())
/// # });
/// ```
pub fn list_ocr_backend_capabilities() -> crate::Result<Vec<OcrBackendCapabilities>> {
    list_ocr_backend_capabilities_for(&OcrConfig::default())
}

/// [`list_ocr_backend_capabilities`], reporting each backend's languages under `config`.
///
/// Tesseract's language list is a property of the tessdata directory it resolves, and
/// `config.tessdata_path` is the first entry of that search chain. The config-less form always
/// answers for the no-override chain, which can be a different directory than the one a job using
/// `config` will load from. Use this form when `config.tessdata_path` is set. See GH#1857.
pub fn list_ocr_backend_capabilities_for(config: &OcrConfig) -> crate::Result<Vec<OcrBackendCapabilities>> {
    use crate::plugins::registry::get_ocr_backend_registry;

    let registry = get_ocr_backend_registry();
    let registry = registry.read();

    Ok(capabilities_from_snapshot(registry.registered_snapshot(), config))
}

/// Pure mapping from a registry snapshot to sorted capability records.
///
/// Split out from [`list_ocr_backend_capabilities`] so tests can exercise the mapping and the
/// sort-by-name contract with local mock backends, without mutating the process-global OCR
/// registry (which other test modules also read and write concurrently).
fn capabilities_from_snapshot(
    registered: Vec<(String, Arc<dyn OcrBackend>)>,
    config: &OcrConfig,
) -> Vec<OcrBackendCapabilities> {
    let mut capabilities: Vec<OcrBackendCapabilities> = registered
        .into_iter()
        .map(|(name, backend)| OcrBackendCapabilities {
            name,
            supported_languages: backend.supported_languages_for(config),
        })
        .collect();
    capabilities.sort_unstable_by(|left, right| left.name.cmp(&right.name));
    capabilities
}

/// Check whether a specific registered OCR backend supports a language.
///
/// Delegates to the named backend's own [`OcrBackend::supports_language`], which is the correct
/// per-language decision — do not infer support (or its absence) from whether
/// [`list_ocr_backend_capabilities`] reports an empty `supported_languages` list for that
/// backend, since an empty list can mean "does not enumerate" rather than "supports nothing"
/// (see [`OcrBackendCapabilities::supported_languages`]).
///
/// # Arguments
///
/// * `backend` - Name of a registered OCR backend, as returned by [`list_ocr_backends`]. Lookup
///   is case-insensitive and resolves the same `paddleocr` alias as backend dispatch.
/// * `language` - Language code to check (e.g. `"eng"`, `"deu"`).
///
/// # Errors
///
/// Returns an error if no backend with that name (or alias) is registered.
///
/// # Example
///
/// ```rust
/// use xberg::plugins::ocr_backend_supports_language;
///
/// # tokio_test::block_on(async {
/// let supported = ocr_backend_supports_language("tesseract", "eng")?;
/// # Ok::<(), xberg::XbergError>(())
/// # });
/// ```
pub fn ocr_backend_supports_language(backend: &str, language: &str) -> crate::Result<bool> {
    ocr_backend_supports_language_for(backend, language, &OcrConfig::default())
}

/// [`ocr_backend_supports_language`], answering under `config`.
///
/// Use this, not the config-less form, when the caller sets `OcrConfig.tessdata_path`: the
/// config-less form checks the no-override search chain and can deny a language the job would
/// load without trouble. See GH#1857.
pub fn ocr_backend_supports_language_for(backend: &str, language: &str, config: &OcrConfig) -> crate::Result<bool> {
    use crate::plugins::registry::get_ocr_backend_registry;

    let registry = get_ocr_backend_registry();
    let registry = registry.read();
    let instance = registry.resolve(backend).map(std::sync::Arc::clone);
    let registered = registry.list();
    drop(registry);

    instance
        .map(|instance| instance.supports_language_for(config, language))
        .ok_or_else(|| crate::XbergError::Plugin {
            message: format!(
                "OCR backend '{backend}' not registered. Available backends: {:?}",
                registered
            ),
            plugin_name: backend.to_string(),
        })
}

/// Clear all OCR backends from the global registry.
///
/// Removes all OCR backends and calls their `shutdown()` methods.
///
/// # Returns
///
/// - `Ok(())` if all backends were cleared successfully
/// - `Err(...)` if any shutdown method failed
///
/// # Example
///
/// ```rust
/// use xberg::plugins::clear_ocr_backends;
///
/// # tokio_test::block_on(async {
/// clear_ocr_backends()?;
/// # Ok::<(), xberg::XbergError>(())
/// # });
/// ```
pub fn clear_ocr_backends() -> crate::Result<()> {
    use crate::plugins::registry::{clear_unlocked, get_ocr_backend_registry};

    clear_unlocked(&get_ocr_backend_registry())
}

/// Ensure the OCR backend registry of `plugins` has its built-in backends registered.
///
/// The global registry is seeded with the built-in backends (Tesseract,
/// PaddleOCR, VLM — gated by feature flags) when it is first constructed.
/// However, [`clear_ocr_backends`] empties the registry, leaving subsequent
/// OCR operations with no backend to dispatch to.
///
/// This function is the self-healing counterpart, mirroring
/// `crate::extractors::ensure_initialized` for the document extractor registry:
/// it re-registers the built-in backends whenever the built-in default is
/// missing so that callers always see a usable registry. It re-seeds not only
/// when the registry is empty but also when it is non-empty yet missing the
/// built-in default (e.g. after [`clear_ocr_backends`] followed by registering
/// a *different* backend) — the plain "empty" check would leave default-config
/// OCR without a backend. Re-seeding is non-destructive (user-registered
/// backends are kept) and cheap to invoke before every OCR dispatch.
#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub(crate) fn ensure_ocr_backends_initialized(plugins: &crate::plugins::set::PluginSet) {
    let registry = plugins.ocr();

    {
        let registry = registry.read();
        if !registry.is_missing_default_backend() {
            return;
        }
    }

    registry.write().ensure_defaults();
}

#[cfg(test)]
mod tests;
