pub(crate) mod annotation_utils;
#[cfg(any(feature = "pdf", feature = "office", feature = "ocr"))]
pub mod blank_detection;
pub mod derive;
/// Deterministic node/edge recovery from vector diagrams. The SVG front end
/// needs `svg` for the geometry and `xml` for the source-text pass that
/// recovers labels; the PDF front end needs `pdf`; the flat ODF drawing front
/// end needs only `xml`. Any one is enough.
#[cfg(any(feature = "xml", feature = "pdf"))]
pub(crate) mod diagram;
pub(crate) mod doctags;
#[cfg(any(feature = "html", feature = "email"))]
pub(crate) mod grid_flatten;
#[cfg(any(
    all(feature = "pdf", feature = "heuristics"),
    feature = "ocr",
    feature = "ocr-wasm",
    feature = "ocr-pipeline",
    feature = "image-encode",
    feature = "qr-codes",
    feature = "layout-detection",
    feature = "layout-tract",
    feature = "auto-rotate",
    feature = "auto-rotate-tract",
    feature = "captioning-onnx"
))]
pub(crate) mod image_decode;
pub mod image_kind;
// The Markdown parse the VLM and candle OCR backends share; gated on the backends that call it, as
// `candle_ocr::ocr_result` is, so a build with none of them has no dead code. ~keep
#[cfg(any(
    all(feature = "liter-llm", not(target_arch = "wasm32")),
    feature = "candle-trocr",
    feature = "candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "candle-glm-ocr", feature = "candle-deepseek-ocr")
    )
))]
pub(crate) mod ocr_markdown;
pub mod plan_geometry;
pub mod structured;
pub mod transform;
#[cfg(feature = "pdf")]
pub(crate) mod value_signs;

#[cfg(feature = "hwp")]
pub mod hwp;

#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub mod image;
#[cfg(feature = "ocr")]
pub(crate) mod image_tiff;

/// HEIF-family (HEIC, HEIF, AVIF) detection and decoding.
///
/// The detector (`is_heif_container`) is always compiled; the decoder
/// (`decode_heic_to_png`) is gated by `heic` and the image extractor's OCR features.
pub(crate) mod heif;

/// EXIF metadata extraction via `nom-exif` (pure Rust).
///
/// Compiled with the image extractor, its only consumer. Within it, the `nom-exif`
/// bridge needs any of `ocr`, `ocr-wasm`, or `heic`; otherwise a stub returns no tags.
#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub(crate) mod exif;

/// GeoTIFF georeferencing, read for the image extractor without decoding pixels.
#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub(crate) mod geotiff;

/// Capacity estimation utilities for string pre-allocation.
///
/// This module provides functions to estimate the capacity needed for string buffers
/// based on input file sizes and content types. This enables pre-allocation, reducing
/// reallocation cycles during string building operations.
pub mod capacity;

#[cfg(feature = "archives")]
pub mod archive;

#[cfg(feature = "email")]
pub mod email;

#[cfg(feature = "email")]
pub mod pst;

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
pub mod excel;

#[cfg(feature = "html")]
pub mod html;

#[cfg(feature = "office")]
pub mod doc;

#[cfg(feature = "office")]
pub mod docx;

#[cfg(any(feature = "office", feature = "xml"))]
pub mod mathml;

/// Formula capture shared by the XML formats (JATS, DocBook).
#[cfg(feature = "xml")]
pub(crate) mod formula_xml;

/// Shaping helpers for LaTeX an extractor has produced.
#[cfg(feature = "office")]
pub(crate) mod latex_shape;

/// Typst math to LaTeX.
#[cfg(feature = "office")]
pub(crate) mod typst_math;

/// AsciiMath to LaTeX, through the shared MathML converter.
#[cfg(feature = "office")]
pub(crate) mod asciimath;

/// Unicode-to-LaTeX symbol table shared by the OMML (`docx::math`) and MathML
/// (`mathml`) converters.
#[cfg(any(feature = "office", feature = "xml"))]
pub(crate) mod math_symbols;

/// Field codes of Word shared by the DOCX and RTF extractors.
#[cfg(feature = "office")]
pub(crate) mod field_code;

/// OfficeArt (MS-ODRAW) records shared by the DOC and PPT extractors.
#[cfg(feature = "office")]
pub(crate) mod office_art;

#[cfg(any(feature = "office", feature = "hwp", feature = "hwpx", feature = "email"))]
pub(crate) mod ole;

#[cfg(feature = "office")]
pub(crate) mod odf;
#[cfg(feature = "office")]
pub mod office_metadata;
#[cfg(feature = "office")]
pub(crate) mod onenote;

#[cfg(any(
    feature = "hwpx",
    feature = "iwork",
    feature = "office",
    feature = "excel",
    feature = "excel-wasm"
))]
pub(crate) mod package;

#[cfg(any(feature = "office", feature = "excel", feature = "excel-wasm"))]
pub(crate) mod ooxml;

#[cfg(feature = "office")]
pub mod ooxml_constants;

#[cfg(feature = "office")]
pub mod ooxml_embedded;

#[cfg(any(feature = "office", feature = "hwp"))]
pub mod image_format;

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
pub mod image_ocr;

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
pub(crate) mod metafile;

#[cfg(feature = "office")]
pub mod ppt;

#[cfg(feature = "office")]
pub mod pptx;

#[cfg(feature = "xml")]
pub mod xml;

#[cfg(any(feature = "office", feature = "xml"))]
pub mod markdown;

#[cfg(feature = "html")]
pub use html::convert_html_to_markdown;

#[cfg(feature = "office")]
pub(crate) use markdown::cells_to_text;
