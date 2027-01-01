//! EPUB content extraction and text processing.
//!
//! Handles extraction of text content from XHTML files in spine order.
//!
//! For `OutputFormat::Plain`, this uses direct XML tree traversal to avoid lossy conversions.
//! For `OutputFormat::Markdown` / `OutputFormat::Djot`, this converts XHTML through the HTML
//! conversion pipeline so structural elements (like headings) are preserved.

use crate::extraction::package::Package;
use crate::security::SecurityBudget;
use crate::types::ProcessingWarning;
use ahash::AHashSet;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::io::Cursor;

use super::metadata::{EpubPackageDocument, EpubSpineItem, ManifestItem};
use super::parsing::read_file_from_zip;

const EPUB_NAMESPACE: &str = "http://www.idpf.org/2007/ops";
pub(super) const XHTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";
pub(super) const MATHML_NAMESPACE: &str = "http://www.w3.org/1998/Math/MathML";

#[derive(Debug, Clone)]
/// A resolved XHTML spine document prepared for EPUB extraction.
///
/// The stored XHTML is sanitized so all downstream extraction paths see the
/// same body content: packaging prelude is removed, and specialized navigation
/// sections are stripped when they should not surface in extracted text.
pub(super) struct EpubSpineDocument {
    pub(super) file_path: String,
    pub(super) xhtml: String,
    /// This spine member can supply an object but contributed no parent text or image.
    pub(super) objects_only: bool,
}

struct ResolvedSpineDocument {
    file_path: String,
    idref: String,
    navigation_candidate: bool,
}

struct SpineReadContext<'a> {
    limits: &'a crate::security::SecurityLimits,
    cancel: Option<&'a crate::cancellation::CancellationToken>,
    depth_limit: usize,
    html_cap: &'a mut crate::extraction::html::HtmlElementCap,
    warnings: &'a mut Vec<ProcessingWarning>,
    strict_parse: bool,
}

fn push_epub_warning(warnings: &mut Vec<ProcessingWarning>, message: String) {
    warnings.push(ProcessingWarning {
        source: std::borrow::Cow::Borrowed("epub"),
        message: std::borrow::Cow::Owned(message),
    });
}

fn resolve_spine_document(
    package: &EpubPackageDocument,
    spine_item: &EpubSpineItem,
) -> Result<ResolvedSpineDocument, String> {
    let source_item = package
        .manifest
        .get(&spine_item.idref)
        .ok_or_else(|| format!("Spine item '{}' references a missing manifest entry", spine_item.idref))?;
    let render_item = resolve_renderable_manifest_item(package, &spine_item.idref).map_err(|error| {
        format!(
            "Skipping spine item '{}' (href '{}'): {}",
            spine_item.idref, source_item.raw_href, error
        )
    })?;
    let file_path = render_item.resolved_path().map_err(|message| {
        format!(
            "Skipping spine item '{}' (href '{}'): unsafe manifest href: {}",
            spine_item.idref, render_item.raw_href, message
        )
    })?;
    let navigation_candidate = source_item.is_nav()
        || render_item.is_nav()
        || source_item
            .path
            .as_deref()
            .is_some_and(|path| package.is_guide_toc_candidate_path(path))
        || render_item
            .path
            .as_deref()
            .is_some_and(|path| package.is_guide_toc_candidate_path(path));
    Ok(ResolvedSpineDocument {
        file_path: file_path.to_owned(),
        idref: spine_item.idref.clone(),
        navigation_candidate,
    })
}

fn read_spine_document(
    package_reader: &mut Package<Cursor<&[u8]>>,
    resolved: ResolvedSpineDocument,
    context: &mut SpineReadContext<'_>,
) -> crate::Result<Option<EpubSpineDocument>> {
    let raw_xhtml = match read_file_from_zip(package_reader, &resolved.file_path) {
        Ok(raw_xhtml) => raw_xhtml,
        Err(error @ (crate::XbergError::Security { .. } | crate::XbergError::Cancelled)) => return Err(error),
        Err(error) => {
            let message = format!(
                "Failed to read body spine item '{}' (idref '{}') from EPUB archive: {}",
                resolved.file_path, resolved.idref, error
            );
            if context.strict_parse {
                return Err(crate::XbergError::Parsing {
                    message,
                    source: Some(Box::new(error)),
                });
            }
            push_epub_warning(context.warnings, message);
            return Ok(None);
        }
    };
    let normalized_xhtml = normalize_xhtml(&raw_xhtml);
    // Charged before any parse of the member (depth scan, head and navigation stripping), and for
    // members dropped later as navigation or empty, since each of those builds a tree too.
    context.html_cap.charge(&normalized_xhtml)?;
    if nesting_depth_exceeds(&normalized_xhtml, context.depth_limit) {
        push_epub_warning(
            context.warnings,
            format!(
                "Spine item '{}' is nested deeper than {} elements; only its plain text was kept",
                resolved.file_path, context.depth_limit
            ),
        );
        let body = normalized_xhtml
            .find("<body")
            .or_else(|| normalized_xhtml.find("<BODY"))
            .map_or(normalized_xhtml.as_str(), |start| &normalized_xhtml[start..]);
        let text = strip_html_tags(body);
        return Ok((!text.is_empty()).then(|| EpubSpineDocument {
            file_path: resolved.file_path,
            objects_only: false,
            xhtml: format!("<html><body><p>{}</p></body></html>", html_escape::encode_text(&text)),
        }));
    }
    let render_xhtml = strip_embedded_media_elements(&strip_specialized_navigation_sections(&strip_document_head(
        &normalized_xhtml,
    )));
    if resolved.navigation_candidate && looks_like_navigation_document(&render_xhtml) {
        return Ok(None);
    }
    let mut gate_budget = SecurityBudget::from_limits(context.limits).with_cancel(context.cancel);
    let chapter = extract_text_from_xhtml_reporting(&render_xhtml, &mut gate_budget);
    if let Some(error) = chapter.parse_error {
        push_epub_warning(
            context.warnings,
            format!(
                "Spine item '{}' is not well-formed XML ({}); its text was recovered by stripping tags",
                resolved.file_path, error
            ),
        );
    }
    let objects_only = chapter.text.is_empty() && !has_image_markup(&render_xhtml);
    if objects_only && !render_xhtml.contains("object") {
        return Ok(None);
    }
    Ok(Some(EpubSpineDocument {
        file_path: resolved.file_path,
        xhtml: render_xhtml,
        objects_only,
    }))
}

/// Read the selected body documents. Unavailable spine items produce warnings in
/// default mode and fail the EPUB in strict mode.
pub(super) fn read_body_documents(
    package_reader: &mut Package<Cursor<&[u8]>>,
    package: &EpubPackageDocument,
    encrypted_members: &std::collections::BTreeSet<String>,
    limits: &crate::security::SecurityLimits,
    cancel: Option<&crate::cancellation::CancellationToken>,
    strict_parse: bool,
) -> crate::Result<(Vec<EpubSpineDocument>, Vec<ProcessingWarning>)> {
    let depth_limit = SecurityBudget::from_limits(limits).depth_limit();
    // One cap for the whole spine: the archive's compression lets a small EPUB carry far more
    // markup than its size suggests.
    let mut html_cap = crate::extraction::html::HtmlElementCap::new(limits);
    let mut documents = Vec::new();
    let mut warnings = Vec::new();
    let mut encrypted_count = 0usize;

    for spine_item in &package.spine_items {
        let resolved = match resolve_spine_document(package, spine_item) {
            Ok(resolved) => resolved,
            Err(message) if strict_parse => return Err(crate::XbergError::parsing(message)),
            Err(message) => {
                push_epub_warning(&mut warnings, message);
                continue;
            }
        };
        if encrypted_members.contains(&resolved.file_path) {
            if strict_parse {
                return Err(crate::XbergError::encrypted(
                    "epub",
                    format!(
                        "EPUB body spine item '{}' (idref '{}') is encrypted",
                        resolved.file_path, resolved.idref
                    ),
                ));
            }
            encrypted_count += 1;
            continue;
        }
        let mut context = SpineReadContext {
            limits,
            cancel,
            depth_limit,
            html_cap: &mut html_cap,
            warnings: &mut warnings,
            strict_parse,
        };
        if let Some(document) = read_spine_document(package_reader, resolved, &mut context)? {
            documents.push(document);
        }
    }

    if encrypted_count > 0 {
        push_epub_warning(
            &mut warnings,
            format!(
                "The EPUB is encrypted (DRM): {} of {} spine items are listed in META-INF/encryption.xml and were skipped",
                encrypted_count,
                package.spine_items.len()
            ),
        );
    }

    Ok((documents, warnings))
}

fn resolve_renderable_manifest_item<'a>(
    package: &'a EpubPackageDocument,
    start_idref: &str,
) -> Result<&'a ManifestItem, String> {
    let mut current_id = start_idref;
    let mut visited = AHashSet::new();

    loop {
        if !visited.insert(current_id.to_string()) {
            return Err(format!("manifest fallback cycle detected at '{}'", current_id));
        }

        let Some(item) = package.manifest.get(current_id) else {
            return Err(format!("missing manifest entry '{}'", current_id));
        };

        if item.is_renderable_body_document() {
            return Ok(item);
        }

        let Some(next_id) = item.fallback.as_deref() else {
            // EPUB 3 allows an SVG content document in the spine. It is rendered
            // through the SVG text walk when no XHTML fallback exists.
            if item.is_svg() {
                return Ok(item);
            }
            let media_type = item.media_type.as_deref().unwrap_or("unknown");
            return Err(format!(
                "no renderable XHTML/DTBook fallback found for media type '{}'",
                media_type
            ));
        };

        current_id = next_id;
    }
}

fn strip_xml_elements<F>(xhtml: &str, mut predicate: F) -> String
where
    F: FnMut(roxmltree::Node<'_, '_>) -> bool,
{
    let Ok(doc) = roxmltree::Document::parse(xhtml) else {
        return xhtml.to_string();
    };

    let mut ranges = doc
        .descendants()
        .filter(|node| node.is_element())
        .filter(|node| predicate(*node))
        .map(|node| node.range())
        .collect::<Vec<_>>();

    if ranges.is_empty() {
        return xhtml.to_string();
    }

    ranges.sort_by(|left, right| match left.start.cmp(&right.start) {
        Ordering::Equal => right.end.cmp(&left.end),
        order => order,
    });

    let mut stripped = String::with_capacity(xhtml.len());
    let mut cursor = 0usize;
    for range in ranges {
        if range.start < cursor {
            continue;
        }
        stripped.push_str(&xhtml[cursor..range.start]);
        cursor = range.end;
    }
    stripped.push_str(&xhtml[cursor..]);
    stripped
}

pub(super) fn strip_document_head(xhtml: &str) -> String {
    fn is_named(node: roxmltree::Node<'_, '_>, name: &str) -> bool {
        node.is_element() && node.tag_name().name().eq_ignore_ascii_case(name)
    }
    fn is_base(node: roxmltree::Node<'_, '_>) -> bool {
        is_named(node, "base") && node.attribute("href").is_some()
    }
    // A `<base href>` changes where the body's links point, so a head that has one keeps it and
    // no other element. ~keep
    strip_xml_elements(xhtml, |node| {
        if is_named(node, "head") {
            !node.children().any(is_base)
        } else {
            !is_base(node) && node.parent().is_some_and(|parent| is_named(parent, "head"))
        }
    })
}

pub(super) fn strip_specialized_navigation_sections(xhtml: &str) -> String {
    strip_xml_elements(xhtml, |node| {
        node.tag_name().name().eq_ignore_ascii_case("nav") && is_specialized_navigation_node(node)
    })
}

/// Audio and video elements are delivery controls rather than book text. HTML
/// conversion otherwise emits their source URLs and serialized fallback markup
/// in addition to the surrounding prose.
pub(super) fn strip_embedded_media_elements(xhtml: &str) -> String {
    strip_xml_elements(xhtml, |node| {
        matches!(node.tag_name().name().to_ascii_lowercase().as_str(), "audio" | "video")
    })
}

/// Whether `haystack` contains the lowercase ASCII `needle`, ignoring ASCII case, without
/// allocating a lowercase copy. Matches the `eq_ignore_ascii_case` tag-name test that follows.
fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

/// Resolve deprecated EPUB 3 `epub:switch` elements to the branch Xberg renders.
/// Cases outside the downstream renderer's explicit namespace capabilities
/// select `epub:default`. ~keep
pub(super) fn resolve_epub_switch_elements<'a>(xhtml: &'a str, supported_namespaces: &[&str]) -> Cow<'a, str> {
    // A chapter with no `switch` element resolves to itself: no parse and no copy.
    if !contains_ascii_case_insensitive(xhtml, "switch") {
        return Cow::Borrowed(xhtml);
    }
    let Ok(document) = roxmltree::Document::parse(xhtml) else {
        return Cow::Borrowed(xhtml);
    };
    let mut removed_ranges = Vec::new();
    for switch in document.descendants().filter(|node| is_epub_element(*node, "switch")) {
        let selected = switch
            .children()
            .find(|child| {
                is_epub_element(*child, "case")
                    && child.attribute("required-namespace").is_some_and(|required| {
                        supported_namespaces
                            .iter()
                            .any(|supported| required.trim() == *supported)
                    })
            })
            .or_else(|| switch.children().find(|child| is_epub_element(*child, "default")));

        removed_ranges.extend(
            switch
                .children()
                .filter(|child| is_epub_element(*child, "case") || is_epub_element(*child, "default"))
                .filter(|child| Some(*child) != selected)
                .map(|child| child.range()),
        );
    }

    removed_ranges.sort_unstable_by(|left, right| match left.start.cmp(&right.start) {
        Ordering::Equal => right.end.cmp(&left.end),
        order => order,
    });
    let mut outer_ranges = Vec::with_capacity(removed_ranges.len());
    for range in removed_ranges {
        if outer_ranges
            .last()
            .is_none_or(|outer: &std::ops::Range<usize>| range.start >= outer.end)
        {
            outer_ranges.push(range);
        }
    }
    let mut resolved = xhtml.to_string();
    for range in outer_ranges.into_iter().rev() {
        resolved.replace_range(range, "");
    }
    Cow::Owned(resolved)
}

pub(super) fn has_image_markup(xhtml: &str) -> bool {
    match roxmltree::Document::parse(xhtml) {
        Ok(doc) => doc.descendants().any(|node| {
            node.is_element()
                && matches!(
                    node.tag_name().name().to_ascii_lowercase().as_str(),
                    "img" | "svg" | "image" | "picture"
                )
        }),
        Err(_) => {
            let lower = xhtml.to_ascii_lowercase();
            lower.contains("<img") || lower.contains("<svg") || lower.contains("<image") || lower.contains("<picture")
        }
    }
}

fn is_epub_element(node: roxmltree::Node<'_, '_>, local_name: &str) -> bool {
    node.is_element()
        && node.tag_name().namespace() == Some(EPUB_NAMESPACE)
        && node.tag_name().name().eq_ignore_ascii_case(local_name)
}

fn is_specialized_navigation_node(node: roxmltree::Node<'_, '_>) -> bool {
    node.attributes().any(|attr| {
        attr.name().eq_ignore_ascii_case("type")
            && attr
                .value()
                .split_ascii_whitespace()
                .any(|value| matches!(value.to_ascii_lowercase().as_str(), "toc" | "landmarks" | "page-list"))
    })
}

pub(super) fn looks_like_navigation_document(xhtml: &str) -> bool {
    let Ok(doc) = roxmltree::Document::parse(xhtml) else {
        return false;
    };

    let mut link_count = 0usize;
    let mut list_item_count = 0usize;
    let mut paragraph_count = 0usize;
    let mut heading_or_title_mentions_contents = false;

    for node in doc.descendants().filter(|node| node.is_element()) {
        match node.tag_name().name().to_ascii_lowercase().as_str() {
            "nav"
                if node.attributes().any(|attr| {
                    attr.name().eq_ignore_ascii_case("type")
                        && attr
                            .value()
                            .split_ascii_whitespace()
                            .any(|value| value.eq_ignore_ascii_case("toc"))
                }) =>
            {
                return true;
            }
            "a" => link_count += 1,
            "li" => list_item_count += 1,
            "p" => paragraph_count += 1,
            "title" | "h1" | "h2"
                if node.text().is_some_and(|text| {
                    matches!(
                        text.trim().to_ascii_lowercase().as_str(),
                        "contents" | "table of contents"
                    )
                }) =>
            {
                heading_or_title_mentions_contents = true;
            }
            _ => {}
        }
    }

    (link_count >= 2 && list_item_count >= 2 && paragraph_count <= 1)
        || (heading_or_title_mentions_contents && link_count >= 2)
}

/// Block-level HTML/XHTML elements that should produce newlines before/after their content.
const BLOCK_ELEMENTS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "caption",
    "dd",
    "details",
    "dialog",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "legend",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "title",
    "tr",
    "ul",
];

/// Elements whose entire subtree should be skipped (no text extracted).
///
/// `math` is handled separately (see `render_math_element`): its subtree is
/// converted to LaTeX rather than skipped, so it is deliberately absent here.
///
/// `svg` is also handled separately (see `walk_text`): its subtree is walked
/// selectively rather than skipped outright, so real alt-text (`<title>`/`<desc>`) is
/// not lost (issue #140). `object`, `embed`, and `iframe` are likewise absent: their
/// fallback content (`<object><p>fallback</p></object>`) is ordinary child markup, so
/// letting the generic recursion below visit their children recovers it for free.
const SKIP_ELEMENTS: &[&str] = &["head", "script", "style", "video", "audio", "source", "track"];

/// SVG descendant tags that carry real, human-authored text: the visible `<text>`/
/// `<tspan>`/`<textPath>` content and the accessible `<title>`/`<desc>` alt-text.
/// Mirrors the allowlist already used by the standalone SVG/XML extractor
/// (`extractors::xml`). Every other SVG element (`path`, `rect`, `circle`, `g`, ...) is
/// pure drawing geometry with no meaningful text of its own.
const SVG_TEXT_ELEMENTS: &[&str] = &["title", "desc", "text", "tspan", "textpath"];

/// Convert a `<math>` element to LaTeX and append it to `output` as its own
/// `$$...$$` block, isolated by blank lines so it survives the `\n\n` paragraph
/// split callers use downstream. Never leaks raw MathML tag text: on conversion
/// failure (budget exhaustion on hostile input) the element is silently dropped.
fn render_math_element(node: roxmltree::Node<'_, '_>, output: &mut String, budget: &mut SecurityBudget) {
    let Ok(latex) = crate::extraction::mathml::convert_mathml_node_to_latex(node, budget) else {
        return;
    };
    let trimmed = latex.trim();
    if trimmed.is_empty() {
        return;
    }
    if budget.account_text(trimmed.len()).is_err() {
        return;
    }
    if !output.is_empty() && !output.ends_with('\n') {
        output.push('\n');
    }
    output.push_str("\n$$");
    output.push_str(trimmed);
    output.push_str("$$\n\n");
}

/// Extract text from XHTML content by traversing the XML tree directly.
///
/// This avoids the double lossy conversion XHTML → markdown → plain-text that
/// previously stripped underscores, asterisks, and numeric content. Instead,
/// text nodes are collected verbatim from the parse tree, with newlines inserted
/// at block-level element boundaries.
///
/// Runs under the default limits; extraction passes its configured budget to
/// [`extract_text_from_xhtml_budgeted`].
#[cfg(test)]
pub(super) fn extract_text_from_xhtml(xhtml: &str) -> String {
    let mut budget = SecurityBudget::with_defaults();
    extract_text_from_xhtml_with_budget(xhtml, &mut budget).text
}

pub(super) struct ChapterText {
    pub(super) text: String,
    pub(super) parse_error: Option<String>,
}

/// Like [`extract_text_from_xhtml_budgeted`], but also reports a parse failure.
pub(super) fn extract_text_from_xhtml_reporting(xhtml: &str, budget: &mut SecurityBudget) -> ChapterText {
    extract_text_from_xhtml_with_budget(xhtml, budget)
}

pub(super) fn extract_text_from_xhtml_budgeted(xhtml: &str, budget: &mut SecurityBudget) -> String {
    extract_text_from_xhtml_with_budget(xhtml, budget).text
}

/// Parse the chapter and collect its text under `budget`. When the chapter is
/// not well-formed XML, or the walk yields no text, the tag stripper runs instead.
fn extract_text_from_xhtml_with_budget(xhtml: &str, budget: &mut SecurityBudget) -> ChapterText {
    let sanitized = normalize_xhtml(xhtml);

    // `roxmltree` parses recursively, so the depth check runs before it.
    // `read_body_documents` already gates spine documents; this check protects
    // the direct callers (unit tests, `build_fallback_document_structure`).
    // quick-xml is more lenient than roxmltree, so a scan that fails early
    // cannot hide a depth that roxmltree would then recurse into.
    if nesting_depth_exceeds(&sanitized, budget.depth_limit()) {
        return ChapterText {
            text: strip_html_tags(&sanitized),
            parse_error: None,
        };
    }

    let parsed = match roxmltree::Document::parse(&sanitized) {
        Ok(doc) => {
            let mut output = String::with_capacity(xhtml.len() / 2);
            walk_text(doc.root(), &mut output, budget);
            Ok(collapse_blank_lines(&output).trim().to_string())
        }
        Err(err) => Err(err.to_string()),
    };

    match parsed {
        Ok(text) if !text.is_empty() => ChapterText {
            text,
            parse_error: None,
        },
        Ok(_) => ChapterText {
            text: strip_html_tags(&sanitized),
            parse_error: None,
        },
        Err(err) => ChapterText {
            text: strip_html_tags(&sanitized),
            parse_error: Some(err),
        },
    }
}

pub(super) fn normalize_xhtml(xml: &str) -> String {
    expand_named_entities(&strip_serialized_mathml_comments(&strip_xml_prelude(xml))).into_owned()
}

/// Replace HTML named character references that XML does not predefine.
///
/// XHTML 1.1 declares `&nbsp;`, `&mdash;`, `&eacute;` and the other HTML
/// entities in its external DTD. The prelude stripper removes the DOCTYPE and
/// `roxmltree` resolves no external entities, so one such reference makes the
/// whole chapter unparseable. Each known reference becomes its character before
/// parsing. The five XML references stay as written, and unknown references are
/// left in place so the parser reports them.
pub(crate) fn expand_named_entities(xhtml: &str) -> std::borrow::Cow<'_, str> {
    if !xhtml.contains('&') {
        return std::borrow::Cow::Borrowed(xhtml);
    }

    let mut output = String::with_capacity(xhtml.len());
    let mut rest = xhtml;
    while let Some(start) = rest.find('&') {
        output.push_str(&rest[..start]);
        let candidate = &rest[start..];
        let name_len = candidate[1..]
            .bytes()
            .take_while(|byte| byte.is_ascii_alphanumeric())
            .count();
        let replacement = (name_len > 0 && candidate.as_bytes().get(name_len + 1) == Some(&b';'))
            .then(|| &candidate[..name_len + 2])
            .filter(|reference| {
                !["&amp;", "&lt;", "&gt;", "&quot;", "&apos;"]
                    .iter()
                    .any(|xml_reference| reference.eq_ignore_ascii_case(xml_reference))
            })
            .and_then(|reference| {
                let decoded = html_escape::decode_html_entities(reference);
                (decoded != reference).then(|| (decoded.into_owned(), reference.len()))
            });
        match replacement {
            Some((decoded, consumed)) => {
                output.push_str(&decoded.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"));
                rest = &candidate[consumed..];
            }
            None => {
                output.push('&');
                rest = &candidate[1..];
            }
        }
    }
    output.push_str(rest);
    std::borrow::Cow::Owned(output)
}

/// Some EPUB fixtures carry a readable MathML fallback immediately after a
/// comment containing a serialized copy of the same equation. Keep the fallback
/// while removing only the non-rendered serialization comment.
fn strip_serialized_mathml_comments(xhtml: &str) -> String {
    let mut output = String::with_capacity(xhtml.len());
    let mut cursor = 0usize;

    while let Some(relative_start) = xhtml[cursor..].find("<!--") {
        let start = cursor + relative_start;
        let comment_body_start = start + "<!--".len();
        let Some(relative_end) = xhtml[comment_body_start..].find("-->") else {
            break;
        };
        let end = comment_body_start + relative_end + "-->".len();
        let comment_body = &xhtml[comment_body_start..comment_body_start + relative_end];

        output.push_str(&xhtml[cursor..start]);
        if !comment_body.trim_start().to_ascii_lowercase().starts_with("mathml:") {
            output.push_str(&xhtml[start..end]);
        }
        cursor = end;
    }

    output.push_str(&xhtml[cursor..]);
    output
}

/// Remove XML declarations and DOCTYPE declarations from XML/XHTML.
///
/// EPUB chapter files often begin with an XML declaration followed by a DOCTYPE.
/// Those are packaging details, not body content, and `roxmltree` rejects DTDs.
fn strip_xml_prelude(xml: &str) -> String {
    let mut rest = xml.trim_start_matches('\u{FEFF}').trim_start();

    loop {
        if let Some(tail) = rest.strip_prefix("<?xml")
            && let Some(end) = tail.find("?>")
        {
            rest = tail[end + 2..].trim_start();
            continue;
        }

        if let Some(tail) = rest.strip_prefix("<!DOCTYPE")
            && let Some(end) = find_doctype_end(tail)
        {
            rest = tail[end + 1..].trim_start();
            continue;
        }

        break;
    }

    rest.to_string()
}

fn find_doctype_end(tail: &str) -> Option<usize> {
    let mut bracket_depth: usize = 0;

    for (idx, ch) in tail.char_indices() {
        match ch {
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            '>' if bracket_depth == 0 => return Some(idx),
            _ => {}
        }
    }

    None
}

/// True when the element nesting of `xml` goes deeper than `limit`. The scan
/// is iterative (quick-xml) and stops at the first element past the limit.
pub(super) fn nesting_depth_exceeds(xml: &str, limit: usize) -> bool {
    use quick_xml::events::Event;

    let mut reader = quick_xml::Reader::from_str(xml);
    let mut depth = 0usize;
    loop {
        match reader.read_event() {
            Ok(Event::Start(_)) => {
                depth += 1;
                if depth > limit {
                    return true;
                }
            }
            Ok(Event::End(_)) => depth = depth.saturating_sub(1),
            Ok(Event::Eof) | Err(_) => return false,
            Ok(_) => {}
        }
    }
}

/// Append the text of every node under `root` to `output`.
///
/// The walk is iterative, so a chapter nested tens of thousands of elements
/// deep cannot overflow the stack. `budget` caps element depth, entity length
/// and output growth; a subtree past the depth limit is skipped. Inside
/// `<svg>` only [`SVG_TEXT_ELEMENTS`] contribute text.
fn walk_text(root: roxmltree::Node<'_, '_>, output: &mut String, budget: &mut SecurityBudget) {
    let mut walk = TextWalk {
        output,
        budget,
        skip_until: None,
        svg_depth: 0,
        svg_text_depth: 0,
    };

    // `descendants` is pre-order and iterative; the stack of open ancestors
    // turns it into open/close events without recursion.
    let mut open: Vec<roxmltree::Node<'_, '_>> = Vec::new();
    for node in root.descendants() {
        while let Some(top) = open.last().copied() {
            if node.parent() == Some(top) {
                break;
            }
            open.pop();
            walk.close(top);
        }
        walk.open(node);
        open.push(node);
    }
    while let Some(top) = open.pop() {
        walk.close(top);
    }
}

struct TextWalk<'o, 'b> {
    output: &'o mut String,
    budget: &'b mut SecurityBudget,
    skip_until: Option<roxmltree::NodeId>,
    svg_depth: usize,
    svg_text_depth: usize,
}

impl TextWalk<'_, '_> {
    fn push_newline(&mut self) {
        if !self.output.is_empty() && !self.output.ends_with('\n') {
            self.output.push('\n');
        }
    }

    fn open(&mut self, node: roxmltree::Node<'_, '_>) {
        if self.skip_until.is_some() {
            return;
        }
        match node.node_type() {
            roxmltree::NodeType::Text => {
                if self.svg_depth > 0 && self.svg_text_depth == 0 {
                    return;
                }
                let text = node.text().unwrap_or("");
                if self.budget.check_entity(text).is_err() {
                    return;
                }
                let normalised = normalise_inline_whitespace(text);
                let fragment = if self.output.is_empty() || self.output.ends_with('\n') {
                    normalised.trim_start()
                } else {
                    normalised.as_str()
                };
                if fragment.is_empty() || self.budget.account_text(fragment.len()).is_err() {
                    return;
                }
                self.output.push_str(fragment);
            }
            roxmltree::NodeType::Element => {
                if self.budget.enter().is_err() {
                    self.skip_until = Some(node.id());
                    return;
                }
                let tag = node.tag_name().name().to_ascii_lowercase();
                if tag == "svg" {
                    self.svg_depth += 1;
                    return;
                }
                if self.svg_depth > 0 {
                    if SVG_TEXT_ELEMENTS.contains(&tag.as_str()) {
                        self.push_newline();
                        self.svg_text_depth += 1;
                    }
                    return;
                }
                if tag == "math" {
                    render_math_element(node, self.output, self.budget);
                    self.skip_until = Some(node.id());
                    return;
                }
                if SKIP_ELEMENTS.contains(&tag.as_str()) {
                    self.skip_until = Some(node.id());
                    return;
                }
                if tag == "br" {
                    self.output.push('\n');
                    self.skip_until = Some(node.id());
                    return;
                }
                if tag == "hr" {
                    self.push_newline();
                    self.skip_until = Some(node.id());
                    return;
                }
                if BLOCK_ELEMENTS.contains(&tag.as_str()) {
                    self.push_newline();
                }
            }
            _ => {}
        }
    }

    fn close(&mut self, node: roxmltree::Node<'_, '_>) {
        if let Some(id) = self.skip_until {
            if node.id() == id {
                self.skip_until = None;
                self.budget.leave();
            }
            return;
        }
        if !node.is_element() {
            return;
        }
        self.budget.leave();
        let tag = node.tag_name().name().to_ascii_lowercase();
        if tag == "svg" {
            self.svg_depth = self.svg_depth.saturating_sub(1);
            return;
        }
        if self.svg_depth > 0 {
            if SVG_TEXT_ELEMENTS.contains(&tag.as_str()) {
                self.push_newline();
                self.svg_text_depth = self.svg_text_depth.saturating_sub(1);
            }
            return;
        }
        if BLOCK_ELEMENTS.contains(&tag.as_str()) {
            self.push_newline();
        }
    }
}

/// Collapse runs of whitespace (spaces/tabs/newlines) inside a text node to a
/// single space, matching what a browser would render for inline content.
fn normalise_inline_whitespace(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut prev_was_ws = false;

    for ch in text.chars() {
        if ch == '\n' || ch == '\r' || ch == '\t' || ch == ' ' {
            if !prev_was_ws {
                result.push(' ');
            }
            prev_was_ws = true;
        } else {
            result.push(ch);
            prev_was_ws = false;
        }
    }

    result
}

/// Collapse three or more consecutive newlines into exactly two (one blank line).
fn collapse_blank_lines(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut consecutive_newlines: usize = 0;

    for ch in text.chars() {
        if ch == '\n' {
            consecutive_newlines += 1;
            if consecutive_newlines <= 2 {
                result.push('\n');
            }
        } else {
            consecutive_newlines = 0;
            result.push(ch);
        }
    }

    result
}

/// Tags that end a run of text: a cut or a removed tag next to one cannot fuse two words.
pub(super) fn is_block_tag(tag: &str) -> bool {
    let name = tag
        .trim_start_matches(['<', '/'])
        .split(|c: char| c.is_whitespace() || c == '>' || c == '/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        "p" | "div"
            | "br"
            | "li"
            | "ul"
            | "ol"
            | "td"
            | "th"
            | "tr"
            | "table"
            | "caption"
            | "section"
            | "body"
            | "blockquote"
            | "pre"
            | "hr"
            | "figure"
            | "figcaption"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
    )
}

/// Whether two words that meet with no space between them need one: none after an opening
/// character, none before closing punctuation, none where whitespace is already there.
pub(super) fn words_fuse(prev: char, next: char) -> bool {
    !prev.is_whitespace() && !"([{«“‘¿¡".contains(prev) && !next.is_whitespace() && !",.;:!?)]}»”’…%".contains(next)
}

/// The character a reference at the start of `src` (`&#44;`, `&comma;`) decodes to, with its
/// length in bytes. A reference is looked for within a short window, so reading one costs no
/// more than a character; a decoded `<` or `&` is a character like any other, never markup.
pub(super) fn decode_reference_at(src: &str) -> Option<(char, usize)> {
    // Longest named reference is well under this; a longer run is not one.
    const MAX_REFERENCE_BYTES: usize = 32;
    if !src.starts_with('&') {
        return None;
    }
    let semicolon = src.bytes().take(MAX_REFERENCE_BYTES).position(|b| b == b';')?;
    let reference = &src[..=semicolon];
    match html_escape::decode_html_entities(reference) {
        std::borrow::Cow::Owned(decoded) => decoded.chars().next().map(|c| (c, reference.len())),
        std::borrow::Cow::Borrowed(_) => None,
    }
}

/// The last character of `text` as it will read once references are decoded.
pub(super) fn last_char_decoded(text: &str) -> Option<char> {
    let bytes = text.as_bytes();
    if bytes.last() == Some(&b';') {
        let window = bytes.len().saturating_sub(33);
        if let Some(at) = bytes[window..].iter().rposition(|&b| b == b'&')
            && let Some((decoded, len)) = decode_reference_at(&text[window + at..])
            && window + at + len == text.len()
        {
            return Some(decoded);
        }
    }
    text.chars().next_back()
}

/// A `<script>` or `<style>` tag at the start of `src`, which starts with `<`: whether it is an
/// end tag, and its length up to and including `>`. The name is compared first, ASCII case
/// insensitive and ended by whitespace or `/`, and only a match looks for the `>`; that search
/// stops at the next `<`, which starts a new tag. So a tag that is not one of these costs a name
/// and a scan over a long suffix stays linear. `<script/>` is a start tag, `<scripts>` is not one.
fn hidden_tag_at(src: &str) -> Option<(bool, usize)> {
    let bytes = src.as_bytes();
    let closing = bytes.get(1) == Some(&b'/');
    let name_start = 1 + bytes[1..].iter().take_while(|&&b| b == b'/').count();
    let name_len = bytes[name_start..]
        .iter()
        .position(|&b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>' | b'<'))
        .unwrap_or(bytes.len() - name_start);
    let name = &src[name_start..name_start + name_len];
    if !(name.eq_ignore_ascii_case("script") || name.eq_ignore_ascii_case("style")) {
        return None;
    }
    let end = bytes[name_start + name_len..]
        .iter()
        .position(|&b| matches!(b, b'>' | b'<'))?;
    let at = name_start + name_len + end;
    (bytes[at] == b'>').then_some((closing, at + 1))
}

/// Where the body of a `<script>` or `<style>` start tag ends in `rest` (the source after that
/// tag): the length up to and including the end tag, or `None` when it never ends. One forward
/// scan; it is the rule of `strip_html_tags` and of the cut scanners alike, where any such end
/// tag closes either element.
pub(super) fn hidden_body_len(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut from = 0;
    while let Some(at) = bytes[from..].iter().position(|&b| b == b'<') {
        let start = from + at;
        match hidden_tag_at(&rest[start..]) {
            Some((true, len)) => return Some(start + len),
            Some((false, len)) => from = start + len,
            None => from = start + 1,
        }
    }
    None
}

/// The length of the `<script>` or `<style>` element at the start of `src` (which starts with
/// `<`), start tag and body: the rest of `src` when it never ends. `None` when `src` does not
/// open one.
pub(super) fn hidden_extent_at(src: &str) -> Option<usize> {
    let (false, open) = hidden_tag_at(src)? else {
        return None;
    };
    Some(open + hidden_body_len(&src[open..]).unwrap_or(src.len() - open))
}

/// Fallback for chapters that are not well-formed XML: strip tags, skip
/// `<script>`/`<style>` bodies, and decode character references.
pub(super) fn strip_html_tags(html: &str) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    // Where a script or style element that the scan has skipped over ends.
    let mut skip_to = 0;
    let mut tag_name = String::new();
    // Removing `</td><td>` must not glue `left` to `right`, but the gap follows the same
    // punctuation rule as an equation cut (`words_fuse`), so `, after` gets no space before it.
    let mut block_break = false;

    for (at, ch) in html.char_indices() {
        if at < skip_to {
            continue;
        }
        if ch == '<' {
            if let Some(len) = hidden_extent_at(&html[at..]) {
                skip_to = at + len;
                in_tag = false;
                continue;
            }
            in_tag = true;
            tag_name.clear();
            continue;
        }

        if ch == '>' {
            in_tag = false;

            block_break |= is_block_tag(&tag_name);
            continue;
        }

        if in_tag {
            tag_name.push(ch);
            continue;
        }

        // Spacing is decided on the characters the text will read as, so `&#44;` and `,` agree.
        if std::mem::take(&mut block_break)
            && let Some(last) = last_char_decoded(&text)
            && words_fuse(
                last,
                decode_reference_at(&html[at..]).map_or(ch, |(decoded, _)| decoded),
            )
        {
            text.push(' ');
        }

        if ch == '\n' || ch == '\r' || ch == '\t' || ch == ' ' {
            if !text.is_empty() && !text.ends_with(' ') {
                text.push(' ');
            }
        } else {
            text.push(ch);
        }
    }

    let mut result = String::new();
    let mut prev_space = false;
    for ch in text.chars() {
        if ch == ' ' {
            if !prev_space {
                result.push(ch);
            }
            prev_space = true;
        } else {
            result.push(ch);
            prev_space = false;
        }
    }

    html_escape::decode_html_entities(result.trim()).into_owned()
}

#[cfg(test)]
mod tests;
