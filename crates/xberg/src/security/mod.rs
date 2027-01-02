//! Security utilities for document extractors.
//!
//! This module provides validation and protection mechanisms against common attacks:
//! - ZIP bomb detection (decompression bombs)
//! - XML entity expansion limits
//! - Nesting depth limits
//! - Input size limits
//! - Entity length validation
//! - Path traversal detection

#[cfg(any(
    feature = "archives",
    feature = "hwpx",
    feature = "iwork",
    feature = "office",
    feature = "excel",
    feature = "excel-wasm"
))]
use std::io::{Read, Seek};

use crate::cancellation::CancellationToken;
use crate::types::internal::InternalDocument;

mod ocr_call_budget;
#[cfg(test)]
pub(crate) use ocr_call_budget::TEST_OPTIONAL_READS;
pub(crate) use ocr_call_budget::{OPTIONAL_READS_PER_PAGE, OcrCallAllowance, OcrCallBudget};
mod vlm_escalation_budget;
pub use vlm_escalation_budget::VlmEscalationBudget;

/// Configuration for security limits across extractors.
///
/// All limits are intentionally conservative to prevent DoS attacks
/// while still supporting legitimate documents.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(default, deny_unknown_fields)]
pub struct SecurityLimits {
    /// Maximum uncompressed size for archives (500 MB)
    pub max_archive_size: usize,

    /// Maximum compression ratio before flagging as potential bomb (100:1)
    pub max_compression_ratio: usize,

    /// Maximum number of files in archive (10,000)
    pub max_files_in_archive: usize,

    /// Maximum nesting depth for structures (1024)
    pub max_nesting_depth: usize,

    /// Maximum length of any single XML entity / attribute / token (1 MiB).
    /// This is a per-token cap, NOT a total cap — billion-laughs class
    /// attacks where a single entity expands to hundreds of MB are caught
    /// here, while normal long text content (a paragraph, a CDATA block) is
    /// caught by `max_content_size` instead.
    pub max_entity_length: usize,

    /// Maximum string growth and decoded image allocation per operation (100 MB).
    ///
    /// Per-page passes such as layout detection charge each batch against this limit,
    /// not the whole document; only `max_pages` bounds the rasters retained across a
    /// document (GH#1721).
    ///
    /// Images embedded in a PDF share one budget per document: 1 GiB while this limit holds its
    /// default, and the limit itself once it is set to any other value.
    pub max_content_size: usize,

    /// Maximum iterations per operation.
    ///
    /// For external redaction findings, this may lower but cannot raise the
    /// fixed 10,000-finding ceiling.
    pub max_iterations: usize,

    /// Maximum XML depth (1024 levels)
    pub max_xml_depth: usize,

    /// Maximum aggregate table cells per document (100,000).
    ///
    /// Raise this for trusted large tabular inputs. Higher values permit
    /// proportionally more parsing work and output allocation. A spreadsheet
    /// workbook (XLSX, XLSM, XLTM, XLAM, XLSB, XLS, XLA, ODS) over the limit is not rejected: each
    /// sheet that does not fit the remaining budget is skipped with a warning
    /// and returned empty, so a workbook whose every sheet is over the limit
    /// yields placeholder sheets only. Other table formats fail with a
    /// security error, with these exceptions, which succeed with a warning:
    /// HWP skips the table, RST, AsciiDoc and Org stop the table at the limit,
    /// and shapefiles stop listing feature and attribute rows (a shapefile
    /// bundle's table of field definitions is not counted). An email leaves out,
    /// with a warning, an attachment whose tables no longer fit beside the ones
    /// already in the message. Tables found on PDF pages or in images are not
    /// counted.
    pub max_table_cells: usize,

    /// Maximum number of pages (or slides, or frames) in a single document.
    /// `None` means unlimited.
    ///
    /// Checked once the count is known and before any per-page work (OCR, layout
    /// detection, rendering) starts. Byte-size limits do not bound page count: a
    /// scanned page can compress to a few kilobytes, so a document well under
    /// `max_content_size` or `max_archive_size` can still hold thousands of pages
    /// of per-page work. Defaults to `None` (unlimited) because a real ceiling
    /// here is workload-specific and a low default would silently reject
    /// legitimate large documents; callers that want a ceiling set this
    /// explicitly.
    ///
    /// Enforced for: PDF (`extractors::pdf`, page count via `xberg_native_pdf`/`lopdf`),
    /// PPTX (`extraction::pptx`, slide count from the archive's slide parts),
    /// Keynote (`extractors::iwork::keynote`, slide count from `Index/Slide-*.iwa`
    /// entry names), ODP (`extractors::odp`, `draw:page` count in `content.xml`),
    /// OneNote sections (`extractors::onenote`, every page the section lists,
    /// including deleted pages and conflict copies), and multi-frame TIFF images
    /// built with the `ocr` feature (`extractors::image`, frame count via the
    /// `tiff` crate). Not enforced for any other format, including DOCX, ODT, XLSX,
    /// legacy PPT/DOC, Pages/Numbers, and TIFF images when the `ocr` feature is
    /// disabled: those formats either have no fixed "page" the crate can count
    /// without doing the expensive work itself (DOCX/ODT page count is a layout
    /// outcome, not a stored value), or have no per-page pipeline to gate at all.
    /// Setting `max_pages` on a document of an unenforced format is silently a
    /// no-op, not a guarantee.
    // GH#764: modelled as `Option<usize>` rather than a `usize::MAX` sentinel, which had no
    // faithful representation in a generated binding -- alef reads `Default` impls into
    // concrete values, and a path expression it cannot fold yields the target language's zero,
    // which would have inverted "no page cap" into "reject every document" in all 15 bindings.
    // `Option<usize>` maps cleanly to None/nil/null/undefined everywhere, so the field now
    // generates instead of being skipped.
    pub max_pages: Option<usize>,

    /// Maximum approximate count of markup tags in HTML input (1,000,000).
    ///
    /// A linear pre-scan counts every `<` followed by a letter, `!`, `?` or `/` (tag-shaped text
    /// in scripts too) before any parse. HTML documents over it fail with a security error. EPUB
    /// spine members are charged to one total as each is read, navigation and empty ones
    /// included, and fail the same way. An EML or MSG HTML body over it is never parsed: its text
    /// comes from tag stripping (with a warning) or the plain-text body. PST bodies use the
    /// default. Conversion memory grows with the element count (about 0.9 KB each).
    pub max_html_elements: usize,
}

impl Default for SecurityLimits {
    fn default() -> Self {
        Self {
            max_archive_size: 500 * 1024 * 1024,
            max_compression_ratio: 100,
            max_files_in_archive: 10_000,
            max_nesting_depth: 1024,
            max_entity_length: 1024 * 1024,
            max_content_size: 100 * 1024 * 1024,
            max_iterations: 10_000_000,
            max_xml_depth: 1024,
            max_table_cells: 100_000,
            max_pages: None,
            max_html_elements: 1_000_000,
        }
    }
}

impl SecurityLimits {
    /// The stricter of `self` and `operator`, field by field.
    ///
    /// Each limit is the smaller of the two. `None` in `max_pages` means unlimited, so a page
    /// cap on either side applies.
    #[cfg_attr(alef, alef(skip))]
    #[must_use]
    pub fn tightened_by(&self, operator: &Self) -> Self {
        // Destructured without `..` so a new limit cannot be added without a rule here. ~keep
        let Self {
            max_archive_size,
            max_compression_ratio,
            max_files_in_archive,
            max_nesting_depth,
            max_entity_length,
            max_content_size,
            max_iterations,
            max_xml_depth,
            max_table_cells,
            max_pages,
            max_html_elements,
        } = *operator;
        Self {
            max_archive_size: self.max_archive_size.min(max_archive_size),
            max_compression_ratio: self.max_compression_ratio.min(max_compression_ratio),
            max_files_in_archive: self.max_files_in_archive.min(max_files_in_archive),
            max_nesting_depth: self.max_nesting_depth.min(max_nesting_depth),
            max_entity_length: self.max_entity_length.min(max_entity_length),
            max_content_size: self.max_content_size.min(max_content_size),
            max_iterations: self.max_iterations.min(max_iterations),
            max_xml_depth: self.max_xml_depth.min(max_xml_depth),
            max_table_cells: self.max_table_cells.min(max_table_cells),
            max_pages: match (self.max_pages, max_pages) {
                (Some(own), Some(operator)) => Some(own.min(operator)),
                (own, operator) => own.or(operator),
            },
            max_html_elements: self.max_html_elements.min(max_html_elements),
        }
    }
}

/// Security validation errors.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum SecurityError {
    /// The extraction's cancel token was cancelled.
    Cancelled,

    /// Potential ZIP bomb detected
    ZipBombDetected {
        /// Compressed size in bytes.
        compressed_size: u64,
        /// Uncompressed size in bytes.
        uncompressed_size: u64,
        /// Observed compression ratio (uncompressed / compressed).
        ratio: f64,
    },

    /// Archive exceeds maximum size
    ArchiveTooLarge {
        /// Total uncompressed size in bytes.
        size: u64,
        /// Configured maximum in bytes.
        max: usize,
    },

    /// Archive contains too many files
    TooManyFiles {
        /// Number of files found in the archive.
        count: usize,
        /// Configured maximum file count.
        max: usize,
    },

    /// Nesting too deep
    NestingTooDeep {
        /// Current nesting depth reached.
        depth: usize,
        /// Configured maximum depth.
        max: usize,
    },

    /// Content exceeds maximum size
    ContentTooLarge {
        /// Accumulated content size in bytes.
        size: usize,
        /// Configured maximum in bytes.
        max: usize,
    },

    /// Entity/string too long
    EntityTooLong {
        /// Length of the offending entity in bytes.
        length: usize,
        /// Configured maximum entity length in bytes.
        max: usize,
    },

    /// Too many iterations
    TooManyIterations {
        /// Current iteration count.
        count: usize,
        /// Configured maximum iteration count.
        max: usize,
    },

    /// XML depth exceeded
    XmlDepthExceeded {
        /// Current XML element depth.
        depth: usize,
        /// Configured maximum XML depth.
        max: usize,
    },

    /// Aggregate table-cell limit exceeded. ~keep
    TooManyCells {
        /// Accumulated cell count.
        cells: usize,
        /// Configured maximum cell count.
        max: usize,
    },

    /// Document has too many pages
    TooManyPages {
        /// Number of pages found in the document.
        count: usize,
        /// Configured maximum page count.
        max: usize,
    },

    /// HTML document has too many elements
    TooManyHtmlElements {
        /// Approximate number of elements (start tags) in the document.
        count: usize,
        /// Configured maximum element count.
        max: usize,
    },

    /// An archive entry could not be read, so its declared sizes could not be
    /// counted towards the archive limits. Reported rather than skipped: an
    /// unaccounted entry makes every aggregate total untrustworthy.
    UnreadableEntry {
        /// Zero-based index of the entry in the archive's central directory.
        index: usize,
        /// Why the entry header could not be read.
        reason: String,
    },
}

impl std::fmt::Display for SecurityError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            SecurityError::Cancelled => write!(f, "Extraction was cancelled"),
            SecurityError::ZipBombDetected {
                compressed_size,
                uncompressed_size,
                ratio,
            } => {
                write!(
                    f,
                    "Potential ZIP bomb detected: compressed {}B -> uncompressed {}B (ratio: {:.1}:1)",
                    compressed_size, uncompressed_size, ratio
                )
            }
            SecurityError::ArchiveTooLarge { size, max } => {
                write!(f, "Archive too large: {} bytes (max: {} bytes)", size, max)
            }
            SecurityError::TooManyFiles { count, max } => {
                write!(f, "Archive has too many files: {} (max: {})", count, max)
            }
            SecurityError::NestingTooDeep { depth, max } => {
                write!(f, "Nesting too deep: {} levels (max: {})", depth, max)
            }
            SecurityError::ContentTooLarge { size, max } => {
                write!(f, "Content too large: {} bytes (max: {} bytes)", size, max)
            }
            SecurityError::EntityTooLong { length, max } => {
                write!(f, "Entity too long: {} chars (max: {})", length, max)
            }
            SecurityError::TooManyIterations { count, max } => {
                write!(f, "Too many iterations: {} (max: {})", count, max)
            }
            SecurityError::XmlDepthExceeded { depth, max } => {
                write!(f, "XML depth exceeded: {} (max: {})", depth, max)
            }
            SecurityError::TooManyCells { cells, max } => {
                write!(
                    f,
                    "Table cell limit exceeded: observed {} cells, but \
                     `security_limits.max_table_cells` is {}. If this input is trusted, raise \
                     `security_limits.max_table_cells`; otherwise reduce or split the table.",
                    cells, max
                )
            }
            SecurityError::TooManyPages { count, max } => {
                write!(
                    f,
                    "Document has too many pages: {} (max: {}). Raise `security_limits.max_pages` \
                     if this document is legitimate, or split it before extraction.",
                    count, max
                )
            }
            SecurityError::TooManyHtmlElements { count, max } => {
                write!(
                    f,
                    "HTML document has too many elements: {} (max: {}). Raise \
                     `security_limits.max_html_elements` if this document is legitimate.",
                    count, max
                )
            }
            SecurityError::UnreadableEntry { index, reason } => {
                write!(
                    f,
                    "Archive entry {} could not be read for security accounting: {}",
                    index, reason
                )
            }
        }
    }
}

impl std::error::Error for SecurityError {}

/// Reject a document whose page count exceeds `max_pages`.
///
/// GH#1451. Every paginated format that can count cheaply before per-page work begins calls
/// this: PDF pages, PPTX/ODP/Keynote slides, multi-frame TIFF. Counting is what differs
/// between them; the comparison is not, and it had been copied verbatim into four modules.
///
/// `None` means unlimited, so an unset limit costs one branch and never rejects. The
/// comparison is `>` rather than `>=` deliberately -- a document exactly at the ceiling is
/// within it.
// Callers are the five paginated-format extractors, each behind its own feature: odp.rs and
// extraction/pptx/mod.rs (`office`), pdf/mod.rs (`pdf`), iwork/keynote.rs (`iwork`), and
// image.rs (`ocr`, for multi-frame TIFF). A default build enables none of them, so this
// is gated to exactly that union rather than carrying `#[allow(dead_code)]`. No `test` arm:
// nothing tests it directly, and adding one would re-hide it.
#[cfg(any(feature = "office", feature = "pdf", feature = "iwork", feature = "ocr"))]
pub(crate) fn enforce_page_count(count: usize, max_pages: Option<usize>) -> Result<(), SecurityError> {
    match max_pages {
        Some(max) if count > max => Err(SecurityError::TooManyPages { count, max }),
        _ => Ok(()),
    }
}

/// Helper struct for validating ZIP archives for security issues.
#[cfg(any(
    feature = "archives",
    feature = "hwpx",
    feature = "iwork",
    feature = "office",
    feature = "excel",
    feature = "excel-wasm"
))]
#[cfg_attr(alef, alef(skip))]
pub struct ZipBombValidator {
    limits: SecurityLimits,
}

#[cfg(any(
    feature = "archives",
    feature = "hwpx",
    feature = "iwork",
    feature = "office",
    feature = "excel",
    feature = "excel-wasm"
))]
impl ZipBombValidator {
    /// Smallest uncompressed size, of one member or of the whole archive, that the
    /// compression-ratio cap applies to.
    ///
    /// The ratio cap guards against output that inflates to hundreds of megabytes.
    /// Below this size the ratio says nothing about memory use, and real documents
    /// exceed 100:1 there: blank-page JPEGs, empty stylesheets and whitespace-padded
    /// pages (GH#1496), and the EMF/WMF drawings Office embeds for charts, which reach
    /// several MiB at 100-300:1 (GH#3416). Below the floor the output is bounded by
    /// its size; `max_archive_size` bounds the declared total, and every extractor
    /// bounds each member read with `Read::take`, so a member whose header lies about
    /// its size cannot inflate past those caps either.
    const RATIO_FLOOR: u64 = 32 * 1024 * 1024;

    /// Create a new ZIP bomb validator.
    pub(crate) fn new(limits: SecurityLimits) -> Self {
        Self { limits }
    }

    /// Validate a ZIP archive for security issues.
    ///
    /// Every entry listed in the central directory is accounted for. Sizes are read via
    /// `zip::ZipArchive::by_index_raw`, which parses the entry header without building a
    /// decompressor, so entries using an unsupported compression method or requiring a
    /// password still contribute to the totals instead of dropping out of them. An entry
    /// whose header cannot be read at all is reported as `SecurityError::UnreadableEntry`
    /// rather than skipped: an unaccounted entry means the aggregate totals below no longer
    /// bound what extraction will do.
    ///
    /// Accumulation uses saturating arithmetic and the running total is compared against
    /// `max_archive_size` after *every* entry. Declared sizes come straight from attacker
    /// controlled ZIP64 headers and can each be close to `u64::MAX`, so an unchecked `+=`
    /// would wrap the total back down to a small value and let the archive through.
    ///
    /// # Arguments
    /// * `archive` - Mutable ZIP archive to validate
    ///
    /// # Returns
    /// * `Ok(())` if archive is safe
    /// * `Err(SecurityError)` if security limit violated
    pub(crate) fn validate<R: Read + Seek>(&self, archive: &mut zip::ZipArchive<R>) -> Result<(), SecurityError> {
        let file_count = archive.len();

        if file_count > self.limits.max_files_in_archive {
            return Err(SecurityError::TooManyFiles {
                count: file_count,
                max: self.limits.max_files_in_archive,
            });
        }

        let max_archive_size = self.limits.max_archive_size as u64;
        let max_compression_ratio = self.limits.max_compression_ratio as f64;
        let mut total_uncompressed: u64 = 0;
        let mut total_compressed: u64 = 0;

        for index in 0..file_count {
            let (compressed_size, uncompressed_size) = match archive.by_index_raw(index) {
                Ok(file) => (file.compressed_size(), file.size()),
                Err(error) => {
                    return Err(SecurityError::UnreadableEntry {
                        index,
                        reason: error.to_string(),
                    });
                }
            };

            total_uncompressed = total_uncompressed.saturating_add(uncompressed_size);
            total_compressed = total_compressed.saturating_add(compressed_size);

            if uncompressed_size > 0 && (compressed_size == 0 || uncompressed_size >= Self::RATIO_FLOOR) {
                // A zero compressed size paired with a non-zero uncompressed size cannot be
                // produced by any compressor; treating it as an unbounded ratio stops the
                // entry from slipping past this check on a division it never performs. ~keep
                let ratio = if compressed_size == 0 {
                    f64::INFINITY
                } else {
                    uncompressed_size as f64 / compressed_size as f64
                };
                if ratio > max_compression_ratio {
                    return Err(SecurityError::ZipBombDetected {
                        compressed_size,
                        uncompressed_size,
                        ratio,
                    });
                }
            }

            if total_uncompressed > max_archive_size {
                return Err(SecurityError::ArchiveTooLarge {
                    size: total_uncompressed,
                    max: self.limits.max_archive_size,
                });
            }
        }

        if total_compressed > 0 && total_uncompressed >= Self::RATIO_FLOOR {
            let ratio = total_uncompressed as f64 / total_compressed as f64;
            if ratio > max_compression_ratio {
                return Err(SecurityError::ZipBombDetected {
                    compressed_size: total_compressed,
                    uncompressed_size: total_uncompressed,
                    ratio,
                });
            }
        }

        Ok(())
    }
}

/// Helper struct for tracking and validating aggregate string growth during extraction.
///
/// Use this when an extractor accumulates user-controlled content into a `String`
/// or `Vec<u8>`. Call `check_append(len)` *before* pushing each chunk so the producer
/// can stop early on a quadratic-concatenation / billion-laughs-style attack instead
/// of OOMing the process.
///
/// `Send + Sync` because all state is owned and contains only primitives.
#[derive(Debug, Clone)]
pub(crate) struct StringGrowthValidator {
    max_size: usize,
    current_size: usize,
}

impl StringGrowthValidator {
    /// Create a new string growth validator capped at `max_size` bytes.
    pub(crate) fn new(max_size: usize) -> Self {
        Self {
            max_size,
            current_size: 0,
        }
    }

    /// Account for `len` more bytes about to be appended.
    ///
    /// Returns `Err(SecurityError::ContentTooLarge)` when the running total exceeds
    /// `max_size`. Counter is updated using saturating arithmetic so a malicious caller
    /// cannot wrap to zero.
    pub(crate) fn check_append(&mut self, len: usize) -> Result<(), SecurityError> {
        self.current_size = self.current_size.saturating_add(len);
        self.check_size(self.current_size)
    }

    /// Check whether more bytes would fit without updating the counter.
    #[cfg(pdf_ocr)]
    pub(crate) fn check_additional(&self, len: usize) -> Result<(), SecurityError> {
        self.check_size(self.current_size.saturating_add(len))
    }

    fn check_size(&self, size: usize) -> Result<(), SecurityError> {
        if size > self.max_size {
            Err(SecurityError::ContentTooLarge {
                size,
                max: self.max_size,
            })
        } else {
            Ok(())
        }
    }
}

/// Helper struct for capping iteration counts in parser loops.
///
/// Use inside any unbounded loop reading a user-controlled stream
/// (XML token loop, HTML tokenizer, JSON parser) to bail out before a malicious
/// document spins the CPU. Call `check_iteration()` once per loop turn.
#[derive(Debug, Clone)]
pub(crate) struct IterationValidator {
    max_iterations: usize,
    current_count: usize,
}

impl IterationValidator {
    /// Create a new iteration validator capped at `max_iterations`.
    pub(crate) fn new(max_iterations: usize) -> Self {
        Self {
            max_iterations,
            current_count: 0,
        }
    }

    /// Increment the counter and return `Err(SecurityError::TooManyIterations)`
    /// once `max_iterations` is exceeded.
    pub(crate) fn check_iteration(&mut self) -> Result<(), SecurityError> {
        self.current_count = self.current_count.saturating_add(1);
        if self.current_count > self.max_iterations {
            Err(SecurityError::TooManyIterations {
                count: self.current_count,
                max: self.max_iterations,
            })
        } else {
            Ok(())
        }
    }
}

/// Helper struct for capping recursion / nesting depth.
///
/// Use to bound XML element nesting, HTML DOM depth, JSON object nesting, etc.
/// `push()` increments before checking so the *cap* depth itself is allowed
/// (e.g. `max_depth=100` accepts depth 100 and rejects 101). Always pair with
/// `pop()` on the matching close event.
#[derive(Debug, Clone)]
pub(crate) struct DepthValidator {
    max_depth: usize,
    current_depth: usize,
}

impl DepthValidator {
    /// Create a new depth validator capped at `max_depth` levels.
    pub(crate) fn new(max_depth: usize) -> Self {
        Self {
            max_depth,
            current_depth: 0,
        }
    }

    /// Enter one level of nesting. Returns `Err(SecurityError::NestingTooDeep)`
    /// once depth exceeds `max_depth`.
    pub(crate) fn push(&mut self) -> Result<(), SecurityError> {
        self.current_depth = self.current_depth.saturating_add(1);
        if self.current_depth > self.max_depth {
            Err(SecurityError::NestingTooDeep {
                depth: self.current_depth,
                max: self.max_depth,
            })
        } else {
            Ok(())
        }
    }

    /// Exit one level of nesting. Saturates at zero so an unbalanced close
    /// event in a malformed document cannot underflow.
    pub(crate) fn pop(&mut self) {
        if self.current_depth > 0 {
            self.current_depth -= 1;
        }
    }
}

/// Helper struct for capping individual entity / attribute string length.
///
/// Use against XML entity expansion (billion-laughs class) and any place
/// a single token can grow unboundedly. Stateless — safe to share by reference
/// across an extraction.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EntityValidator {
    max_length: usize,
}

impl EntityValidator {
    /// Create a new entity validator capped at `max_length` bytes.
    pub(crate) fn new(max_length: usize) -> Self {
        Self { max_length }
    }

    /// Validate that `content` does not exceed `max_length`.
    pub(crate) fn validate(&self, content: &str) -> Result<(), SecurityError> {
        if content.len() > self.max_length {
            Err(SecurityError::EntityTooLong {
                length: content.len(),
                max: self.max_length,
            })
        } else {
            Ok(())
        }
    }

    /// The configured cap, for a caller that checks a length before it builds the string.
    #[cfg(feature = "parquet")]
    pub(crate) fn max_length(&self) -> usize {
        self.max_length
    }

    /// Validate an XML attribute name+value pair. The check is applied to the
    /// value (attribute names are normally short) but the name is included in
    /// the call signature so callers can wire `quick_xml::Reader` attribute
    /// iteration directly.
    #[cfg(any(feature = "xml", feature = "office"))]
    pub(crate) fn check_attr(&self, _name: &str, value: &str) -> Result<(), SecurityError> {
        self.validate(value)
    }
}

/// Holds a finished document to `max_table_cells`, counted as the grid its tables span (rows
/// times the widest row). Parsers that size a grid from declared dimensions still have to charge
/// before they allocate it.
pub(crate) fn enforce_table_cell_limit(doc: &InternalDocument, limits: &SecurityLimits) -> Result<(), SecurityError> {
    let mut validator = TableValidator::new(limits.max_table_cells);
    for table in &doc.tables {
        validator.add_cells(table_grid_cells(table))?;
    }
    Ok(())
}

/// The cells one table counts for in [`enforce_table_cell_limit`].
pub(crate) fn table_grid_cells(table: &crate::types::Table) -> usize {
    let widest_row = table.cells.iter().map(Vec::len).max().unwrap_or(0);
    table.cells.len().saturating_mul(widest_row)
}

/// Helper struct for capping aggregate table-cell counts across a document.
///
/// Use in CSV/XLSX/HTML table extraction to prevent a malicious document
/// from claiming billions of empty cells and exhausting memory. Call
/// `add_cells(n)` once per row (or once per emitted batch); the validator
/// fails when the running total exceeds `max_cells`.
#[derive(Debug, Clone)]
pub(crate) struct TableValidator {
    max_cells: usize,
    current_cells: usize,
}

impl TableValidator {
    /// Create a new table validator capped at `max_cells` total cells.
    pub(crate) fn new(max_cells: usize) -> Self {
        Self {
            max_cells,
            current_cells: 0,
        }
    }

    /// Account for `count` more cells. Returns `Err(SecurityError::TooManyCells)`
    /// once the running total exceeds `max_cells`. Saturating arithmetic.
    pub(crate) fn add_cells(&mut self, count: usize) -> Result<(), SecurityError> {
        self.current_cells = self.current_cells.saturating_add(count);
        if self.current_cells > self.max_cells {
            Err(SecurityError::TooManyCells {
                cells: self.current_cells,
                max: self.max_cells,
            })
        } else {
            Ok(())
        }
    }

    /// Cells charged so far.
    #[cfg(any(feature = "excel", feature = "excel-wasm"))]
    pub(crate) fn current_cells(&self) -> usize {
        self.current_cells
    }

    /// Configured ceiling on the running cell total.
    pub(crate) fn max_cells(&self) -> usize {
        self.max_cells
    }

    /// Temporarily lower or raise the ceiling while preserving the running total.
    #[cfg(any(feature = "excel", feature = "excel-wasm"))]
    pub(crate) fn set_max_cells(&mut self, max_cells: usize) {
        self.max_cells = max_cells;
    }

    /// Cells still available before the configured ceiling is reached.
    pub(crate) fn remaining_cells(&self) -> usize {
        self.max_cells.saturating_sub(self.current_cells)
    }

    /// Return cells charged for positions that were not emitted.
    pub(crate) fn release_cells(&mut self, count: usize) {
        self.current_cells = self.current_cells.saturating_sub(count);
    }
}

/// Bundle of the four hostile-input validators tied to a single document
/// extraction. Holds running counters (depth, iteration, content size) plus
/// the stateless entity-length checker, so a single mutable reference threaded
/// into a parser is enough to enforce every limit advertised by `SecurityLimits`.
///
/// The convenience constructors build the bundle from either a borrowed
/// `SecurityLimits` or an `ExtractionConfig` (taking the `security_limits`
/// override, falling back to defaults when `None`).
#[derive(Debug, Clone)]
pub(crate) struct SecurityBudget {
    pub(crate) depth: DepthValidator,
    pub(crate) iteration: IterationValidator,
    pub(crate) entity: EntityValidator,
    pub(crate) growth: StringGrowthValidator,
    /// Cell counter for tabular extraction (CSV, XLSX, HTML tables).
    /// Threaded alongside the per-event budget but only consumed by table-emitting paths.
    pub(crate) table: TableValidator,
    #[cfg(feature = "email")]
    pub(crate) max_html_elements: usize,
    cancel: Option<CancellationToken>,
}

impl SecurityBudget {
    /// Build a budget from a borrowed `SecurityLimits`.
    pub(crate) fn from_limits(limits: &SecurityLimits) -> Self {
        Self {
            // Both limits apply to the same parse, so the budget must honour the tighter
            // of the two. Taking the looser value silently discards a caller's attempt to
            // clamp nesting via either knob. ~keep
            depth: DepthValidator::new(limits.max_xml_depth.min(limits.max_nesting_depth)),
            iteration: IterationValidator::new(limits.max_iterations),
            entity: EntityValidator::new(limits.max_entity_length),
            growth: StringGrowthValidator::new(limits.max_content_size),
            table: TableValidator::new(limits.max_table_cells),
            #[cfg(feature = "email")]
            max_html_elements: limits.max_html_elements,
            cancel: None,
        }
    }

    /// Make every charge fail once `token` is cancelled.
    #[must_use]
    pub(crate) fn with_cancel(mut self, token: Option<&CancellationToken>) -> Self {
        self.cancel = token.cloned();
        self
    }

    /// Build a protobuf/iWork budget using the format-agnostic nesting limit.
    // All callers live in the `iwork`-gated extractor module, so gate the
    // constructor to match — otherwise it is dead code under feature combos
    // that omit `iwork` (e.g. the no-ORT tract clippy leg). ~keep
    #[cfg(feature = "iwork")]
    pub(crate) fn for_iwork(limits: &SecurityLimits) -> Self {
        let mut budget = Self::from_limits(limits);
        // iWork parses protobuf messages, so XML depth is not applicable here. ~keep
        budget.depth = DepthValidator::new(limits.max_nesting_depth);
        budget
    }

    /// Convenience: build from `ExtractionConfig.security_limits` falling back to defaults.
    pub(crate) fn from_config(config: &crate::core::config::ExtractionConfig) -> Self {
        let owned: SecurityLimits;
        let limits: &SecurityLimits = match config.security_limits.as_ref() {
            Some(l) => l,
            None => {
                owned = SecurityLimits::default();
                &owned
            }
        };
        Self::from_limits(limits).with_cancel(config.runtime.cancel_token.as_ref())
    }

    /// Build with the default limits. Extraction builds its budgets from the configured limits.
    #[cfg(all(test, any(feature = "xml", feature = "office")))]
    pub(crate) fn with_defaults() -> Self {
        Self::from_limits(&SecurityLimits::default())
    }

    /// Apply the iteration cap. Call once per parser-loop turn before reading an event.
    pub(crate) fn step(&mut self) -> Result<(), SecurityError> {
        self.check_cancelled()?;
        self.iteration.check_iteration()
    }

    /// Apply nesting on a Start event. Call this after `step()` when the parser
    /// reaches an opening element / object / array / table / etc.
    pub(crate) fn enter(&mut self) -> Result<(), SecurityError> {
        self.check_cancelled()?;
        self.depth.push()
    }

    /// Scope a recursive visit so success and errors restore the caller's nesting depth.
    #[cfg(any(feature = "xml", feature = "office"))]
    pub(crate) fn with_nesting<T>(
        &mut self,
        visit: impl FnOnce(&mut Self) -> Result<T, SecurityError>,
    ) -> Result<T, SecurityError> {
        self.check_cancelled()?;
        let result = self.depth.push().and_then(|()| visit(self));
        self.depth.pop();
        result
    }

    /// Apply nesting on an End event. Saturates at zero on unbalanced input.
    pub(crate) fn leave(&mut self) {
        self.depth.pop();
    }

    /// The element depth at which [`SecurityBudget::enter`] starts to fail.
    #[cfg(feature = "office")]
    pub(crate) fn depth_limit(&self) -> usize {
        self.depth.max_depth
    }

    /// Account for `len` bytes of emitted text. Returns `Err(ContentTooLarge)`
    /// once total output exceeds `max_content_size`.
    pub(crate) fn account_text(&mut self, len: usize) -> Result<(), SecurityError> {
        self.check_cancelled()?;
        self.growth.check_append(len)
    }

    /// Validate an XML / HTML attribute value against `max_entity_length`.
    #[cfg(any(feature = "xml", feature = "office"))]
    pub(crate) fn check_attr(&self, name: &str, value: &str) -> Result<(), SecurityError> {
        self.entity.check_attr(name, value)
    }

    /// Validate a single entity / token string against `max_entity_length`.
    pub(crate) fn check_entity(&self, value: &str) -> Result<(), SecurityError> {
        self.entity.validate(value)
    }

    /// Account for `count` more table cells. Returns `Err(TooManyCells)` once
    /// the running total of cells exceeds `max_table_cells`.
    pub(crate) fn add_cells(&mut self, count: usize) -> Result<(), SecurityError> {
        self.check_cancelled()?;
        self.table.add_cells(count)
    }

    /// Only a hard cancel stops a charge. A soft stop lets a page loop finish the page in hand. ~keep
    fn check_cancelled(&self) -> Result<(), SecurityError> {
        match &self.cancel {
            Some(token) if token.is_cancelled() => Err(SecurityError::Cancelled),
            _ => Ok(()),
        }
    }

    /// Configured `max_table_cells` ceiling.
    pub(crate) fn max_table_cells(&self) -> usize {
        self.table.max_cells()
    }

    /// Table cells still available in the document-wide budget.
    pub(crate) fn remaining_table_cells(&self) -> usize {
        self.table.remaining_cells()
    }

    /// Return table cells charged for positions that were not emitted.
    pub(crate) fn release_table_cells(&mut self, count: usize) {
        self.table.release_cells(count);
    }

    /// Clear this sheet's table and text charges while keeping the iteration count monotonic.
    #[cfg(any(feature = "excel", feature = "excel-wasm"))]
    pub(crate) fn reset_sheet_charges(&mut self) {
        self.table.release_cells(self.table.current_cells());
        self.growth.current_size = 0;
    }
}

/// Work budget shared by every nesting level of one archive extraction.
///
/// `security_limits` is checked per container, and each archive extractor hands its
/// children a clone of its config, so without a shared budget every nested archive got the
/// full `max_archive_size` again and the total work multiplied with depth and fan-out. The
/// outermost archive extractor installs one budget, sized from its limits, in
/// `ExtractionConfig::archive_budget`; every nested extraction charges the same counters.
///
/// Internal state, not configuration: never serialized and not part of the bindings.
#[doc(hidden)]
#[cfg_attr(alef, alef(skip))]
#[cfg_attr(not(feature = "archives"), allow(dead_code))]
#[derive(Debug)]
pub struct ArchiveBudget {
    max_decompressed: usize,
    decompressed: std::sync::atomic::AtomicUsize,
    max_child_output: usize,
    child_output: std::sync::atomic::AtomicUsize,
}

// Email, office and PDF containers charge the same budget without the `archives` feature; the
// decompression half has no caller there. ~keep
#[cfg_attr(not(feature = "archives"), allow(dead_code))]
impl ArchiveBudget {
    /// A budget for one extraction: `max_archive_size` decompressed bytes and
    /// `max_content_size` bytes of nested child output across all nesting levels.
    pub(crate) fn new(limits: &SecurityLimits) -> Self {
        Self {
            max_decompressed: limits.max_archive_size,
            decompressed: std::sync::atomic::AtomicUsize::new(0),
            max_child_output: limits.max_content_size,
            child_output: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Decompressed bytes still available to the rest of the extraction.
    pub(crate) fn remaining_decompressed(&self) -> usize {
        self.max_decompressed
            .saturating_sub(self.decompressed.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Charge `bytes` of decompressed archive content. Nothing is charged on failure.
    pub(crate) fn charge_decompressed(&self, bytes: usize) -> Result<(), SecurityError> {
        charge(&self.decompressed, bytes, self.max_decompressed).map_err(|size| SecurityError::ArchiveTooLarge {
            size: size as u64,
            max: self.max_decompressed,
        })
    }

    /// Charge `bytes` of extracted child output. Nothing is charged on failure.
    pub(crate) fn charge_child_output(&self, bytes: usize) -> Result<(), SecurityError> {
        charge(&self.child_output, bytes, self.max_child_output).map_err(|size| SecurityError::ContentTooLarge {
            size,
            max: self.max_child_output,
        })
    }
}

/// Charge one child's extracted output to the budget a container's children share.
// Callers are feature-gated, so a narrow build compiles this with no users. ~keep
#[allow(dead_code)]
pub(crate) fn charge_child_output(
    child_config: &crate::core::config::ExtractionConfig,
    bytes: usize,
) -> Result<(), SecurityError> {
    child_config
        .runtime
        .archive_budget
        .as_ref()
        .map_or(Ok(()), |budget| budget.charge_child_output(bytes))
}

/// Whether the extraction of a container was cancelled, so no further child may be started.
#[allow(dead_code)]
pub(crate) fn is_cancelled(config: &crate::core::config::ExtractionConfig) -> bool {
    config
        .runtime
        .cancel_token
        .as_ref()
        .is_some_and(crate::cancellation::CancellationToken::is_cancelled)
}

/// Add `bytes` to `counter` unless the sum would exceed `max`; on failure return the sum
/// that was refused.
fn charge(counter: &std::sync::atomic::AtomicUsize, bytes: usize, max: usize) -> Result<(), usize> {
    use std::sync::atomic::Ordering;
    counter
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
            Some(used.saturating_add(bytes)).filter(|total| *total <= max)
        })
        .map(|_| ())
        .map_err(|used| used.saturating_add(bytes))
}

/// Error returned by [`resolve_container_entry`] when a container-relative entry name
/// cannot be safely resolved.
///
/// Deliberately narrow: this is about resolving a name against an archive-relative base
/// directory, not filesystem confinement. See [`crate::core::path_resolver`] for the
/// (unrelated) problem of confining a real filesystem read to a base directory.
#[cfg(any(feature = "office", feature = "hwpx", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathTraversalError {
    /// A `..` component popped past the container root: there was nothing left to remove.
    EscapesRoot,
    /// The target contains a NUL byte, which cannot appear in a legitimate archive entry name.
    InvalidByte,
    /// The target carries a Windows drive letter (`C:`) or UNC (`//server/share`) prefix.
    /// This function resolves names *inside* an archive, never a host filesystem path, so
    /// either form is rejected outright rather than treated as a literal path segment.
    DriveOrUncPrefix,
    /// Resolution produced no path segments at all (e.g. a bare `..` against a one-level
    /// base, or an input made up only of `.`/empty components).
    EmptyResult,
}

#[cfg(any(feature = "office", feature = "hwpx", test))]
impl std::fmt::Display for PathTraversalError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::EscapesRoot => write!(f, "path escapes the container root"),
            Self::InvalidByte => write!(f, "path contains a NUL byte"),
            Self::DriveOrUncPrefix => write!(f, "path carries a drive letter or UNC prefix"),
            Self::EmptyResult => write!(f, "path resolves to no entry"),
        }
    }
}

#[cfg(any(feature = "office", feature = "hwpx", test))]
impl std::error::Error for PathTraversalError {}

/// Resolve a container-relative entry name against a base directory inside a ZIP-based
/// container (an OOXML part, an EPUB package, ...).
///
/// This is **boundary-relative**, not a `..`-blacklist: an in-bounds `..` that leaves and
/// returns without crossing the container root is allowed, because that is the normal,
/// spec-correct form of many OPC/EPUB relationships (`../media/image1.png` is exactly how a
/// PPTX slide references an image one directory up, and how a DOCX `word/_rels/document.xml.rels`
/// entry references an image at the package root's `media/`). Only a `..` that would pop
/// past the root is rejected. This replaces the deleted `has_path_traversal`, which rejected
/// every `..` unconditionally and would have broken every one of those legitimate references.
///
/// `base` is the container-relative directory the reference resolves against (e.g. `"word"`,
/// `"ppt/slides"`, `"OEBPS/text"`; `""` or `"."` means the container root). A leading `/` in
/// `target` means "relative to the container root" per the OPC/EPUB convention -- not the
/// host filesystem -- and overrides `base` entirely.
///
/// Backslashes in `target` are normalised to `/` explicitly rather than relying on
/// [`std::path`], whose component parsing is target-OS-dependent: the same source can treat
/// `a\..\..\x` as one opaque literal on Unix and as three components on Windows. A drive
/// letter (`C:`) or UNC prefix (`//server/share`, from a normalised `\\server\share`) is
/// rejected outright. `base` is not backslash-normalised: every real caller builds it from
/// `/`-delimited container-relative names (a hardcoded literal, or a directory sliced out of
/// an entry name that itself uses `/`), never from raw attacker input.
///
/// Percent-decoding is deliberately **not** performed here; it is format-specific (an EPUB
/// href is a URL, an OOXML `Target` attribute is not). A caller that needs it must decode
/// *before* calling this function -- decoding after would let a decoded `../` slip past a
/// boundary check that already ran.
// Package extractors use this under office or hwpx; tests also exercise it independently.
#[cfg(any(feature = "office", feature = "hwpx", test))]
pub(crate) fn resolve_container_entry(base: &str, target: &str) -> Result<String, PathTraversalError> {
    if target.contains('\0') {
        return Err(PathTraversalError::InvalidByte);
    }

    let normalized_target = target.replace('\\', "/");
    if is_drive_or_unc_prefixed(&normalized_target) {
        return Err(PathTraversalError::DriveOrUncPrefix);
    }

    let mut stack: Vec<&str> = Vec::new();
    let effective: &str = match normalized_target.strip_prefix('/') {
        Some(root_relative) => root_relative,
        None => {
            for segment in base.split('/') {
                push_segment(&mut stack, segment)?;
            }
            normalized_target.as_str()
        }
    };

    for segment in effective.split('/') {
        push_segment(&mut stack, segment)?;
    }

    if stack.is_empty() {
        return Err(PathTraversalError::EmptyResult);
    }

    Ok(stack.join("/"))
}

/// Apply one `/`-delimited path segment to the working stack: push a normal component,
/// ignore `.` and empty components, and pop on `..` -- erroring if there is nothing left to
/// pop. Shared between the `base` and `target` halves of [`resolve_container_entry`] so the
/// pop-underflow rule is exactly one rule, applied identically on both sides of the join.
#[cfg(any(feature = "office", feature = "hwpx", test))]
fn push_segment<'a>(stack: &mut Vec<&'a str>, segment: &'a str) -> Result<(), PathTraversalError> {
    match segment {
        "" | "." => {}
        ".." => {
            if stack.pop().is_none() {
                return Err(PathTraversalError::EscapesRoot);
            }
        }
        _ => stack.push(segment),
    }
    Ok(())
}

/// `true` when `path` begins with a Windows drive letter (`C:`) or a UNC prefix (`//`, which
/// is what `\\server\share` becomes after backslash normalisation).
#[cfg(any(feature = "office", feature = "hwpx", test))]
fn is_drive_or_unc_prefixed(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with("//") || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod tightened_by_tests {
    use super::SecurityLimits;

    fn limits(value: usize, max_pages: Option<usize>) -> SecurityLimits {
        SecurityLimits {
            max_archive_size: value,
            max_compression_ratio: value,
            max_files_in_archive: value,
            max_nesting_depth: value,
            max_entity_length: value,
            max_content_size: value,
            max_iterations: value,
            max_xml_depth: value,
            max_table_cells: value,
            max_pages,
            max_html_elements: value,
        }
    }

    fn values(limits: &SecurityLimits) -> ([usize; 10], Option<usize>) {
        (
            [
                limits.max_archive_size,
                limits.max_compression_ratio,
                limits.max_files_in_archive,
                limits.max_nesting_depth,
                limits.max_entity_length,
                limits.max_content_size,
                limits.max_iterations,
                limits.max_xml_depth,
                limits.max_table_cells,
                limits.max_html_elements,
            ],
            limits.max_pages,
        )
    }

    #[test]
    fn takes_the_smaller_value_of_each_field_from_either_side() {
        let mut own = limits(10, Some(3));
        own.max_archive_size = 20;
        own.max_nesting_depth = 20;
        own.max_content_size = 20;
        own.max_xml_depth = 20;
        own.max_html_elements = 20;
        let mut operator = limits(20, Some(5));
        operator.max_archive_size = 10;
        operator.max_nesting_depth = 10;
        operator.max_content_size = 10;
        operator.max_xml_depth = 10;
        operator.max_html_elements = 10;

        assert_eq!(values(&own.tightened_by(&operator)), ([10; 10], Some(3)));
        assert_eq!(values(&operator.tightened_by(&own)), ([10; 10], Some(3)));
    }

    #[test]
    fn a_page_cap_on_either_side_applies() {
        let capped = limits(10, Some(7));
        let uncapped = limits(10, None);

        assert_eq!(capped.tightened_by(&uncapped).max_pages, Some(7));
        assert_eq!(uncapped.tightened_by(&capped).max_pages, Some(7));
        assert_eq!(uncapped.tightened_by(&uncapped).max_pages, None);
    }
}
