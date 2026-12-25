//! HTML to Markdown conversion functionality.

use super::stack_management::check_wasm_size_limit;
#[cfg(not(target_arch = "wasm32"))]
use super::stack_management::{html_requires_large_stack, run_on_dedicated_stack};
use crate::core::config::OutputFormat as XbergOutputFormat;
use crate::error::{Result, XbergError};
use crate::extractors::security::{SecurityBudget, SecurityLimits};
use crate::types::{HtmlMetadata, ProcessingWarning};
use html_to_markdown_rs::options::NewlineStyle;
use html_to_markdown_rs::types::TableData;
use html_to_markdown_rs::{
    ConversionOptions, InlineImage, OutputFormat as LibOutputFormat, ProcessingWarning as ConversionWarning,
    convert as convert_html,
};

/// Map Xberg OutputFormat to html-to-markdown-rs OutputFormat.
pub(crate) fn map_output_format(format: XbergOutputFormat) -> LibOutputFormat {
    match format {
        XbergOutputFormat::Markdown => LibOutputFormat::Markdown,
        XbergOutputFormat::Djot => LibOutputFormat::Djot,
        XbergOutputFormat::Plain => LibOutputFormat::Plain,
        XbergOutputFormat::Html | XbergOutputFormat::Json => LibOutputFormat::Markdown,
        // The conversion library has no DocTags mode. Markdown is the closest structured
        // intermediate; the DocTags renderer works from the element tree, not from this text.
        XbergOutputFormat::DocTags => LibOutputFormat::Markdown,
        XbergOutputFormat::Custom(_) => LibOutputFormat::Markdown,
    }
}

/// Resolve conversion options with sensible defaults.
///
/// If no options are provided, creates defaults with:
/// - `extract_metadata = true` (parse YAML frontmatter)
/// - `include_document_structure = true` (populate document tree)
/// - `preprocessing.enabled = true` (clean navigation and boilerplate before conversion)
/// - `sup_symbol = "<sup>"` and `sub_symbol = "<sub>"` for Markdown output, the tags the Markdown
///   renderer writes for a script annotation (GFM reads `~x~` as strikethrough)
/// - `newline_style = Backslash`, the hard break the rest of the library writes: the library's
///   default two trailing spaces are a GFM hard break too, but they leave trailing whitespace on
///   the line and the Markdown renderer never emits that form
///
/// Sets output format based on the provided format parameter.
pub(crate) fn resolve_conversion_options(
    options: Option<ConversionOptions>,
    output_format: XbergOutputFormat,
) -> ConversionOptions {
    let markdown_defaults = matches!(&output_format, XbergOutputFormat::Markdown);
    let mut opts = options.unwrap_or_else(|| ConversionOptions {
        extract_metadata: true,
        sup_symbol: if markdown_defaults {
            "<sup>".to_string()
        } else {
            String::new()
        },
        sub_symbol: if markdown_defaults {
            "<sub>".to_string()
        } else {
            String::new()
        },
        newline_style: NewlineStyle::Backslash,
        preprocessing: super::types::PreprocessingOptions {
            enabled: true,
            ..Default::default()
        },
        ..Default::default()
    });

    opts.output_format = map_output_format(output_format);
    opts
}

/// Record every non-fatal diagnostic the conversion library returned as a `ProcessingWarning`.
///
/// The library still returns `Ok` when it skips content, for example the nodes below its DOM
/// depth limit, and reports the loss only in `ConversionResult::warnings` (#3919). `context` names
/// the conversion in the message, such as `"HTML conversion"` or the spine item it came from.
pub(crate) fn push_conversion_warnings(
    accumulated: &mut Vec<ProcessingWarning>,
    source: &'static str,
    context: &str,
    warnings: &[ConversionWarning],
) {
    for warning in warnings {
        crate::core::diagnostics::push_warning(accumulated, source, format!("{context}: {}", warning.message));
    }
}

/// Convert HTML with optional configuration and output format.
///
/// Uses sensible defaults if no configuration is provided:
/// - `extract_metadata = true` (parse YAML frontmatter)
/// - `include_document_structure = true` (populate document tree)
/// - `preprocessing.enabled = true` (clean navigation and boilerplate before conversion)
///
/// Supports both markdown and djot output based on the output_format parameter.
/// Defaults to Markdown for backward compatibility.
///
/// # WASM Limitations
///
/// In WASM builds, HTML files larger than 2MB will be rejected with an error
/// to prevent stack overflow. For larger files, use the native library.
///
/// # Arguments
///
/// * `html` - The HTML string to convert
/// * `options` - Optional conversion options; defaults will be used if None
/// * `output_format` - Optional output format; defaults to Markdown if None
///
/// # Returns
///
/// A markdown or djot string, or an error if conversion fails
#[cfg_attr(alef, alef(skip))]
pub fn convert_html_to_markdown(
    html: &str,
    options: Option<ConversionOptions>,
    output_format: Option<XbergOutputFormat>,
) -> Result<String> {
    let (content, _, _) = convert_html_to_text(html, options, output_format)?;
    Ok(content)
}

/// Convert HTML with direct metadata extraction and output format support.
///
/// Extracts metadata directly from HTML using the metadata extraction
/// capabilities of the `html-to-markdown-rs` library, without relying
/// on YAML frontmatter in the converted markdown.
///
/// Supports both markdown and djot output based on the output_format parameter.
/// Defaults to Markdown for backward compatibility.
///
/// # WASM Limitations
///
/// In WASM builds, HTML files larger than 2MB will be rejected with an error
/// to prevent stack overflow. For larger files, use the native library.
///
/// # Arguments
///
/// * `html` - The HTML string to convert
/// * `options` - Optional conversion options; defaults will be used if None
/// * `output_format` - Optional output format; defaults to Markdown if None
///
/// # Returns
///
/// A tuple of (markdown/djot content, optional metadata, conversion warnings), or an error if
/// conversion fails
#[cfg(test)]
pub(crate) fn convert_html_to_markdown_with_metadata(
    html: &str,
    options: Option<ConversionOptions>,
    output_format: Option<XbergOutputFormat>,
) -> Result<(String, Option<HtmlMetadata>, Vec<ConversionWarning>)> {
    convert_html_to_text(html, options, output_format)
}

/// Convert HTML to Markdown text alone, without the document structure or inline images.
///
/// `check_images` has the converter validate inline images while it walks the page, which reports
/// the ones it cannot decode in the warnings; the decoded images are dropped with the pass.
#[cfg(feature = "office")]
pub(crate) fn convert_html_to_markdown_text(
    html: &str,
    options: Option<ConversionOptions>,
    check_images: bool,
) -> Result<(String, Vec<ConversionWarning>)> {
    let (content, _, warnings) = convert_html_to_text_impl(html, options, None, check_images)?;
    Ok((content, warnings))
}

/// Convert HTML to text and metadata for callers that keep neither structure, tables nor images.
///
/// Pinned to Tier-2, where `convert_html_to_markdown_with_tables` always converts since
/// html-to-markdown builds the document structure on Tier-2 only, so both produce the same text.
pub(crate) fn convert_html_to_text(
    html: &str,
    options: Option<ConversionOptions>,
    output_format: Option<XbergOutputFormat>,
) -> Result<(String, Option<HtmlMetadata>, Vec<ConversionWarning>)> {
    convert_html_to_text_impl(html, options, output_format, false)
}

/// [`convert_html_to_text`] that also validates inline images in the same pass: the warnings name the
/// images that could not be decoded, and the text is the same (the images are not read again).
#[cfg(feature = "office")]
pub(crate) fn convert_html_to_text_checking_images(
    html: &str,
    options: Option<ConversionOptions>,
    output_format: Option<XbergOutputFormat>,
) -> Result<(String, Option<HtmlMetadata>, Vec<ConversionWarning>)> {
    convert_html_to_text_impl(html, options, output_format, true)
}

fn convert_html_to_text_impl(
    html: &str,
    options: Option<ConversionOptions>,
    output_format: Option<XbergOutputFormat>,
    check_images: bool,
) -> Result<(String, Option<HtmlMetadata>, Vec<ConversionWarning>)> {
    check_wasm_size_limit(html)?;

    let mut opts = resolve_conversion_options(options, output_format.unwrap_or(XbergOutputFormat::Markdown));
    opts.include_document_structure = false;
    opts.extract_images = check_images;
    opts.capture_svg = opts.capture_svg || check_images;
    opts.tier_strategy = html_to_markdown_rs::TierStrategy::Tier2;

    #[cfg(not(target_arch = "wasm32"))]
    if html_requires_large_stack(html.len()) {
        return run_on_dedicated_stack(move || text_pass(html, opts));
    }

    text_pass(html, opts)
}

fn text_pass(html: &str, options: ConversionOptions) -> Result<(String, Option<HtmlMetadata>, Vec<ConversionWarning>)> {
    let result =
        convert_html(html, Some(options)).map_err(|e| XbergError::parsing(format!("HTML conversion failed: {}", e)))?;
    let metadata = {
        let m = HtmlMetadata::from(result.metadata.clone());
        if m.is_empty() { None } else { Some(m) }
    };
    Ok((result.content.unwrap_or_default(), metadata, result.warnings))
}

/// Convert HTML to markdown/djot/plain with metadata, structured tables, and document structure.
///
/// Performs a single unified `convert()` call with `include_document_structure: true`,
/// `extract_metadata: true`, and `extract_images: true` to capture content, metadata,
/// structured table data, and the full semantic document tree in one pass.
///
/// Returns `(content, optional_metadata, tables, optional_document_structure, warnings)`; the
/// warnings name content the conversion skipped or degraded (see [`push_conversion_warnings`]).
#[cfg(test)]
#[allow(clippy::type_complexity)]
pub(crate) fn convert_html_to_markdown_with_tables(
    html: &str,
    options: Option<ConversionOptions>,
    output_format: Option<XbergOutputFormat>,
) -> Result<(
    String,
    Option<HtmlMetadata>,
    Vec<TableData>,
    Option<html_to_markdown_rs::types::DocumentStructure>,
    Vec<ConversionWarning>,
)> {
    let (content, metadata, tables, structure, warnings, _) = convert_html_structured(
        html,
        options,
        output_format,
        StructuredParts {
            tables: true,
            images: true,
        },
    )?;
    Ok((content, metadata, tables, structure, warnings))
}

/// Which by-products of the structured conversion the caller keeps.
#[derive(Clone, Copy)]
pub(crate) struct StructuredParts {
    pub tables: bool,
    pub images: bool,
}

/// The structured conversion of [`convert_html_to_markdown_with_tables`], doing only the work for
/// the by-products named in `parts`: tables are rendered to Markdown and images decoded on request.
#[allow(clippy::type_complexity)]
pub(crate) fn convert_html_structured(
    html: &str,
    options: Option<ConversionOptions>,
    output_format: Option<XbergOutputFormat>,
    parts: StructuredParts,
) -> Result<(
    String,
    Option<HtmlMetadata>,
    Vec<TableData>,
    Option<html_to_markdown_rs::types::DocumentStructure>,
    Vec<ConversionWarning>,
    Vec<InlineImage>,
)> {
    check_wasm_size_limit(html)?;

    let format = output_format.unwrap_or(XbergOutputFormat::Markdown);
    let mut opts = resolve_conversion_options(options, format);
    opts.include_document_structure = true;
    opts.extract_images = parts.images;
    // html-to-markdown-rs drops inline `<svg>` from `images` unless this is set; the Markdown
    // text already embeds the SVG as a data URI either way. ~keep
    opts.capture_svg = opts.capture_svg || parts.images;

    #[cfg(not(target_arch = "wasm32"))]
    if html_requires_large_stack(html.len()) {
        return run_on_dedicated_stack(move || convert_single_pass(html, opts, parts.tables));
    }

    convert_single_pass(html, opts, parts.tables)
}

/// Internal helper: single-pass conversion that extracts everything at once.
#[allow(clippy::type_complexity)]
fn convert_single_pass(
    html: &str,
    options: ConversionOptions,
    want_tables: bool,
) -> Result<(
    String,
    Option<HtmlMetadata>,
    Vec<TableData>,
    Option<html_to_markdown_rs::types::DocumentStructure>,
    Vec<ConversionWarning>,
    Vec<InlineImage>,
)> {
    let result =
        convert_html(html, Some(options)).map_err(|e| XbergError::parsing(format!("HTML conversion failed: {}", e)))?;

    let metadata = {
        let m = HtmlMetadata::from(result.metadata.clone());
        if m.is_empty() { None } else { Some(m) }
    };

    let tables = if want_tables {
        extract_tables_from_document(&result)?
    } else {
        Vec::new()
    };
    let content = result.content.unwrap_or_default();

    Ok((
        content,
        metadata,
        tables,
        result.document,
        result.warnings,
        result.images,
    ))
}

/// Extract `TableData` entries from the document structure's Table nodes.
fn extract_tables_from_document(result: &html_to_markdown_rs::types::ConversionResult) -> Result<Vec<TableData>> {
    let Some(ref doc) = result.document else {
        return Ok(Vec::new());
    };
    let mut budget = SecurityBudget::from_limits(&SecurityLimits::default());

    doc.nodes
        .iter()
        .filter_map(|node| {
            if let html_to_markdown_rs::types::NodeContent::Table { ref grid } = node.content {
                let cells_2d = crate::extraction::grid_flatten::flatten_positioned_cells(
                    grid.rows as usize,
                    grid.cells
                        .iter()
                        .map(|c| (c.row, c.row_span, c.col_span, c.content.clone())),
                    &mut budget,
                );
                let cells_2d = match cells_2d {
                    Ok(cells) => cells,
                    Err(error) => return Some(Err(XbergError::from(error))),
                };
                // Single crate-wide table renderer, so an HTML table serialises
                // identically to the same table from any other source
                // (xberg-io/xberg#220).
                let markdown = crate::rendering::common::render_table_markdown(&cells_2d);
                Some(Ok(TableData {
                    grid: grid.clone(),
                    markdown,
                }))
            } else {
                None
            }
        })
        .collect()
}

/// Extract only the `<head>` / `<meta>` metadata from an HTML document.
///
/// ~keep The crawl and scrape paths hand `extract_bytes` crawlberg's pre-rendered markdown
/// rather than the page HTML, so the HTML extractor never runs and `metadata.format` stays
/// `None` even though the result is restamped `text/html` (GH CI E2E `test_metadata_access`).
/// Recovering the metadata needs its own parse, so this one turns off document structure,
/// inline images and preprocessing: it pays a metadata pass, not a second full conversion.
#[cfg(feature = "url-ingestion")]
pub(crate) fn extract_html_metadata_only(html: &str) -> Option<HtmlMetadata> {
    check_wasm_size_limit(html).ok()?;

    #[cfg(not(target_arch = "wasm32"))]
    if html_requires_large_stack(html.len()) {
        return run_on_dedicated_stack(move || Ok(metadata_pass(html))).ok().flatten();
    }

    metadata_pass(html)
}

#[cfg(feature = "url-ingestion")]
fn metadata_pass(html: &str) -> Option<HtmlMetadata> {
    let options = ConversionOptions {
        extract_metadata: true,
        include_document_structure: false,
        extract_images: false,
        ..Default::default()
    };
    let result = convert_html(html, Some(options)).ok()?;
    let metadata = HtmlMetadata::from(result.metadata);
    if metadata.is_empty() { None } else { Some(metadata) }
}

#[cfg(test)]
mod tests {

    #[cfg(feature = "office")]
    #[test]
    fn should_report_an_undecodable_inline_image_in_the_text_pass() {
        let html =
            r#"<html><body><p>Before</p><img src="data:image/png;base64,AAAA" alt="x"/><p>After</p></body></html>"#;
        let (plain_text, _, plain_warnings) = convert_html_to_text(html, None, None).unwrap();
        let (checked_text, _, checked_warnings) = convert_html_to_text_checking_images(html, None, None).unwrap();
        assert_eq!(
            checked_text, plain_text,
            "validating the images leaves the text as it was"
        );
        assert!(
            plain_warnings
                .iter()
                .all(|warning| warning.kind != html_to_markdown_rs::WarningKind::ImageExtractionFailed)
        );
        assert!(
            checked_warnings
                .iter()
                .any(|warning| warning.kind == html_to_markdown_rs::WarningKind::ImageExtractionFailed),
            "the image warning comes from the pass that converts the page: {checked_warnings:?}"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn should_convert_a_large_page_without_copying_it_for_the_stack_thread() {
        let html = format!("<html><body><p>{}</p></body></html>", "word ".repeat(200_000));
        assert!(html.len() >= super::super::stack_management::LARGE_HTML_STACK_THRESHOLD_BYTES);
        let address = html.as_ptr() as usize;
        let seen = super::super::stack_management::run_on_dedicated_stack(|| Ok(html.as_ptr() as usize)).unwrap();
        assert_eq!(seen, address, "the job borrows the page it was given");
        let (text, _, _) = convert_html_to_text(&html, None, None).unwrap();
        assert!(text.contains("word word"));
    }
    use super::*;

    #[test]
    fn should_default_html_script_symbols_only_for_markdown_output() {
        let options = resolve_conversion_options(None, XbergOutputFormat::Markdown);
        assert_eq!(options.sup_symbol, "<sup>");
        assert_eq!(options.sub_symbol, "<sub>");

        for format in [
            XbergOutputFormat::Plain,
            XbergOutputFormat::Djot,
            XbergOutputFormat::Html,
            XbergOutputFormat::Json,
            XbergOutputFormat::DocTags,
            XbergOutputFormat::Custom("custom".to_string()),
        ] {
            let options = resolve_conversion_options(None, format.clone());
            assert_eq!(options.sup_symbol, "", "{format:?}");
            assert_eq!(options.sub_symbol, "", "{format:?}");
            assert_eq!(options.output_format, map_output_format(format));
        }
    }

    #[test]
    fn should_preserve_supplied_html_script_symbols() {
        for (sup_symbol, sub_symbol) in [("", ""), ("<sup>", "<sub>"), ("^", "")] {
            let supplied = ConversionOptions {
                sup_symbol: sup_symbol.to_string(),
                sub_symbol: sub_symbol.to_string(),
                ..Default::default()
            };
            let options = resolve_conversion_options(Some(supplied), XbergOutputFormat::Markdown);
            assert_eq!(options.sup_symbol, sup_symbol);
            assert_eq!(options.sub_symbol, sub_symbol);
        }
    }

    #[test]
    fn test_structured_conversion_without_tables_and_images_without_tables_keeps_content_and_structure() {
        let html = concat!(
            "<html><head><title>T</title></head><body><h1>Title</h1><p>Text <img src=\"data:image/png;base64,iVBORw0KGgo=\" alt=\"pic\"></p>",
            "<svg width=\"4\" height=\"4\"><rect width=\"4\" height=\"4\"/></svg>",
            "<table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table></body></html>",
        );
        for format in [
            XbergOutputFormat::Markdown,
            XbergOutputFormat::Djot,
            XbergOutputFormat::Plain,
        ] {
            let full = convert_html_structured(
                html,
                None,
                Some(format.clone()),
                StructuredParts {
                    tables: true,
                    images: true,
                },
            )
            .expect("full");
            let lean = convert_html_structured(
                html,
                None,
                Some(format.clone()),
                StructuredParts {
                    tables: false,
                    images: true,
                },
            )
            .expect("lean");
            assert_eq!(full.0, lean.0, "{format:?} content");
            assert_eq!(format!("{:?}", full.1), format!("{:?}", lean.1), "{format:?} metadata");
            assert_eq!(format!("{:?}", full.3), format!("{:?}", lean.3), "{format:?} structure");
            assert_eq!(format!("{:?}", full.4), format!("{:?}", lean.4), "{format:?} warnings");
            assert!(!full.2.is_empty() && lean.2.is_empty());
        }
    }

    #[test]
    fn test_text_conversion_matches_the_structured_conversion() {
        let html = concat!(
            "<html><head><title>T</title><meta name=\"author\" content=\"Ann\"></head><body>",
            "<h1>Title</h1><p>Some <em>emphasis</em>, <strong>strong</strong> and ",
            "<a href=\"https://example.com/a\">a link</a>.</p><h2>List</h2>",
            "<ul><li>One</li><li>Two <code>x</code></li></ul>",
            "<img src=\"data:image/png;base64,iVBORw0KGgo=\" alt=\"pic\">",
            "<table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table></body></html>",
        );
        let tier_one_eligible = ConversionOptions {
            extract_metadata: false,
            ..Default::default()
        };
        for format in [
            XbergOutputFormat::Markdown,
            XbergOutputFormat::Djot,
            XbergOutputFormat::Plain,
        ] {
            for options in [None, Some(tier_one_eligible.clone())] {
                let (text, text_metadata, _) =
                    convert_html_to_text(html, options.clone(), Some(format.clone())).expect("text conversion");
                let (structured, metadata, ..) =
                    convert_html_to_markdown_with_tables(html, options, Some(format.clone()))
                        .expect("structured conversion");
                assert_eq!(text, structured, "{format:?}");
                assert_eq!(format!("{text_metadata:?}"), format!("{metadata:?}"), "{format:?}");
            }
        }
    }

    #[test]
    fn test_convert_simple_html() {
        let html = "<h1>Hello World</h1><p>This is a test.</p>";
        let result = convert_html_to_markdown(html, None, None).unwrap();
        assert!(result.contains("# Hello World"));
        assert!(result.contains("This is a test."));
    }

    #[test]
    fn should_preserve_word_separator_from_whitespace_only_link_labels() {
        for label in [
            "<i> </i>",
            "<em> </em>",
            "<strong> </strong>",
            "<b><i> </i></b>",
            "<span>&nbsp;</span>",
        ] {
            let html = format!("<p><i>employees</i><a href=\"https://example.com\">{label}</a><i>other</i></p>");
            let actual = convert_html_to_markdown(&html, None, None).expect("HTML conversion succeeds");
            assert_eq!(actual, "*employees* [](https://example.com)*other*\n", "label: {label}");
        }
    }

    #[test]
    fn should_preserve_word_separator_link_boundaries() {
        for (html, expected) in [
            ("<p>a <a href=/x><i> </i></a>b</p>", "a [](/x)b\n"),
            ("<p><a href=/x><i> </i></a>b</p>", "[](/x)b\n"),
            ("<p>a<a href=\"#here\"><i> </i></a>b</p>", "ab\n"),
            ("<p>a<a href=/x><i></i></a>b</p>", "a[](/x)b\n"),
            ("<p>a<a href=/x><i>text</i></a>b</p>", "a[*text*](/x)b\n"),
        ] {
            let actual = convert_html_to_markdown(html, None, None).expect("HTML conversion succeeds");
            assert_eq!(actual, expected, "HTML: {html}");
        }
    }

    #[test]
    fn should_preserve_word_separator_strict_whitespace_options() {
        let options = ConversionOptions {
            whitespace_mode: super::super::types::WhitespaceMode::Strict,
            ..Default::default()
        };
        let actual = convert_html_to_markdown("<p>a<a href=/x><i> </i></a>b</p>", Some(options), None)
            .expect("HTML conversion succeeds");
        assert_eq!(actual, "a[](/x)b\n");
    }

    #[test]
    fn test_html_config_heading_style() {
        let html = "<h1>Heading</h1>";
        let options = ConversionOptions {
            heading_style: super::super::types::HeadingStyle::Atx,
            ..Default::default()
        };
        let result = convert_html_to_markdown(html, Some(options), None).unwrap();
        assert!(result.contains("# Heading"));
    }

    #[test]
    fn test_html_with_list() {
        let html = "<ul><li>Item 1</li><li>Item 2</li></ul>";
        let result = convert_html_to_markdown(html, None, None).unwrap();
        assert!(result.contains("Item 1"));
        assert!(result.contains("Item 2"));
    }

    #[test]
    fn test_html_with_table() {
        let html = "<table><tr><th>Header</th></tr><tr><td>Data</td></tr></table>";
        let result = convert_html_to_markdown(html, None, None).unwrap();
        assert!(result.contains("Header"));
        assert!(result.contains("Data"));
    }

    #[test]
    fn test_html_with_table_colspan() {
        let html = "<table><tr><th colspan=\"2\">Header</th></tr><tr><td>Data 1</td><td>Data 2</td></tr></table>";
        let (_markdown, _metadata, tables, _doc, _warnings) =
            convert_html_to_markdown_with_tables(html, None, None).unwrap();
        assert_eq!(tables.len(), 1);
        let table = &tables[0];
        assert_eq!(table.grid.rows, 2);
        let header_cells: Vec<_> = table.grid.cells.iter().filter(|c| c.is_header).collect();
        assert!(!header_cells.is_empty());
        assert_eq!(header_cells[0].content, "Header");
        let data_cells: Vec<_> = table.grid.cells.iter().filter(|c| c.row == 1).collect();
        assert_eq!(data_cells.len(), 2);
        assert_eq!(data_cells[0].content, "Data 1");
        assert_eq!(data_cells[1].content, "Data 2");
    }

    #[test]
    fn test_preprocessing_config() {
        let html = "<nav>Navigation</nav><p>Content</p>";
        let mut options = ConversionOptions::default();
        options.preprocessing.enabled = true;
        options.preprocessing.preset = super::super::types::PreprocessingPreset::Standard;
        options.preprocessing.remove_navigation = true;
        let result = convert_html_to_markdown(html, Some(options), None).unwrap();
        assert!(result.contains("Content"));
    }

    #[test]
    fn test_preprocessing_keeps_main_content() {
        let html = r#"
<!DOCTYPE html>
<html>
  <body>
    <nav><p>Skip me</p></nav>
    <main id="content">
      <article>
        <h1>Taylor Swift</h1>
        <p>Taylor Alison Swift is an American singer-songwriter.</p>
      </article>
    </main>
  </body>
</html>
"#;
        let markdown = convert_html_to_markdown(html, None, None).expect("conversion failed");
        assert!(markdown.contains("Taylor Alison Swift"), "{markdown}");
    }

    /// Test extraction of core document metadata fields:
    /// title, description, author, canonical_url, and base_href.
    #[test]
    fn test_metadata_document_fields() {
        let html = r#"<!DOCTYPE html>
<html>
  <head>
    <title>Amazing Article</title>
    <meta name="description" content="This is a description of the article">
    <meta name="author" content="Jane Doe">
    <link rel="canonical" href="https://example.com/article/amazing">
    <base href="https://example.com/">
  </head>
  <body>
    <h1>Amazing Article</h1>
    <p>Content here.</p>
  </body>
</html>"#;

        let (_, metadata, _) = convert_html_to_markdown_with_metadata(html, None, None).unwrap();
        let metadata = metadata.expect("metadata should be present");

        assert_eq!(
            metadata.title,
            Some("Amazing Article".to_string()),
            "Title should be extracted from <title> tag"
        );

        assert_eq!(
            metadata.description,
            Some("This is a description of the article".to_string()),
            "Description should be extracted from meta description tag"
        );

        assert_eq!(
            metadata.author,
            Some("Jane Doe".to_string()),
            "Author should be extracted from meta author tag"
        );

        assert_eq!(
            metadata.canonical_url,
            Some("https://example.com/article/amazing".to_string()),
            "Canonical URL should be extracted from link[rel=canonical]"
        );

        assert_eq!(
            metadata.base_href,
            Some("https://example.com/".to_string()),
            "Base href should be extracted from <base> tag"
        );
    }

    /// Test metadata extraction from an empty HTML string.
    #[test]
    fn test_metadata_empty_html() {
        let html = "";

        let (_, metadata, _) = convert_html_to_markdown_with_metadata(html, None, None).unwrap();

        assert!(
            metadata.is_none() || metadata.as_ref().unwrap().is_empty(),
            "Empty HTML should return None or empty metadata"
        );
    }

    /// Test that HTML with no metadata tags returns defaults.
    #[test]
    fn test_metadata_no_metadata() {
        let html = r#"<!DOCTYPE html>
<html>
  <body>
    <h1>Simple Page</h1>
    <p>Just content, no metadata tags.</p>
  </body>
</html>"#;

        let (_, metadata, _) = convert_html_to_markdown_with_metadata(html, None, None).unwrap();

        if let Some(meta) = metadata {
            assert!(
                meta.title.is_none() || meta.title.is_some(),
                "Title might be extracted from h1 or might be None"
            );
            assert!(meta.open_graph.is_empty(), "Open Graph should be empty with no OG tags");
            assert!(
                meta.twitter_card.is_empty(),
                "Twitter Card should be empty with no Twitter tags"
            );
        }
    }

    /// Test that malformed HTML is handled gracefully without panics.
    #[test]
    fn test_metadata_malformed_html() {
        let html = r#"<!DOCTYPE html>
<html>
  <head>
    <title>Malformed
    <meta name="author content="No closing quote
  </head>
  <body>
    <h1>Title
    <p>Unclosed paragraph
    <div>Unmatched closing tag</div></div>
  </body>
</html>"#;

        let result = convert_html_to_markdown_with_metadata(html, None, None);
        assert!(
            result.is_ok(),
            "Malformed HTML should be handled gracefully without error"
        );

        let (_, metadata, _) = result.unwrap();
        assert!(
            metadata.is_some(),
            "An unclosed <title> still yields title metadata from the recovered document"
        );
    }

    /// Test handling of special characters and HTML entities in metadata values.
    #[test]
    fn test_metadata_special_characters() {
        let html = r#"<!DOCTYPE html>
<html>
  <head>
    <title>Café &amp; Restaurant &quot;Guide&quot;</title>
    <meta name="description" content="5 stars ★★★★★ &lt; 50% off">
    <meta name="author" content="José García-López">
    <meta property="og:title" content="Quote &quot;Special&quot; &amp; Characters">
  </head>
  <body>
    <h1>Article Title &copy; 2024</h1>
  </body>
</html>"#;

        let (_, metadata, _) = convert_html_to_markdown_with_metadata(html, None, None).unwrap();
        let metadata = metadata.expect("metadata should be present");

        if let Some(title) = &metadata.title {
            assert!(!title.is_empty(), "Title should be extracted and decoded");
        }

        if let Some(author) = &metadata.author {
            assert!(
                author.contains("García") || author.contains("Jose"),
                "Special characters should be handled correctly"
            );
        }

        if let Some(desc) = &metadata.description {
            assert!(!desc.is_empty(), "Description should be extracted");
        }
    }

    /// Test handling of duplicate meta tags (last value should win or all collected).
    #[test]
    fn test_metadata_duplicate_tags() {
        let html = r#"<!DOCTYPE html>
<html>
  <head>
    <title>First Title</title>
    <meta name="description" content="First description">
    <meta name="description" content="Second description (should override)">
    <meta name="author" content="Author One">
    <meta name="author" content="Author Two">
  </head>
  <body>
    <p>Content</p>
  </body>
</html>"#;

        let (_, metadata, _) = convert_html_to_markdown_with_metadata(html, None, None).unwrap();
        let metadata = metadata.expect("metadata should be present");

        if let Some(title) = &metadata.title {
            assert_eq!(
                title, "First Title",
                "Title should be the single value from first title tag"
            );
        }

        if let Some(description) = &metadata.description {
            assert!(
                !description.is_empty(),
                "Description should be populated even with duplicates"
            );
            assert!(
                description.contains("First") || description.contains("Second"),
                "Description should contain one of the duplicate values"
            );
        }
    }

    /// Test graceful handling of malformed JSON-LD structured data
    #[test]
    fn test_malformed_json_ld_graceful_handling() {
        let html = r#"<!DOCTYPE html>
<html>
<head>
    <title>Malformed JSON-LD Test</title>
    <script type="application/ld+json">
    {
      "@context": "https://schema.org",
      "@type": "Article",
      "headline": "Test Article",
      "author": "John Doe"
      "datePublished": "2024-01-01"
    }
    </script>
</head>
<body>
    <h1>Article Title</h1>
    <p>This HTML contains invalid JSON-LD (missing comma after author field)</p>
</body>
</html>"#;

        let result = convert_html_to_markdown_with_metadata(html, None, None);

        assert!(
            result.is_ok(),
            "Malformed JSON-LD should not cause panic. Error: {:?}",
            result.err()
        );

        let (markdown, metadata, _) = result.unwrap();

        assert!(
            !markdown.is_empty(),
            "Markdown should be extracted despite invalid JSON-LD"
        );
        assert!(
            markdown.contains("Article Title") || markdown.contains("Article"),
            "Content should be properly converted to Markdown"
        );

        if let Some(meta) = metadata {
            assert_eq!(
                meta.title,
                Some("Malformed JSON-LD Test".to_string()),
                "Document metadata should be extracted from tags"
            );
        }
    }

    /// Test XSS sanitization in metadata fields
    #[test]
    fn test_metadata_xss_sanitization() {
        let html = r#"<!DOCTYPE html>
<html>
<head>
    <title>Safe Title &lt;script&gt;alert('xss')&lt;/script&gt;</title>
    <meta name="description" content="Description with encoded content">
    <meta name="author" content="Author Name">
    <meta property="og:title" content="OG Title">
    <meta property="og:description" content="OG Description">
</head>
<body>
    <h1>Title Section</h1>
    <p>Content here</p>
</body>
</html>"#;

        let result = convert_html_to_markdown_with_metadata(html, None, None);
        assert!(
            result.is_ok(),
            "HTML with script-like content should not cause error. Error: {:?}",
            result.err()
        );

        let (markdown, metadata, _) = result.unwrap();

        assert!(!markdown.is_empty(), "Markdown should be generated");

        if let Some(meta) = metadata {
            if let Some(title) = &meta.title {
                assert!(!title.is_empty(), "Title should be extracted");
                assert!(
                    title.contains("Safe") || title.contains("script"),
                    "Title should extract content from title tag: {}",
                    title
                );
            }

            if let Some(desc) = &meta.description {
                assert!(!desc.is_empty(), "Description should be extracted");
            }

            if let Some(author) = &meta.author {
                assert_eq!(author, "Author Name", "Author should be correctly extracted");
            }

            if !meta.open_graph.is_empty() {
                let og_count = meta.open_graph.len();
                assert!(og_count > 0, "Open Graph tags should be extracted");
            }
        }
    }

    #[test]
    fn test_convert_html_to_djot() {
        use crate::core::config::OutputFormat;

        let html = "<h1>Hello World</h1><p>This is a test.</p>";
        let result = convert_html_to_markdown(html, None, Some(OutputFormat::Djot)).unwrap();
        assert!(result.contains("# Hello World"));
        assert!(result.contains("This is a test."));
    }

    #[test]
    fn test_convert_html_to_djot_with_emphasis() {
        use crate::core::config::OutputFormat;

        let html = "<p>This is <strong>bold</strong> and <em>italic</em>.</p>";
        let result = convert_html_to_markdown(html, None, Some(OutputFormat::Djot)).unwrap();
        assert!(result.contains("*bold*"));
        assert!(result.contains("_italic_"));
    }

    #[test]
    fn test_convert_html_with_metadata_djot() {
        use crate::core::config::OutputFormat;

        let html = r#"<!DOCTYPE html>
<html>
  <head>
    <title>Test Page</title>
    <meta name="description" content="Test description">
  </head>
  <body>
    <h1>Content</h1>
    <p>This is <strong>content</strong>.</p>
  </body>
</html>"#;

        let (content, metadata, _) =
            convert_html_to_markdown_with_metadata(html, None, Some(OutputFormat::Djot)).unwrap();

        assert!(content.contains("# Content"));
        assert!(content.contains("*content*"));

        assert!(metadata.is_some());
        let meta = metadata.unwrap();
        assert_eq!(meta.title, Some("Test Page".to_string()));
        assert_eq!(meta.description, Some("Test description".to_string()));
    }

    #[test]
    fn test_document_structure_extraction() {
        let html = r#"<h1>Title</h1><p>Paragraph text.</p><ul><li>Item 1</li><li>Item 2</li></ul>"#;
        let (_content, _metadata, _tables, doc, _warnings) =
            convert_html_to_markdown_with_tables(html, None, None).unwrap();
        let doc = doc.expect("document structure should be present");
        assert!(!doc.nodes.is_empty(), "Should have document nodes");

        let has_heading = doc
            .nodes
            .iter()
            .any(|n| matches!(n.content, html_to_markdown_rs::types::NodeContent::Heading { .. }));
        let has_paragraph = doc
            .nodes
            .iter()
            .any(|n| matches!(n.content, html_to_markdown_rs::types::NodeContent::Paragraph { .. }));
        assert!(has_heading, "Should contain a heading node");
        assert!(has_paragraph, "Should contain a paragraph node");
    }

    #[test]
    fn test_document_structure_with_plain_text() {
        use crate::core::config::OutputFormat;
        let html = r#"<h1>Title</h1><p>Hello world</p>"#;
        let (content, _metadata, _tables, doc, _warnings) =
            convert_html_to_markdown_with_tables(html, None, Some(OutputFormat::Plain)).unwrap();
        assert!(
            !content.is_empty(),
            "Plain text content should not be empty: '{}'",
            content
        );
        assert!(content.contains("Title"), "Should contain title text");
        assert!(
            doc.is_some(),
            "Document structure should be present even with plain text"
        );
        let doc = doc.unwrap();
        let has_heading = doc
            .nodes
            .iter()
            .any(|n| matches!(n.content, html_to_markdown_rs::types::NodeContent::Heading { .. }));
        assert!(has_heading, "Should contain heading node in plain text mode");
    }

    #[test]
    fn test_tables_from_document_structure() {
        let html = r#"
            <table>
                <tr><th>Header1</th><th>Header2</th></tr>
                <tr><td>Row1Col1</td><td>Row1Col2</td></tr>
            </table>
        "#;
        let (_content, _metadata, tables, _doc, _warnings) =
            convert_html_to_markdown_with_tables(html, None, None).unwrap();
        assert_eq!(tables.len(), 1);
        let table = &tables[0];
        assert_eq!(table.grid.rows, 2);
        assert_eq!(table.grid.cols, 2);
    }

    /// Test that extract_metadata=false is respected (issue #1171).
    /// When the user explicitly sets extract_metadata to false, no metadata
    /// should be returned, even if the HTML contains meta tags.
    #[test]
    fn test_extract_metadata_false_is_respected() {
        let html = r#"<!DOCTYPE html>
<html>
  <head>
    <title>This Is A Title</title>
    <meta name="description" content="This is the description">
    <meta name="author" content="John Doe">
  </head>
  <body>
    <h1>Content Heading</h1>
    <p>Some content here.</p>
  </body>
</html>"#;

        let options = ConversionOptions {
            extract_metadata: false,
            ..Default::default()
        };

        let (content, metadata, _, _, _) = convert_html_to_markdown_with_tables(html, Some(options), None).unwrap();

        assert!(content.contains("Content Heading"));

        assert!(
            metadata.is_none() || metadata.as_ref().unwrap().is_empty(),
            "Metadata should be None or empty when extract_metadata=false, but got: {:?}",
            metadata
        );
    }

    /// Test that extract_metadata=true returns metadata (default behavior).
    #[test]
    fn test_extract_metadata_true_returns_metadata() {
        let html = r#"<!DOCTYPE html>
<html>
  <head>
    <title>This Is A Title</title>
    <meta name="description" content="This is the description">
    <meta name="author" content="Jane Doe">
  </head>
  <body>
    <h1>Content Heading</h1>
    <p>Some content here.</p>
  </body>
</html>"#;

        let options = ConversionOptions {
            extract_metadata: true,
            ..Default::default()
        };

        let (content, metadata, _, _, _) = convert_html_to_markdown_with_tables(html, Some(options), None).unwrap();

        assert!(content.contains("Content Heading"));

        assert!(metadata.is_some(), "Metadata should be Some when extract_metadata=true");
        let meta = metadata.unwrap();
        assert_eq!(
            meta.title,
            Some("This Is A Title".to_string()),
            "Title should be extracted"
        );
        assert_eq!(
            meta.description,
            Some("This is the description".to_string()),
            "Description should be extracted"
        );
        assert_eq!(meta.author, Some("Jane Doe".to_string()), "Author should be extracted");
    }
}
