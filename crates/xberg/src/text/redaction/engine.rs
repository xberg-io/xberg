//! Redaction engine: orchestrates pattern matching, optional NER, span merging,
//! and the destructive rewrite of every textual field on [`ExtractedDocument`].
//!
//! The engine is invoked from the Late-stage post-processor at
//! [`crate::plugins::processor::builtin::redaction`].
//!
//! # One pass, every field
//!
//! A single `RedactionPass` carries the whole matcher set — pattern engine,
//! user-supplied terms and patterns, *and* the terms derived from NER
//! detections — and every text-bearing field is rewritten through it. The NER
//! backend only ever sees [`ExtractedDocument::content`], so its byte spans are
//! meaningless for a table cell or a metadata value; the detected mentions are
//! therefore also compiled into literal matchers that run against every field
//! and every occurrence (xberg-io/xberg#200, #202, #203).
//!
//! # Audit trail
//!
//! A [`RedactionFinding`] is recorded only once the replacement has actually
//! been applied to the field (xberg-io/xberg#201), and the report carries the
//! findings from *every* field, not just `content` (xberg-io/xberg#204).
//! `RedactionFinding::surface` names the field of a finding outside `content`;
//! its `start`/`end` are byte offsets within that field's own pre-redaction text.

use std::collections::HashSet;

use super::formatted::{
    FormattedPlan, HtmlBudget, HtmlPlan, PagePlan, SurfacePlans, content_matches, escaped_plain_markdown,
    html_budget_error, literal_binary_markdown,
};
use crate::Result;
use crate::cancellation::CancellationToken;
use crate::core::config::redaction::{ExternalRedactionFinding, RedactionConfig, RedactionOffsetEncoding};
use crate::extraction::derive::surfaces::{RedactionSurfaces, VerifiedMarkup};
use crate::ocr_metadata_keys as ocr_keys;
use crate::security::SecurityLimits;
use crate::types::document_structure::{AnnotationKind, NodeContent};
use crate::types::entity::{Entity, EntityCategory};
use crate::types::metadata::{CodeDataNode, FormatMetadata, KeyValueAttribute};
use crate::types::metadata_keys;
use crate::types::redaction::{PiiCategory, RedactionFinding, RedactionReport};
use crate::types::revisions::{DiffLine, RevisionAnchor};
use crate::types::{ExtractedDocument, ImagePreprocessingMetadata, MeasureData};

#[cfg(feature = "tokio-runtime")]
use super::external::compile_configured_findings_async;
use super::external::{ExternalRedactionRequest, compile_configured_findings, compile_external_findings};
use super::literal_leaf::plan::{self as literal_plan, LiteralPlan, Matchers};
use super::literal_matcher::{LiteralMatcher, compile_literal};
use super::ner_terms::NerTerms;
use super::patterns::{
    BorrowedMatch, PatternMatch, default_pattern_categories, scan_text_normalized, visit_category_in,
};
use super::rendered_json::{StringValue, decode_fragment, drop_stale_annotations, escape_tail, string_values};
use super::strategy::{TokenCounter, apply_strategy};

/// Maximum nesting depth followed into embedded sub-documents (image OCR
/// results, archive members).
///
/// Redaction walks the same tree the extractor built; a hostile deeply-nested
/// archive must not be able to turn that walk into a stack overflow.
const MAX_NESTED_DOCUMENT_DEPTH: usize = 16;

/// Maximum nesting depth followed into code data trees, for the same reason.
const MAX_BLOCK_NESTING_DEPTH: usize = 32;

/// Keys of `Metadata::additional` under which an extractor writes a count or measurement of its own.
const GENERATED_NUMBER_KEYS: &[&str] = &[
    metadata_keys::CELL_COUNT,
    metadata_keys::CHARACTER_COUNT,
    metadata_keys::CUE_COUNT,
    metadata_keys::FIELD_COUNT,
    metadata_keys::IMAGE_COUNT,
    metadata_keys::LINE_COUNT,
    metadata_keys::MESSAGE_COUNT,
    metadata_keys::NOTES_COUNT,
    metadata_keys::PAGE_COUNT,
    metadata_keys::PARAGRAPH_COUNT,
    metadata_keys::SLIDE_COUNT,
    metadata_keys::TABLE_COUNT,
    metadata_keys::WORD_COUNT,
    metadata_keys::HIDDEN_SLIDES,
    metadata_keys::OCR_FRAMES_READ,
    metadata_keys::TOTAL_EDITING_TIME_MINUTES,
    "low_conf_word_count",
    ocr_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
    ocr_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY,
    ocr_keys::OCR_PAGE_COORDINATE_FRAMES_METADATA_KEY,
    crate::types::coordinate_frame::PDF_PAGE_COORDINATE_FRAMES_METADATA_KEY,
    ocr_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY,
    ocr_keys::OCR_SOURCE_STRIP_ORIGINAL_FRAMES_METADATA_KEY,
    ocr_keys::OCR_SOURCE_STRIP_ORIGINAL_FRAME_METADATA_KEY,
];

/// Compile within the first fitting NFA allocation cap, so small patterns do not
/// consume the maximum search budget per input byte. ~keep
const HTML_REGEX_SIZE_LIMITS: [usize; 5] = [256, 512, 1024, 2048, 4096];

/// Run pattern redaction (and optional NER-driven redaction) over `result` and
/// rewrite every textual field. Populates `result.redaction_report`.
/// Apply redaction during extraction when the result needs to be packaged as DOCX or PDF.
pub async fn redact(result: &mut ExtractedDocument, config: &RedactionConfig) -> Result<()> {
    let limits = SecurityLimits::default();
    validate_owned_redaction_input(result, &limits)?;
    redact_with_security_limits(result, config, &limits, &(), None).await
}

/// Redact an owned document using a JSON array or JSON Lines payload from an external inspection engine.
///
/// The payload is parsed in Rust so vendor aliases and nested fields remain intact across language bindings.
/// `offset_encoding` defaults to `unicode_code_points` and `max_findings` defaults to 10,000 when omitted.
/// Unknown encodings return a validation error.
/// A finished DOCX or PDF, including one in a child result, also returns a validation error.
/// Use `extract_with_external_redaction` to apply findings before packaging.
#[cfg_attr(feature = "alef-meta", alef(since = "1.3.1"))]
pub async fn redact_external(
    document: ExtractedDocument,
    config: RedactionConfig,
    findings_json: &str,
    offset_encoding: Option<&str>,
    max_findings: Option<u32>,
) -> Result<ExtractedDocument> {
    let offset_encoding = offset_encoding.unwrap_or("unicode_code_points").parse()?;
    let requested_limit = max_findings.unwrap_or(super::external::DEFAULT_MAX_FINDINGS);
    let default_limits = SecurityLimits::default();
    let security_limit = super::external::security_finding_limit(&default_limits);
    let effective_limit = u32::try_from(security_limit.min(requested_limit as usize)).map_err(|_| {
        crate::XbergError::validation("effective redaction finding limit exceeds the supported u32 range".to_string())
    })?;
    let findings = super::external::parse_external_findings_bounded(findings_json, effective_limit)?;
    redact_external_with_findings(document, config, findings, offset_encoding, max_findings).await
}

pub(crate) async fn redact_external_with_findings(
    mut document: ExtractedDocument,
    config: RedactionConfig,
    findings: Vec<ExternalRedactionFinding>,
    offset_encoding: RedactionOffsetEncoding,
    max_findings: Option<u32>,
) -> Result<ExtractedDocument> {
    let requested_limit = max_findings.unwrap_or(super::external::DEFAULT_MAX_FINDINGS);
    let default_limits = SecurityLimits::default();
    validate_owned_redaction_input(&document, &default_limits)?;
    let security_limit = super::external::security_finding_limit(&default_limits);
    let effective_limit = security_limit.min(requested_limit as usize);
    if findings.len() > effective_limit {
        let message = if requested_limit as usize <= security_limit {
            format!("redaction findings exceed maximum of {requested_limit}")
        } else {
            format!("redaction findings exceed the effective redaction finding limit ({effective_limit})")
        };
        return Err(crate::XbergError::validation(message));
    }
    config.validate()?;
    let external_terms = compile_external_findings(
        &document.content,
        &findings,
        offset_encoding,
        effective_limit as u32,
        config.min_score,
    )?;
    redact_counted(
        &mut document,
        &config,
        CompiledExternalFindings {
            terms: &external_terms,
            count: findings.len(),
            limit: Some(effective_limit),
        },
        true,
        (&(), &default_limits),
        None,
    )
    .await?;
    Ok(document)
}

pub(crate) async fn redact_with_security_limits(
    result: &mut ExtractedDocument,
    config: &RedactionConfig,
    limits: &SecurityLimits,
    surfaces: &impl RedactionSurfaces,
    cancel: Option<&CancellationToken>,
) -> Result<()> {
    redact_counted(
        result,
        config,
        CompiledExternalFindings::default(),
        true,
        (surfaces, limits),
        cancel,
    )
    .await
    .map(|_counter| ())
}

pub(crate) async fn redact_with_external_findings(
    result: &mut ExtractedDocument,
    config: &RedactionConfig,
    request: &ExternalRedactionRequest,
    limits: &SecurityLimits,
    surfaces: &impl RedactionSurfaces,
    cancel: Option<&CancellationToken>,
) -> Result<()> {
    surfaces.validate(result)?;
    config.validate()?;
    let external_terms = compile_external_findings(
        &result.content,
        &request.findings,
        request.offset_encoding,
        request.max_findings,
        config.min_score,
    )?;
    redact_counted(
        result,
        config,
        CompiledExternalFindings {
            terms: &external_terms,
            count: request.findings.len(),
            limit: Some(request.max_findings as usize),
        },
        request.include_configured_sources,
        (surfaces, limits),
        cancel,
    )
    .await
    .map(|_counter| ())
}

/// Like [`redact`], additionally returning the token to original-text map for
/// later rehydration. Only `RedactionStrategy::TokenReplace` allocations
/// appear in the map; `Mask`, `Hash`, and `Drop` are not reversible. The map
/// never touches disk here; encrypt it with
/// [`super::rehydration::encrypt_map`] and persistence stays with the caller.
#[cfg(feature = "redaction-rehydrate")]
#[cfg_attr(alef, alef(skip))]
pub async fn redact_capturing_rehydration_map(
    result: &mut ExtractedDocument,
    config: &RedactionConfig,
) -> Result<super::rehydration::RehydrationMap> {
    let limits = SecurityLimits::default();
    validate_owned_redaction_input(result, &limits)?;
    let counter = redact_counted(
        result,
        config,
        CompiledExternalFindings::default(),
        true,
        (&(), &limits),
        None,
    )
    .await?;
    Ok(counter.rehydration_map())
}

/// Redact `result` using `config` plus a caller-supplied entity stream, without
/// invoking a NER backend.
///
/// [`redact`] is this function with the entities the backend configured in
/// [`RedactionConfig::ner`] produced. Callers that already have an entity
/// stream — from `crate::enrich`, from the NER post-processor, or from their
/// own model — pass it here and skip the second inference pass. Entities of a
/// category the pattern engine already covers (email, phone, URL) are ignored:
/// the regex engine is the more reliable detector for those.
#[cfg_attr(alef, alef(skip))]
pub fn redact_with_entities(
    result: &mut ExtractedDocument,
    config: &RedactionConfig,
    entities: &[Entity],
) -> Result<()> {
    let limits = SecurityLimits::default();
    validate_owned_redaction_input(result, &limits)?;
    config.validate()?;
    let configured = compile_configured_findings(&result.content, config, &limits)?;
    let external_terms = NerTerms::build(with_decoded_forms(&result.content, configured.terms))?;
    redact_pass(result, config, entities, &external_terms, true, (&(), &limits))?;
    Ok(())
}

/// Shared body for [`redact`] and the map-capturing variant: runs the full
/// pass and hands back the token counter it used.
#[derive(Default)]
struct CompiledExternalFindings<'a> {
    terms: &'a [(PiiCategory, String)],
    count: usize,
    limit: Option<usize>,
}

async fn redact_counted(
    result: &mut ExtractedDocument,
    config: &RedactionConfig,
    external: CompiledExternalFindings<'_>,
    include_configured_sources: bool,
    context: (&impl RedactionSurfaces, &SecurityLimits),
    cancel: Option<&CancellationToken>,
) -> Result<TokenCounter> {
    let (surfaces, limits) = context;
    surfaces.validate(result)?;
    config.validate()?;
    if include_configured_sources {
        config.require_ner_for_name_categories()?;
    }
    #[cfg(feature = "tokio-runtime")]
    let configured = compile_configured_findings_async(&result.content, config, limits).await?;
    #[cfg(not(feature = "tokio-runtime"))]
    let configured = compile_configured_findings(&result.content, config, limits)?;
    let total_findings = configured.count.saturating_add(external.count);
    let security_limit = super::external::security_finding_limit(limits);
    let limit = external
        .limit
        .map_or(security_limit, |request_limit| security_limit.min(request_limit));
    if total_findings > limit {
        return Err(crate::XbergError::validation(format!(
            "RedactionConfig: {total_findings} findings exceed the effective redaction finding limit ({limit})"
        )));
    }
    let mut all_external_terms = configured.terms;
    all_external_terms.extend_from_slice(external.terms);
    let external_terms = NerTerms::build(with_decoded_forms(&result.content, all_external_terms))?;

    #[cfg(feature = "ner")]
    let entities: Vec<Entity> = match (include_configured_sources, &config.ner) {
        (true, Some(ner_config)) => {
            let active = active_categories(config);
            let mut usages = Vec::new();
            let detected: Result<Vec<Entity>> = async {
                let mut entities =
                    collect_ner_entities(&result.content, ner_config, &active, cancel, &mut usages).await?;
                // NER mentions are matched by text, so offsets into this second input are never applied. ~keep
                let (annotation_text, field_breaks) = annotation_text(result);
                if !annotation_text.is_empty() {
                    let found =
                        collect_ner_entities(&annotation_text, ner_config, &active, cancel, &mut usages).await?;
                    entities.extend(split_at_field_breaks(found, &field_breaks));
                }
                Ok(entities)
            }
            .await;
            if !usages.is_empty() {
                result.llm_usage.extend(usages);
            }
            detected?
        }
        _ => Vec::new(),
    };
    #[cfg(not(feature = "ner"))]
    let entities: Vec<Entity> = {
        // Only NER inference reads the token.
        let _ = cancel;
        if include_configured_sources && config.ner.is_some() {
            return Err(crate::core::config::redaction::ner_feature_missing_error());
        }
        Vec::new()
    };

    redact_pass(
        result,
        config,
        &entities,
        &external_terms,
        include_configured_sources,
        (surfaces, limits),
    )
}

/// Annotation authors, notes, subjects and marked text, one per line, and the byte offset of each line break it inserted
/// between two fields. The NER backend reads them apart from `content`, which does not list them
/// with `PdfConfig::annotations_in_content` off. A note that also occurs inside `content` is not
/// skipped: the backend can read it differently there. ~keep
#[cfg(feature = "ner")]
fn annotation_text(result: &ExtractedDocument) -> (String, Vec<usize>) {
    let mut text = String::new();
    let mut field_breaks = Vec::new();
    for field in result
        .annotations
        .iter()
        .flat_map(|annotation| {
            [
                annotation.author.as_deref(),
                annotation.content.as_deref(),
                annotation.subject.as_deref(),
                annotation.marked_text.as_deref(),
            ]
        })
        .flatten()
        .filter(|field| !field.trim().is_empty())
    {
        if !text.is_empty() {
            field_breaks.push(text.len());
            text.push('\n');
        }
        text.push_str(field);
    }
    (text, field_breaks)
}

/// Cut each mention at the line breaks `annotation_text` inserted between fields. A mention the
/// backend reads across two fields matches neither field's text, so each part is redacted alone;
/// a line break inside one field stays inside the mention. A mention whose offsets do not describe
/// its text is cut at every line break, which only over-splits. ~keep
#[cfg(feature = "ner")]
fn split_at_field_breaks(entities: Vec<Entity>, field_breaks: &[usize]) -> Vec<Entity> {
    entities
        .into_iter()
        .flat_map(|entity| {
            let (start, end) = (entity.start as usize, entity.end as usize);
            let described = end.checked_sub(start) == Some(entity.text.len());
            let cuts: Vec<usize> = if described {
                field_breaks
                    .iter()
                    .filter(|&&at| at >= start && at < end)
                    .map(|&at| at - start)
                    .collect()
            } else {
                entity.text.match_indices('\n').map(|(at, _)| at).collect()
            };
            let mut parts = Vec::new();
            let mut from = 0;
            for at in cuts.into_iter().chain([entity.text.len()]) {
                if let Some(part) = entity.text.get(from..at) {
                    parts.push(part);
                }
                from = at + 1;
            }
            parts
                .into_iter()
                .filter(|part| !part.trim().is_empty())
                .map(|part| Entity {
                    text: part.to_string(),
                    ..entity.clone()
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Rewrite every text-bearing field on `result` and populate its audit report.
fn redact_pass(
    result: &mut ExtractedDocument,
    config: &RedactionConfig,
    entities: &[Entity],
    external_terms: &NerTerms,
    include_configured_sources: bool,
    context: (&impl RedactionSurfaces, &SecurityLimits),
) -> Result<TokenCounter> {
    let (surfaces, limits) = context;
    if result.metadata.output_format.as_deref() == Some("html") && !surfaces.formatted_html() {
        return Err(crate::XbergError::validation(
            "HTML redaction requires verified renderer output",
        ));
    }
    if result.metadata.output_format.as_deref() == Some("djot")
        && surfaces.formatted_markup() != Some(VerifiedMarkup::Djot)
    {
        return Err(crate::XbergError::validation(
            "Djot redaction requires verified renderer output",
        ));
    }
    validate_nested_markup(result, limits.max_iterations)?;
    let active = if include_configured_sources {
        active_categories(config)
    } else {
        HashSet::new()
    };
    let categories = ordered_categories(&active);
    let countries = config.normalized_countries()?;
    let custom = if include_configured_sources {
        let budgeted_markup = surfaces.formatted_markup().is_some();
        let can_share_literals = !budgeted_markup && surfaces.formatted_literal_backup().is_none();
        compile_custom(
            config,
            budgeted_markup,
            can_share_literals.then_some(result.content.as_str()),
        )?
    } else {
        CompiledCustom::default()
    };
    let ner_terms = if include_configured_sources {
        compile_ner_terms(&result.content, entities, config)?
    } else {
        NerTerms::default()
    };

    let mut pass = RedactionPass {
        categories: &categories,
        countries: &countries,
        config,
        custom_regexes: &custom.regexes,
        custom_literals: custom.literals.as_ref(),
        custom_literal_count: custom.literal_count,
        html_pattern_caps: &custom.html_pattern_caps,
        ner_terms: &ner_terms,
        external_terms,
        include_configured_sources,
        counter: TokenCounter::new(),
        findings: Vec::new(),
        surface: None,
        nested_surface: None,
        plans: SurfacePlans::default(),
        limits,
    };

    pass.plans = pass.plan_surfaces(result, surfaces, limits)?;
    if let Some(FormattedPlan::Literal(plan)) = &pass.plans.formatted {
        pass.findings.try_reserve_exact(plan.matches.len()).map_err(|_| {
            crate::XbergError::validation("formatted literal Markdown redaction: requested helper capacity limit")
        })?;
    }
    pass.redact_document(result, 0);
    if surfaces.formatted_finishes_as_binary()
        && let Some(markdown) = result.formatted_content.as_deref()
    {
        pass.verify_binary_math(markdown, limits)?;
    }

    let findings = std::mem::take(&mut pass.findings);
    let total_redacted = findings.len() as u32;
    result.redaction_report = Some(RedactionReport {
        findings,
        total_redacted,
    });

    Ok(pass.counter)
}

pub(crate) fn validate_owned_redaction_input(doc: &ExtractedDocument, limits: &SecurityLimits) -> Result<()> {
    let mut remaining = limits.max_iterations;
    validate_redaction_tree(doc, 0, &mut remaining, true)
}

pub(crate) fn validate_nested_markup(doc: &ExtractedDocument, max_iterations: usize) -> Result<()> {
    let mut remaining = max_iterations;
    validate_redaction_tree(doc, 0, &mut remaining, false)
}

fn validate_redaction_tree(
    doc: &ExtractedDocument,
    depth: usize,
    remaining: &mut usize,
    reject_packages: bool,
) -> Result<()> {
    if reject_packages
        && crate::plugins::registry::holds_encoded_package(doc.metadata.output_format.as_deref(), &doc.content)
    {
        return Err(crate::XbergError::validation(
            "Cannot redact a packaged document; apply redaction before generating the DOCX or PDF",
        ));
    }
    if !reject_packages
        && let Some(FormatMetadata::Code(code)) = &doc.metadata.format
        && code
            .data
            .as_ref()
            .is_some_and(|data| exceeds_block_nesting_depth(data, 0))
    {
        return Err(crate::XbergError::validation(
            "Redaction exceeds the block nesting depth limit",
        ));
    }
    let images = doc.images.as_slice();
    let children = doc.children.as_slice();
    *remaining = remaining
        .checked_sub(images.len())
        .and_then(|n| n.checked_sub(children.len()))
        .ok_or_else(|| crate::XbergError::validation("Nested redaction exceeds the document inspection limit"))?;
    let descendants = images
        .iter()
        .filter_map(|image| image.ocr_result.as_deref())
        .chain(children.iter().map(|child| child.result.as_ref()));
    for nested in descendants {
        if depth >= MAX_NESTED_DOCUMENT_DEPTH {
            return Err(crate::XbergError::validation(
                "Nested redaction exceeds the document depth limit",
            ));
        }
        if nested.metadata.output_format.as_deref() == Some("html") {
            return Err(crate::XbergError::validation(
                "Nested HTML redaction requires verified renderer output",
            ));
        }
        if nested.metadata.output_format.as_deref() == Some("djot") {
            return Err(crate::XbergError::validation(
                "Nested Djot redaction requires verified renderer output",
            ));
        }
        validate_redaction_tree(nested, depth + 1, remaining, reject_packages)?;
    }
    Ok(())
}

/// Whether the data tree reaches deeper than the redaction walk follows it.
fn exceeds_block_nesting_depth(node: &CodeDataNode, depth: usize) -> bool {
    !node.children.is_empty()
        && (depth >= MAX_BLOCK_NESTING_DEPTH
            || node
                .children
                .iter()
                .any(|child| exceeds_block_nesting_depth(child, depth + 1)))
}

/// Fail when a table cell or column label of `doc` or a document nested in it holds Markdown
/// whose visible reading cannot be built within `limits`: a term split by its markup could not be
/// found there. A text without ASCII punctuation holds no markup and is not read. ~keep
fn verify_table_text_readable(doc: &ExtractedDocument, limits: &SecurityLimits, depth: usize) -> Result<()> {
    let pages = doc.pages.as_slice();
    let tables = doc.tables.iter().map(std::sync::Arc::as_ref).chain(
        pages
            .iter()
            .flat_map(|page| page.tables.iter().map(std::sync::Arc::as_ref)),
    );
    for table in tables {
        let texts = table.cells.iter().flatten().chain(table.columns.iter().flatten());
        for text in texts {
            if text.bytes().any(|byte| byte.is_ascii_punctuation())
                && crate::rendering::VisibleMarkdown::parse(text, limits).is_none()
            {
                return Err(crate::XbergError::validation(
                    "Cannot prove complete table cell redaction",
                ));
            }
        }
    }
    if depth >= MAX_NESTED_DOCUMENT_DEPTH {
        return Ok(());
    }
    let images = doc.images.as_slice();
    let children = doc.children.as_slice();
    let nested = images
        .iter()
        .filter_map(|image| image.ocr_result.as_deref())
        .chain(children.iter().map(|child| child.result.as_ref()));
    for nested in nested {
        verify_table_text_readable(nested, limits, depth + 1)?;
    }
    Ok(())
}

/// One document-wide redaction pass.
///
/// Owns the compiled matcher set, the strategy counter, and the audit findings
/// so that every field is rewritten by exactly the same matchers. Holding the
/// matchers here is what makes NER-derived terms reach fields other than
/// `content` (xberg-io/xberg#202).
/// How a Markdown surface was made, as the surfaces record it.
#[derive(Clone, Copy)]
struct MarkdownOrigin<'s> {
    tag_exemptions: bool,
    /// The Markdown writer made the text, so its dollar math is escaped as Markdown text. A page
    /// is always written by it; formatted text from an extractor or a custom renderer is not.
    written_by_xberg: bool,
    finishes_as_binary: bool,
    /// See [`RedactionSurfaces::formatted_symbols`].
    symbols: &'s [String],
    /// See [`RedactionSurfaces::formatted_kept_tags`].
    kept_tags: &'s [String],
}

fn without_symbols(markdown: &str, symbols: &[String]) -> String {
    symbols
        .iter()
        .fold(markdown.to_owned(), |text, symbol| text.replace(symbol.as_str(), ""))
}

/// `markdown` without each of the `tags`, which are sorted and start with `<`.
fn without_kept_tags(markdown: &str, tags: &[String]) -> String {
    let mut output = String::with_capacity(markdown.len());
    let mut written = 0;
    for (start, _) in markdown.match_indices('<') {
        if start < written {
            continue;
        }
        let rest = &markdown[start..];
        // The only tag that can start `rest` is the last one that does not sort after it. ~keep
        let at = tags.partition_point(|tag| tag.as_str() <= rest);
        let Some(tag) = tags[..at].last().filter(|tag| rest.starts_with(tag.as_str())) else {
            continue;
        };
        output.push_str(&markdown[written..start]);
        written = start + tag.len();
    }
    output.push_str(&markdown[written..]);
    output
}

struct RedactionPass<'a> {
    categories: &'a [PiiCategory],
    countries: &'a [String],
    config: &'a RedactionConfig,
    custom_regexes: &'a [(String, regex::Regex)],
    custom_literals: Option<&'a LiteralMatcher<'a>>,
    custom_literal_count: usize,
    html_pattern_caps: &'a [usize],
    ner_terms: &'a NerTerms,
    external_terms: &'a NerTerms,
    include_configured_sources: bool,
    counter: TokenCounter,
    findings: Vec<RedactionFinding>,
    /// The field being rewritten, `None` for `content`, as findings record it.
    surface: Option<&'static str>,
    /// The field of the top document that holds the embedded document being rewritten.
    nested_surface: Option<&'static str>,
    plans: SurfacePlans<'a>,
    limits: &'a SecurityLimits,
}

impl<'a> RedactionPass<'a> {
    fn plan_surfaces(
        &self,
        doc: &ExtractedDocument,
        surfaces: &'a impl RedactionSurfaces,
        limits: &SecurityLimits,
    ) -> Result<SurfacePlans<'a>> {
        if surfaces.formatted_markdown() || surfaces.html_heading_sources().is_some() {
            self.verify_html_heading_redaction(doc, surfaces.html_heading_sources(), limits)?;
        }
        verify_table_text_readable(doc, limits, 0)?;
        if let Some(kind) = surfaces.formatted_markup() {
            return self.plan_verified_surfaces(doc, surfaces, limits, kind);
        }
        let mut plans = SurfacePlans::default();
        if let Some(source) = surfaces.formatted_literal_backup() {
            plans.formatted = Some(FormattedPlan::Literal(literal_plan::plan(
                source,
                Matchers {
                    categories: self.categories,
                    countries: self.countries,
                    requested: &self.config.categories,
                    custom: self.custom_regexes,
                    ner: self.ner_terms,
                    external: self.external_terms,
                    builtins: self.include_configured_sources,
                },
                limits,
                self.config.strategy,
            )?));
        } else if surfaces.discard_formatted() {
            plans.formatted = Some(FormattedPlan::ProcessorDiscard);
        } else if surfaces.formatted_markdown()
            && let Some(text) = doc.formatted_content.as_deref()
        {
            plans.formatted = Some(self.plan_markdown(
                text,
                Some(&doc.content),
                MarkdownOrigin {
                    tag_exemptions: surfaces.formatted_tag_exemptions(),
                    written_by_xberg: surfaces.formatted_written_by_xberg(),
                    finishes_as_binary: surfaces.formatted_finishes_as_binary(),
                    symbols: surfaces.formatted_symbols(),
                    kept_tags: surfaces.formatted_kept_tags(),
                },
                surfaces.formatted_owned_tags(),
                surfaces.formatted_plain_annotation_separator(),
                limits,
            )?);
        }
        for (index, page) in doc.pages.iter().enumerate() {
            if !surfaces.page_markdown(index) {
                continue;
            }
            let plan = self.plan_page(&page.content, index, surfaces, limits)?;
            plans.pages.insert(index, plan);
        }
        Ok(plans)
    }

    fn verify_html_heading_redaction(
        &self,
        doc: &ExtractedDocument,
        sources: Option<&[crate::extraction::derive::surfaces::HtmlHeadingSource]>,
        limits: &SecurityLimits,
    ) -> Result<()> {
        let unproved = || crate::XbergError::validation("Cannot prove complete styled HTML heading redaction");
        let sources = sources.unwrap_or_default();
        if sources
            .iter()
            .any(|source| source.unproved_markup && !self.applicable_matches(&source.text).is_empty())
        {
            return Err(unproved());
        }

        let Some(html) = doc.metadata.format.as_ref().and_then(|format| format.html()) else {
            return Ok(());
        };
        let paired = sources.len() == html.headers.len();
        for (index, heading) in html.headers.iter().enumerate() {
            let text = &heading.text;
            let source = sources
                .get(index)
                .filter(|source| paired && source.level == heading.level);
            if source.is_some_and(|source| source.text == *text) {
                continue;
            }
            let projection = crate::rendering::VisibleMarkdown::parse(text, limits).ok_or_else(unproved)?;
            if source.is_some_and(|source| {
                source.styled_metadata.as_deref() == Some(text)
                    && projection.text != source.text
                    && !self.applicable_matches(&source.text).is_empty()
            }) {
                return Err(unproved());
            }
            let sensitive = match_ranges(&self.applicable_matches(&projection.text));
            if !projection.covered(&sensitive, &match_ranges(&self.applicable_matches(text))) {
                return Err(unproved());
            }
        }
        Ok(())
    }

    fn applicable_matches(&self, text: &str) -> Vec<PatternMatch> {
        self.matches_for(text)
            .into_iter()
            .filter(|finding| is_applicable(text, finding))
            .collect()
    }

    fn verify_binary_math(&self, markdown: &str, limits: &SecurityLimits) -> Result<()> {
        let invalid = || crate::XbergError::validation("Cannot prove complete binary document math redaction");
        let projection = crate::rendering::VisibleMarkdown::parse_binary(markdown, limits).ok_or_else(invalid)?;
        if projection.has_normalized_math()
            && projection.has_normalized_math_match(&match_ranges(&self.applicable_matches(&projection.text)))
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn plan_markdown(
        &self,
        text: &str,
        plain: Option<&str>,
        origin: MarkdownOrigin<'_>,
        owned_tags: Option<&[std::ops::Range<usize>]>,
        plain_annotation_separator: Option<usize>,
        limits: &SecurityLimits,
    ) -> Result<FormattedPlan> {
        let invalid = || crate::XbergError::validation("Cannot prove complete generated Markdown redaction coverage");
        let projection =
            crate::rendering::VisibleMarkdown::read(text, limits, origin.written_by_xberg).map_err(|exceeded| {
                match exceeded {
                    Some(limit) => crate::XbergError::validation(format!(
                        "Cannot prove complete generated Markdown redaction coverage: the document exceeds \
                     security_limits.{limit}"
                    )),
                    None => invalid(),
                }
            })?;
        // Plain text holds a kept tag too, so there is no other form to return. ~keep
        if self.split_by_kept_tags(text, &projection.text, origin, limits) {
            return Err(invalid());
        }
        if self.split_by_symbols(text, &projection.text, origin, limits) {
            plain.ok_or_else(|| crate::XbergError::validation("Generated Markdown has no verified plain backup"))?;
            return Ok(FormattedPlan::Discard);
        }
        let sensitive = match_ranges(&self.applicable_matches(&projection.text));
        if let Some(matches) = content_matches(text, self.applicable_matches(text), origin.tag_exemptions, owned_tags)
            && projection.covered(&sensitive, &match_ranges(&matches))
        {
            return Ok(FormattedPlan::Preserve(matches));
        }
        let plain =
            plain.ok_or_else(|| crate::XbergError::validation("Generated Markdown has no verified plain backup"))?;
        let selected = self.applicable_matches(plain);
        let correspondence = projection
            .on_plain(plain, plain_annotation_separator)
            .ok_or_else(invalid)?;
        if !correspondence.covered(&sensitive, &match_ranges(&selected)) {
            return Err(invalid());
        }
        if origin.finishes_as_binary && projection.has_escaped_math_match(&sensitive) {
            return Ok(FormattedPlan::RebuildBinaryMarkdown);
        }
        Ok(FormattedPlan::Discard)
    }

    /// Whether `markdown` holds a match that only shows once the caller's own marks are left out.
    /// `visible` is the reading of `markdown` with them.
    fn split_by_symbols(
        &self,
        markdown: &str,
        visible: &str,
        origin: MarkdownOrigin<'_>,
        limits: &SecurityLimits,
    ) -> bool {
        let joined = without_symbols(markdown, origin.symbols);
        joined.len() != markdown.len() && self.reveals_match(&joined, visible, origin, limits)
    }

    /// Whether `markdown` holds a match that only shows to a reader who does not see the tags kept
    /// from the source. `visible` is the reading of `markdown` with them.
    fn split_by_kept_tags(
        &self,
        markdown: &str,
        visible: &str,
        origin: MarkdownOrigin<'_>,
        limits: &SecurityLimits,
    ) -> bool {
        if origin.kept_tags.is_empty() {
            return false;
        }
        let joined = without_symbols(markdown, origin.symbols);
        let untagged = without_kept_tags(&joined, origin.kept_tags);
        untagged.len() != joined.len() && self.reveals_match(&untagged, visible, origin, limits)
    }

    /// Whether reading `markdown` finds a match more often than `visible` holds it.
    fn reveals_match(
        &self,
        markdown: &str,
        visible: &str,
        origin: MarkdownOrigin<'_>,
        limits: &SecurityLimits,
    ) -> bool {
        let Ok(reading) = crate::rendering::VisibleMarkdown::read(markdown, limits, origin.written_by_xberg) else {
            return true;
        };
        let mut shown: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for range in match_ranges(&self.applicable_matches(visible)) {
            *shown.entry(&visible[range]).or_default() += 1;
        }
        match_ranges(&self.applicable_matches(&reading.text))
            .into_iter()
            .any(|range| match shown.get_mut(&reading.text[range]) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    false
                }
                _ => true,
            })
    }

    fn plan_verified_surfaces(
        &self,
        doc: &ExtractedDocument,
        surfaces: &'a impl RedactionSurfaces,
        limits: &SecurityLimits,
        kind: VerifiedMarkup,
    ) -> Result<SurfacePlans<'a>> {
        let html = kind == VerifiedMarkup::Html;
        let budget = HtmlBudget::new(limits);
        let plan = |plain: &str, render_html| {
            if plain.len() > limits.max_content_size || plain.len() > u32::MAX as usize {
                return Err(html_budget_error());
            }
            HtmlPlan::new(
                plain,
                self.bounded_html_matches(plain, &budget)?,
                self.config.strategy,
                &budget,
                render_html,
            )
        };
        let mut plans = SurfacePlans {
            formatted: Some(FormattedPlan::VerifiedMarkup {
                plan: plan(&doc.content, html)?,
                kind,
            }),
            ..SurfacePlans::default()
        };
        for (index, page) in doc.pages.iter().enumerate() {
            let source = surfaces.page_markup_backup(index);
            let plan = plan(source.unwrap_or(&page.content), html && source.is_some())?;
            plans.pages.insert(index, PagePlan::Html { plan, source });
        }
        Ok(plans)
    }

    fn bounded_html_matches(&self, text: &str, budget: &HtmlBudget) -> Result<Vec<PatternMatch>> {
        let mut matches = Vec::new();
        if self.include_configured_sources {
            for category in self.categories {
                budget.charge(text.len().saturating_add(1))?;
                visit_category_in(
                    text,
                    category,
                    self.countries,
                    &mut |_| budget.charge(1),
                    &mut |matched| budget.record(&mut matches, matched, category),
                    &mut |bytes| budget.reserve(bytes),
                )?;
            }
        }
        let custom = self.custom_regexes.iter().enumerate().map(|(index, (label, regex))| {
            (
                PiiCategory::Custom(label.clone()),
                regex,
                index
                    .checked_sub(self.custom_literal_count)
                    .map(|index| self.html_pattern_caps[index]),
            )
        });
        let requested = &self.config.categories;
        let excluded = |category: &PiiCategory| {
            !requested.is_empty() && !matches!(category, PiiCategory::Custom(_)) && !requested.contains(category)
        };
        for (category, regex, pattern_cap) in custom {
            if excluded(&category) {
                continue;
            }
            append_html_regex_matches(text, &category, regex, pattern_cap, budget, &mut matches)?;
        }
        for terms in [self.ner_terms, self.external_terms] {
            if terms.is_empty() {
                continue;
            }
            budget.charge(text.len().saturating_add(1))?;
            for (category, span) in terms.find_charged(text, &mut || budget.charge(1))? {
                if excluded(category) {
                    continue;
                }
                budget.record(
                    &mut matches,
                    BorrowedMatch {
                        start: span.start,
                        end: span.end,
                        text: &text[span],
                        detector: None,
                    },
                    category,
                )?;
            }
        }
        let sort_work = (usize::BITS - matches.len().leading_zeros()) as usize;
        budget.charge(matches.len().checked_mul(sort_work).ok_or_else(html_budget_error)?)?;
        let mut selected = dedupe_overlaps(matches);
        selected.retain(|finding| is_applicable(text, finding));
        Ok(selected)
    }

    fn plan_page(
        &self,
        text: &str,
        index: usize,
        surfaces: &impl RedactionSurfaces,
        limits: &SecurityLimits,
    ) -> Result<PagePlan<'a>> {
        let source = surfaces.page_backup(index);
        if !surfaces.page_is_literal(index)
            && let FormattedPlan::Preserve(matches) = self.plan_markdown(
                text,
                source,
                MarkdownOrigin {
                    tag_exemptions: surfaces.page_tag_exemptions(index),
                    written_by_xberg: true,
                    finishes_as_binary: false,
                    symbols: surfaces.formatted_symbols(),
                    kept_tags: surfaces.formatted_kept_tags(),
                },
                surfaces.page_owned_tags(index),
                None,
                limits,
            )?
        {
            return Ok(PagePlan::Preserve(matches));
        }
        let source = source
            .ok_or_else(|| crate::XbergError::validation("Generated Markdown page has no verified plain backup"))?;
        Ok(PagePlan::Plain {
            source: source.to_owned(),
            matches: self.applicable_matches(source),
        })
    }

    /// Every match in `text`, deduped and in ascending byte order.
    fn matches_for(&self, text: &str) -> Vec<PatternMatch> {
        self.matches_from(text, self.include_configured_sources)
    }

    /// [`Self::matches_for`], with the built-in detectors on only when `builtins` is set.
    fn matches_from(&self, text: &str, builtins: bool) -> Vec<PatternMatch> {
        let mut matches = if builtins {
            scan_text_normalized(text, self.categories, self.countries)
        } else {
            Vec::new()
        };

        if let Some(literals) = self.custom_literals {
            literals.append_matches(text, &mut matches);
        }
        let custom = self
            .custom_regexes
            .iter()
            .map(|(label, regex)| (PiiCategory::Custom(label.clone()), regex));
        matches.extend(scan_regexes(text, custom));

        // NER mentions come before external findings: input order decides same-span ties. ~keep
        matches.extend(
            [self.ner_terms, self.external_terms]
                .into_iter()
                .flat_map(|terms| terms.find(text))
                .map(|(category, span)| PatternMatch {
                    start: span.start,
                    end: span.end,
                    category: category.clone(),
                    text: text[span].to_string(),
                    country: None,
                    identifier: None,
                }),
        );

        if !self.config.categories.is_empty() {
            let requested = &self.config.categories;
            matches.retain(|m| matches!(m.category, PiiCategory::Custom(_)) || requested.contains(&m.category));
        }
        // A zero-length or inverted span carries no PII and would either insert a
        // stray token or underflow the interval dedupe. ~keep
        matches.retain(|m| m.start < m.end);
        dedupe_overlaps(matches)
    }

    /// Rewrite `text`, recording one finding per replacement that was actually
    /// applied.
    ///
    /// A match whose span is not a valid slice of `text`, or whose slice no
    /// longer holds the matched text, is skipped and produces no finding. The
    /// audit trail must never claim a redaction that did not happen — a false
    /// audit trail is worse than a visibly missing one (xberg-io/xberg#201).
    fn redact(&mut self, text: &str) -> String {
        let matches = self.matches_for(text);
        self.apply_matches(text, matches)
    }

    fn apply_matches(&mut self, text: &str, matches: Vec<PatternMatch>) -> String {
        self.apply_matches_tracked(text, matches).0
    }

    /// [`Self::apply_matches`], also returning where the text changed.
    fn apply_matches_tracked(&mut self, text: &str, matches: Vec<PatternMatch>) -> (String, Vec<Edit>) {
        if matches.is_empty() {
            return (text.to_string(), Vec::new());
        }

        // Replacements are allocated in ascending order, so TokenReplace numbering
        // follows reading order. ~keep
        let mut applied: Vec<(usize, usize, String)> = Vec::with_capacity(matches.len());
        for m in &matches {
            if !is_applicable(text, m) {
                continue;
            }
            let replacement = self.record_match(m);
            applied.push((m.start, m.end, replacement));
        }

        (splice(String::new(), text, &applied), edits_of(&applied))
    }

    fn record_match(&mut self, matched: &PatternMatch) -> String {
        let replacement = apply_strategy(
            self.config.strategy,
            &matched.text,
            &matched.category,
            &mut self.counter,
        );
        self.findings.push(RedactionFinding {
            start: matched.start as u32,
            end: matched.end as u32,
            category: matched.category.clone(),
            strategy: self.config.strategy,
            replacement_token: replacement.clone(),
            country: matched.country.clone(),
            identifier: matched.identifier.clone(),
            surface: self.finding_surface(),
        });
        replacement
    }

    fn finding_surface(&self) -> Option<String> {
        self.nested_surface.or(self.surface).map(str::to_string)
    }

    fn apply_html_plan(&mut self, source: &str, mut plan: HtmlPlan) -> (String, Option<String>, Vec<Edit>) {
        let mut previous_end = 0;
        let mut edits = Vec::with_capacity(plan.matches.len());
        for matched in &plan.matches {
            plan.plain.push_str(&source[previous_end..matched.start]);
            let replacement = self.record_match(matched);
            edits.push((matched.start, matched.end, replacement.len()));
            plan.plain.push_str(&replacement);
            previous_end = matched.end;
        }
        plan.plain.push_str(&source[previous_end..]);
        let (plain, html) = plan.finish();
        (plain, html, edits)
    }

    /// Returns the rewritten source of `plan` and where it changed.
    fn apply_literal(&mut self, mut plan: LiteralPlan) -> (String, Vec<Edit>) {
        for finding in plan.matches {
            let text = if finding.decoded { &plan.decoded } else { &plan.source };
            let identity = &text[finding.identity];
            let replacement = apply_strategy(self.config.strategy, identity, &finding.category, &mut self.counter);
            self.findings.push(RedactionFinding {
                start: finding.raw.start as u32,
                end: finding.raw.end as u32,
                category: finding.category,
                strategy: self.config.strategy,
                replacement_token: replacement.clone(),
                country: finding.detector.map(|detector| detector.country.to_string()),
                identifier: finding.detector.map(|detector| detector.id.to_string()),
                surface: self.finding_surface(),
            });
            // Drop preflights data and owned syntax removals together; finding spans remain original. ~keep
            if !matches!(self.config.strategy, crate::types::redaction::RedactionStrategy::Drop) {
                plan.replacements
                    .push((finding.raw.start, finding.raw.end, replacement));
            }
        }
        let edits = edits_of(&plan.replacements);
        (splice(plan.output, &plan.source, &plan.replacements), edits)
    }

    /// [`Self::redact`] for a surface that can hold a JSON rendering. Each string value is
    /// matched as the text it encodes and written back escaped; findings keep their offsets into
    /// `text`. A match found in the serialized form is applied to every value it touches, except
    /// the kind tags, which hold no document text. ~keep
    fn redact_rendering(&mut self, text: &str) -> String {
        self.redact_rendering_tracked(text).0
    }

    /// [`Self::redact_rendering`], also returning where the text changed, or `None` when the
    /// rendering was written anew and its old offsets cannot be followed.
    fn redact_rendering_tracked(&mut self, text: &str) -> (String, Option<Vec<Edit>>) {
        let Some(values) = string_values(text) else {
            let matches = self.matches_for(text);
            let (redacted, edits) = self.apply_matches_tracked(text, matches);
            let written = drop_stale_annotations(text, redacted.clone());
            let edits = (written == redacted).then_some(edits);
            return (written, edits);
        };
        let serialized = self.matches_for(text);
        let mut first = 0;
        let mut literals = Vec::new();
        let mut raw_edits = Vec::new();
        for value in values {
            while serialized.get(first).is_some_and(|m| m.end <= value.literal.start) {
                first += 1;
            }
            let touching = serialized[first..]
                .iter()
                .take_while(|m| !value.is_tag && m.start < value.literal.end);
            let applied = self.apply_decoded(&value, touching);
            if !applied.is_empty() {
                raw_edits.extend(encoded_edits(&value, &applied));
                let rewritten = splice(String::new(), &value.decoded, &applied);
                let literal = serde_json::Value::String(rewritten).to_string();
                literals.push((value.literal.start, value.literal.end, literal));
            }
        }
        let written = drop_stale_annotations(text, splice(String::new(), text, &literals));
        let edits = (written == splice(String::new(), text, &raw_edits)).then(|| edits_of(&raw_edits));
        (written, edits)
    }

    /// Match `value` as the text it encodes, adding the `serialized` matches found in its
    /// encoded form, and record the findings at their place in the encoded text. Returns the
    /// replacements to make in `value.decoded`.
    fn apply_decoded<'m>(
        &mut self,
        value: &StringValue,
        serialized: impl Iterator<Item = &'m PatternMatch>,
    ) -> Vec<(usize, usize, String)> {
        let mut matches = self.matches_for(&value.decoded);
        for found in serialized {
            let Some(span) = value.decoded_span(&(found.start..found.end)) else {
                continue;
            };
            matches.push(PatternMatch {
                start: span.start,
                end: span.end,
                text: value.decoded[span].to_string(),
                ..found.clone()
            });
        }
        let mut applied = Vec::new();
        for mut matched in dedupe_overlaps(matches) {
            if !is_applicable(&value.decoded, &matched) {
                continue;
            }
            let (start, end) = (matched.start, matched.end);
            matched.start = value.raw_position(start);
            matched.end = value.raw_position(end);
            applied.push((start, end, self.record_match(&matched)));
        }
        applied
    }

    /// [`Self::redact`] for a piece of a JSON rendering, such as a chunk of it. The first
    /// `escape_tail` bytes finish an escape sequence that the cut split. ~keep
    fn redact_fragment(&mut self, text: &str, escape_tail: usize) -> String {
        let serialized = self.matches_for(text);
        let value = decode_fragment(text, escape_tail);
        let applied = self.apply_decoded(&value, serialized.iter());
        splice(String::new(), text, &encoded_edits(&value, &applied))
    }

    /// Rewrite a string field in place.
    fn redact_in_place(&mut self, text: &mut String) {
        let redacted = self.redact(text);
        *text = redacted;
    }

    /// Rewrite an optional string field in place.
    fn redact_optional(&mut self, text: &mut Option<String>) {
        if let Some(text) = text.as_mut() {
            self.redact_in_place(text);
        }
    }

    /// Rewrite a raw PDF date string without the built-in detectors: its digits can pass the card
    /// number check. Custom terms, NER mentions and external findings still apply. ~keep
    fn redact_raw_date(&mut self, date: &mut Option<String>) {
        if let Some(date) = date.as_mut() {
            let matches = self.matches_from(date, false);
            *date = self.apply_matches(date, matches);
        }
    }

    fn redact_all(&mut self, texts: &mut [String]) {
        for text in texts {
            self.redact_in_place(text);
        }
    }

    fn redact_attributes(&mut self, attributes: &mut [KeyValueAttribute]) {
        for attribute in attributes {
            self.redact_in_place(&mut attribute.key);
            self.redact_in_place(&mut attribute.value);
        }
    }

    fn redact_measure(&mut self, measure: Option<&mut MeasureData>) {
        if let Some(measure) = measure {
            self.redact_optional(&mut measure.subtype);
            self.redact_optional(&mut measure.scale_ratio);
            self.redact_optional(&mut measure.origin);
        }
    }

    fn redact_preprocessing(&mut self, preprocessing: Option<&mut ImagePreprocessingMetadata>) {
        if let Some(preprocessing) = preprocessing {
            self.redact_in_place(&mut preprocessing.resample_method);
            self.redact_optional(&mut preprocessing.resize_error);
        }
    }

    fn redact_annotation_kind(&mut self, kind: &mut AnnotationKind) {
        match kind {
            AnnotationKind::Link { url, title } => {
                self.redact_in_place(url);
                self.redact_optional(title);
            }
            AnnotationKind::Color { value } | AnnotationKind::FontSize { value } => {
                self.redact_in_place(value);
            }
            AnnotationKind::Custom { name, value } => {
                self.redact_in_place(name);
                self.redact_optional(value);
            }
            AnnotationKind::Bold
            | AnnotationKind::Italic
            | AnnotationKind::Underline
            | AnnotationKind::Strikethrough
            | AnnotationKind::Code
            | AnnotationKind::Subscript
            | AnnotationKind::Superscript
            | AnnotationKind::Highlight => {}
        }
    }

    /// Redact every string and number in a JSON value tree in place. Keys are left alone;
    /// only values are masked.
    fn redact_json_value(&mut self, value: &mut serde_json::Value) {
        match value {
            serde_json::Value::String(text) => self.redact_in_place(text),
            serde_json::Value::Number(number) => {
                // The digits of a fraction read as a code of their own to the built-in detectors. ~keep
                let builtins = self.include_configured_sources && !number.is_f64();
                let text = number.to_string();
                let matches = self.matches_from(&text, builtins);
                if !matches.is_empty() {
                    *value = serde_json::Value::String(self.apply_matches(&text, matches));
                }
            }
            serde_json::Value::Array(items) => {
                for item in items.iter_mut() {
                    self.redact_json_value(item);
                }
            }
            serde_json::Value::Object(map) => {
                for value in map.values_mut() {
                    self.redact_json_value(value);
                }
            }
            serde_json::Value::Null | serde_json::Value::Bool(_) => {}
        }
    }

    /// [`Self::redact_json_value`] for a tree whose numbers are measurements the extractor made,
    /// such as positions and counts.
    fn redact_json_strings(&mut self, value: &mut serde_json::Value) {
        match value {
            serde_json::Value::String(text) => self.redact_in_place(text),
            serde_json::Value::Array(items) => {
                for item in items.iter_mut() {
                    self.redact_json_strings(item);
                }
            }
            serde_json::Value::Object(map) => {
                for value in map.values_mut() {
                    self.redact_json_strings(value);
                }
            }
            serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {}
        }
    }

    /// Rewrite `content` and `formatted_content`. Returns where `content` changed, or `None` when
    /// its old offsets cannot be followed into the new text.
    fn redact_primary_surfaces(&mut self, doc: &mut ExtractedDocument, depth: usize) -> Option<Vec<Edit>> {
        let plan = match (depth == 0).then(|| self.plans.formatted.take()).flatten() {
            Some(FormattedPlan::Literal(plan)) => {
                let source_is_content = plan.source == doc.content;
                self.surface = (!source_is_content).then_some("formatted_content");
                let (content, edits) = self.apply_literal(plan);
                let unchanged = content == doc.content;
                doc.content = content;
                doc.formatted_content = None;
                crate::core::diagnostics::push_warning(
                    &mut doc.processing_warnings,
                    "output_format",
                    "A post-processor edited formatted text; its current literal data was redacted \
                     and returned as plain text",
                );
                return if unchanged {
                    Some(Vec::new())
                } else {
                    source_is_content.then_some(edits)
                };
            }
            Some(FormattedPlan::VerifiedMarkup { plan, kind }) => {
                let (content, formatted, edits) = self.apply_html_plan(&doc.content, plan);
                (doc.content, doc.formatted_content) = (content, formatted);
                if kind == VerifiedMarkup::Djot
                    && let Some(pages) = doc.metadata.pages.as_mut()
                {
                    pages.boundaries = Vec::new();
                }
                let message = match kind {
                    VerifiedMarkup::Html => {
                        "HTML was rebuilt from verified redacted plain text. Original formatting was removed. \
                         Finding offsets refer to the original plain text"
                    }
                    VerifiedMarkup::Djot => {
                        "Djot rendering was discarded. Verified redacted plain text is returned. \
                         Finding offsets refer to the original plain text"
                    }
                };
                crate::core::diagnostics::push_warning(&mut doc.processing_warnings, "output_format", message);
                return Some(edits);
            }
            plan => plan,
        };
        // A nested result that its own pipeline already packaged (DOCX, PDF) holds base64 in
        // `content`. That pipeline ran with the same redaction config and redacted the
        // text before packaging it; masking a stretch of the encoding would corrupt it.
        // Owned-document entry points reject these packages before reaching this pass.
        let packaged = depth > 0
            && crate::plugins::registry::holds_encoded_package(doc.metadata.output_format.as_deref(), &doc.content);
        let mut edits = Some(Vec::new());
        if !packaged {
            let content = std::mem::take(&mut doc.content);
            (doc.content, edits) = self.redact_rendering_tracked(&content);
        }

        self.surface = Some("formatted_content");
        self.redact_formatted_surface(doc, plan);
        edits
    }

    fn redact_formatted_surface(&mut self, doc: &mut ExtractedDocument, plan: Option<FormattedPlan>) {
        doc.formatted_content = match (plan, doc.formatted_content.take()) {
            (Some(FormattedPlan::ProcessorDiscard), _) => {
                crate::core::diagnostics::push_warning(
                    &mut doc.processing_warnings,
                    "output_format",
                    "A post-processor changed the captured document text; the unproved rendering was discarded \
                     and current redacted plain text is returned",
                );
                None
            }
            (Some(FormattedPlan::Preserve(matches)), Some(formatted)) => Some(self.apply_matches(&formatted, matches)),
            (Some(FormattedPlan::RebuildBinaryMarkdown), Some(_)) => {
                crate::core::diagnostics::push_warning(
                    &mut doc.processing_warnings,
                    "output_format",
                    "Formatted Markdown contained a redaction crossing generated syntax; the binary document was \
                     rebuilt from redacted plain text",
                );
                Some(literal_binary_markdown(&doc.content))
            }
            (Some(FormattedPlan::Discard), Some(_)) => {
                crate::core::diagnostics::push_warning(
                    &mut doc.processing_warnings,
                    "output_format",
                    "Formatted Markdown contained a redaction crossing generated syntax; rendering was discarded \
                     and redacted plain text is returned",
                );
                None
            }
            (_, Some(formatted)) => Some(self.redact_rendering(&formatted)),
            (_, None) => None,
        };
    }

    /// Rewrite every text surface of `doc`, recursing into embedded
    /// sub-documents up to [`MAX_NESTED_DOCUMENT_DEPTH`].
    fn redact_document(&mut self, doc: &mut ExtractedDocument, depth: usize) {
        let incoming_warnings = doc.processing_warnings.len();
        // These trees are second copies of the text, and element output is built from the first
        // one when it is present. ~keep
        doc.internal_document = None;
        doc.ocr_internal_document = None;
        // Read before the rendering the chunks were cut from is rewritten. ~keep
        let escape_tails = chunk_escape_tails(doc);
        self.surface = None;
        let content_edits = self.redact_primary_surfaces(doc, depth);
        move_content_offsets(doc, content_edits.as_deref());

        self.surface = Some("chunks");
        self.redact_chunks(doc, escape_tails.as_deref(), content_edits.as_deref());

        self.surface = Some("entities");
        for entity in doc.entities.iter_mut() {
            self.redact_in_place(&mut entity.text);
            if let EntityCategory::Custom(label) = &mut entity.category {
                self.redact_in_place(label);
            }
        }

        self.surface = Some("summary");
        if let Some(summary) = doc.summary.as_mut() {
            self.redact_in_place(&mut summary.text);
        }

        self.surface = Some("translation");
        if let Some(translation) = doc.translation.as_mut() {
            translation.content = self.redact_rendering(&translation.content);
            if let Some(formatted) = translation.formatted_content.as_mut() {
                *formatted = self.redact_rendering(formatted);
            }
        }

        self.surface = Some("page_classifications");
        for page in &mut doc.page_classifications {
            for label in page.labels.iter_mut() {
                self.redact_in_place(&mut label.label);
            }
        }

        self.redact_secondary_text_fields(doc, depth, incoming_warnings);
    }

    /// Rewrite chunk text, keeping chunk byte ranges consistent when the
    /// caller asked for it.
    fn redact_chunks(
        &mut self,
        doc: &mut ExtractedDocument,
        escape_tails: Option<&[usize]>,
        content_edits: Option<&[Edit]>,
    ) {
        let chunks = &mut doc.chunks;
        if self.config.preserve_offsets && content_edits.is_none() && !chunks.is_empty() {
            crate::core::diagnostics::push_warning(
                &mut doc.processing_warnings,
                "redaction",
                "Chunk byte ranges could not be followed into the redacted text and still refer to the original",
            );
        }
        for (index, chunk) in chunks.iter_mut().enumerate() {
            match escape_tails.and_then(|tails| tails.get(index)) {
                Some(&tail) => chunk.content = self.redact_fragment(&chunk.content, tail),
                None => self.redact_in_place(&mut chunk.content),
            }

            if self.config.preserve_offsets
                && let Some(edits) = content_edits
            {
                chunk.metadata.byte_start = moved_offset(edits, chunk.metadata.byte_start, false);
                chunk.metadata.byte_end = moved_offset(edits, chunk.metadata.byte_end, true);
            }

            for heading in chunk.metadata.heading_path.iter_mut() {
                self.redact_in_place(heading);
            }
            if let Some(context) = chunk.metadata.heading_context.as_mut() {
                for heading in context.headings.iter_mut() {
                    self.redact_in_place(&mut heading.text);
                }
            }
            for classification in chunk.metadata.classifications.iter_mut() {
                self.redact_in_place(&mut classification.label);
            }
        }
    }

    /// Mask PII in every text-bearing output field beyond the primary
    /// content/chunk/entity set.
    ///
    /// This is an allowlist of *fields*, but it is meant to be exhaustive over
    /// the text surfaces of [`ExtractedDocument`]; when a new text field is
    /// added there it must be added here too.
    fn redact_secondary_text_fields(&mut self, doc: &mut ExtractedDocument, depth: usize, incoming_warnings: usize) {
        self.surface = Some("tables");
        self.redact_tables(doc);
        self.surface = Some("pages");
        self.redact_pages(doc, depth);
        self.redact_elements(doc);
        self.surface = Some("document");
        self.redact_document_structure(doc);
        self.surface = Some("revisions");
        self.redact_revisions(doc);
        self.redact_nested_documents(doc, depth);
        self.redact_references(doc);
        self.surface = Some("metadata");
        self.redact_metadata(doc);
        self.surface = Some("processing_warnings");
        self.redact_processing_warnings(doc, incoming_warnings);

        self.surface = Some("ocr_page_failures");
        for failure in doc.ocr_page_failures.iter_mut() {
            self.redact_in_place(&mut failure.error);
        }

        self.surface = Some("structured_output");
        if let Some(structured) = doc.structured_output.as_mut() {
            self.redact_json_value(structured);
        }
        self.surface = Some("code_intelligence");
        if let Some(code) = doc.code_intelligence.as_mut() {
            self.redact_json_strings(code);
        }
    }

    /// Rewrite the document-level table cells and their rendered markdown.
    fn redact_tables(&mut self, doc: &mut ExtractedDocument) {
        for table in doc.tables.iter_mut() {
            self.redact_table(std::sync::Arc::make_mut(table));
        }
    }

    /// Rewrite a table's cells and column labels. A cell or column label can hold inline markup
    /// (`Jane <sup>Doe</sup>`) that splits a term in its source text, so each is matched as it
    /// reads; one whose source matches cannot cover that reading is rewritten as its redacted
    /// visible text. ~keep
    fn redact_table(&mut self, table: &mut crate::types::tables::Table) {
        let before = (!table.cell_annotations.is_empty()).then(|| table.cells.clone());
        for cell in table.cells.iter_mut().flatten() {
            self.redact_table_text(cell);
        }
        if let Some(before) = before {
            table.drop_stale_cell_annotations(&before);
        }
        if let Some(columns) = table.columns.as_mut() {
            for column in columns.iter_mut() {
                self.redact_table_text(column);
            }
        }
        for cell_annotation in table.cell_annotations.iter_mut() {
            self.redact_annotation_kind(&mut cell_annotation.annotation.kind);
        }
        for style in table.cell_styles.iter_mut() {
            self.redact_optional(&mut style.style_name);
        }
    }

    /// Redact a cell or column label as it reads. [`verify_table_text_readable`] proved every
    /// such text readable. ~keep
    fn redact_table_text(&mut self, text: &mut String) {
        if self.redact_covered_markdown(text) {
            return;
        }
        *text = match crate::rendering::VisibleMarkdown::parse(text, self.limits) {
            Some(view) => self.redact(&view.text),
            None => self.redact(text),
        };
    }

    /// Redact `text` from its source matches when they cover every match its visible Markdown
    /// reading holds, and report whether they did; `text` is unchanged when they did not.
    fn redact_covered_markdown(&mut self, text: &mut String) -> bool {
        if !text.bytes().any(|byte| byte.is_ascii_punctuation()) {
            self.redact_in_place(text);
            return true;
        }
        let Some(projection) = crate::rendering::VisibleMarkdown::parse(text, self.limits) else {
            return false;
        };
        let sensitive = match_ranges(&self.applicable_matches(&projection.text));
        let Some(matches) = content_matches(text, self.applicable_matches(text), false, None) else {
            return false;
        };
        if !projection.covered(&sensitive, &match_ranges(&matches)) {
            return false;
        }
        *text = self.apply_matches(text, matches);
        true
    }

    /// Rewrite per-page text, slide/sheet names, hierarchy blocks, and page tables.
    fn redact_pages(&mut self, doc: &mut ExtractedDocument, depth: usize) {
        for (index, page) in doc.pages.iter_mut().enumerate() {
            let plan = (depth == 0).then(|| self.plans.pages.remove(&index)).flatten();
            page.content = match plan {
                Some(PagePlan::Preserve(matches)) => self.apply_matches(&page.content, matches),
                Some(PagePlan::Html { source, plan }) => {
                    let (plain, html, _) = self.apply_html_plan(source.unwrap_or(&page.content), plan);
                    html.unwrap_or(plain)
                }
                Some(PagePlan::Plain { source, matches }) => {
                    let redacted = self.apply_matches(&source, matches);
                    crate::core::diagnostics::push_warning(
                        &mut doc.processing_warnings,
                        "output_format",
                        format!(
                            "Page {} Markdown could not retain syntax authority; its verified current backup was \
                             redacted and escaped as Markdown. Finding offsets refer to the backup before escaping",
                            page.page_number
                        ),
                    );
                    escaped_plain_markdown(&redacted)
                }
                None => self.redact(&page.content),
            };
            self.redact_optional(&mut page.native_content);
            self.redact_optional(&mut page.speaker_notes);
            self.redact_optional(&mut page.section_name);
            self.redact_optional(&mut page.sheet_name);
            if let Some(hierarchy) = page.hierarchy.as_mut() {
                for block in hierarchy.blocks.iter_mut() {
                    self.redact_in_place(&mut block.text);
                    self.redact_in_place(&mut block.level);
                }
            }
            if let Some(geometry) = page.geometry.as_mut() {
                for region in geometry.regions.iter_mut() {
                    self.redact_in_place(&mut region.text);
                }
                for path in geometry.paths.iter_mut() {
                    self.redact_optional(&mut path.layer);
                }
            }
            for viewport in &mut page.viewports {
                self.redact_optional(&mut viewport.name);
                self.redact_measure(viewport.measure.as_mut());
            }
            self.redact_preprocessing(page.image_preprocessing.as_mut());
            for table in page.tables.iter_mut() {
                self.redact_table(std::sync::Arc::make_mut(table));
            }
        }
    }

    /// Rewrite semantic elements, OCR elements, and formula source.
    fn redact_elements(&mut self, doc: &mut ExtractedDocument) {
        self.surface = Some("elements");
        for element in doc.elements.iter_mut() {
            self.redact_in_place(&mut element.text);
            self.redact_optional(&mut element.metadata.filename);
            for value in element.metadata.additional.values_mut() {
                self.redact_in_place(value);
            }
        }
        self.surface = Some("ocr_elements");
        for element in &mut doc.ocr_elements {
            self.redact_in_place(&mut element.text);
            for value in element.backend_metadata.values_mut() {
                self.redact_json_strings(value);
            }
        }
        self.surface = Some("formulas");
        for formula in doc.formulas.iter_mut() {
            self.redact_in_place(&mut formula.latex);
        }
    }

    /// Rewrite the structured document tree (`ExtractedDocument::document`).
    ///
    /// `NodeContent` carries the document body verbatim across every text-bearing
    /// node type; without this, a redaction pass leaves the structured tree
    /// holding everything the caller just asked to have hidden from `content`
    /// (xberg-io/xberg#298).
    fn redact_document_structure(&mut self, doc: &mut ExtractedDocument) {
        let Some(structure) = doc.document.as_mut() else {
            return;
        };
        self.redact_optional(&mut structure.source_format);
        for node in structure.nodes.iter_mut() {
            let indexed = annotated_text(&node.content).map(str::to_owned);
            let mut rewritten = false;
            node.content.for_each_text_field_mut(|text| {
                let redacted = self.redact(text);
                rewritten |= redacted != *text;
                *text = redacted;
            });
            // A node with no single annotated string counts every one of its strings. ~keep
            let stale = match indexed {
                Some(before) => annotated_text(&node.content) != Some(before.as_str()),
                None => rewritten,
            };
            // Attributes hold text of their own, such as the number label of a list item or heading.
            for value in node
                .attributes
                .iter_mut()
                .flat_map(|attributes| attributes.values_mut())
            {
                self.redact_in_place(value);
            }
            for annotation in node.annotations.iter_mut() {
                self.redact_annotation_kind(&mut annotation.kind);
            }
            if stale {
                node.annotations.clear();
            }
        }
    }

    /// Rewrite tracked-change text: the diff lines carry the document body
    /// verbatim, so an unredacted revision hands back what `content` just hid.
    fn redact_revisions(&mut self, doc: &mut ExtractedDocument) {
        for revision in doc.revisions.iter_mut() {
            self.redact_optional(&mut revision.author);
            self.redact_optional(&mut revision.timestamp);
            if let Some(RevisionAnchor::Sheet { name, .. }) = revision.anchor.as_mut() {
                self.redact_optional(name);
            }
            for line in revision.delta.content.iter_mut() {
                match line {
                    DiffLine::Context(text) | DiffLine::Added(text) | DiffLine::Removed(text) => {
                        self.redact_in_place(text);
                    }
                }
            }
            for change in revision.delta.table_changes.iter_mut() {
                self.redact_in_place(&mut change.from);
                self.redact_in_place(&mut change.to);
            }
            for change in revision.delta.property_changes.iter_mut() {
                self.redact_in_place(&mut change.name);
                self.redact_optional(&mut change.from);
                self.redact_optional(&mut change.to);
            }
        }
    }

    /// Rewrite embedded sub-documents: image OCR results and archive members.
    fn redact_nested_documents(&mut self, doc: &mut ExtractedDocument, depth: usize) {
        let outer = self.nested_surface;
        self.nested_surface = outer.or(Some("images"));
        for image in &mut doc.images {
            self.redact_optional(&mut image.caption);
            self.redact_optional(&mut image.description);
            self.redact_optional(&mut image.source_path);
            for code in &mut image.qr_codes {
                self.redact_in_place(&mut code.payload);
            }
            if let Some(ocr_doc) = image.ocr_result.as_mut()
                && depth < MAX_NESTED_DOCUMENT_DEPTH
            {
                self.redact_document(ocr_doc, depth + 1);
            }
        }

        self.nested_surface = outer.or(Some("children"));
        for child in doc.children.iter_mut() {
            self.redact_in_place(&mut child.path);
            if depth < MAX_NESTED_DOCUMENT_DEPTH {
                self.redact_document(&mut child.result, depth + 1);
            }
        }
        self.nested_surface = outer;
    }

    /// Rewrite URIs, annotations, form fields, and extracted keywords.
    fn redact_references(&mut self, doc: &mut ExtractedDocument) {
        self.surface = Some("uris");
        for uri in doc.uris.iter_mut() {
            self.redact_in_place(&mut uri.url);
            self.redact_optional(&mut uri.label);
        }

        self.surface = Some("annotations");
        for annotation in doc.annotations.iter_mut() {
            self.redact_optional(&mut annotation.content);
            self.redact_optional(&mut annotation.author);
            self.redact_optional(&mut annotation.subject);
            self.redact_optional(&mut annotation.marked_text);
            self.redact_raw_date(&mut annotation.modified);
            self.redact_optional(&mut annotation.color);
            self.redact_measure(annotation.measure.as_mut());
        }

        self.surface = Some("form_fields");
        for field in doc.form_fields.iter_mut() {
            self.redact_in_place(&mut field.name);
            self.redact_in_place(&mut field.full_name);
            self.redact_optional(&mut field.value);
            self.redact_optional(&mut field.default_value);
            self.redact_optional(&mut field.tooltip);
        }

        self.surface = Some("extracted_keywords");
        for keyword in &mut doc.extracted_keywords {
            self.redact_in_place(&mut keyword.text);
        }
    }

    /// Rewrite the free-text metadata surfaces.
    fn redact_metadata(&mut self, doc: &mut ExtractedDocument) {
        self.redact_optional(&mut doc.metadata.title);
        self.redact_optional(&mut doc.metadata.subject);
        self.redact_optional(&mut doc.metadata.created_by);
        self.redact_optional(&mut doc.metadata.modified_by);
        self.redact_optional(&mut doc.metadata.category);
        self.redact_optional(&mut doc.metadata.abstract_text);
        self.redact_optional(&mut doc.metadata.language);
        self.redact_optional(&mut doc.metadata.created_at);
        self.redact_optional(&mut doc.metadata.modified_at);
        self.redact_optional(&mut doc.metadata.document_version);
        let page_infos = doc.metadata.pages.as_mut().map(|pages| &mut pages.pages);
        for page in page_infos.into_iter().flatten() {
            self.redact_optional(&mut page.title);
        }
        self.redact_preprocessing(doc.metadata.image_preprocessing.as_mut());
        if let Some(source) = doc.metadata.source.as_mut() {
            self.redact_in_place(&mut source.uri);
            self.redact_in_place(&mut source.final_uri);
        }

        if let Some(authors) = doc.metadata.authors.as_mut() {
            for author in authors.iter_mut() {
                self.redact_in_place(author);
            }
        }
        if let Some(keywords) = doc.metadata.keywords.as_mut() {
            for keyword in keywords.iter_mut() {
                self.redact_in_place(keyword);
            }
        }
        if let Some(tags) = doc.metadata.tags.as_mut() {
            for tag in tags.iter_mut() {
                self.redact_in_place(tag);
            }
        }

        if let Some(format) = doc.metadata.format.as_mut() {
            self.redact_format_metadata(format);
        }

        // Format-specific metadata lands here as untyped JSON for several
        // extractors, so it has to be walked as a value tree. ~keep
        let is_archive = matches!(doc.metadata.format, Some(FormatMetadata::Archive(_)));
        for (key, value) in doc.metadata.additional.iter_mut() {
            // Counts, pixel sizes and file sizes would otherwise read as postal codes. ~keep
            if GENERATED_NUMBER_KEYS.contains(&key.as_ref()) || (is_archive && key.as_ref() == metadata_keys::FILES) {
                self.redact_json_strings(value);
            } else {
                self.redact_json_value(value);
            }
        }
    }

    /// Rewrite the free-text surfaces of `Metadata::format`.
    ///
    /// `FormatMetadata` is a ~20-variant discriminated union and was not visited by
    /// any redaction matcher at all: `EmailMetadata` alone carries sender/recipient
    /// addresses and names verbatim (`from_email`, `from_name`, `to_emails`,
    /// `cc_emails`, `bcc_emails`), and several other variants carry free text or
    /// names (sheet names, archive file paths, HTML page metadata, bibliographic
    /// author lists, source code chunks) (xberg-io/xberg#299). Map keys and fields the
    /// types define as identifiers stay as they are.
    fn redact_format_metadata(&mut self, format: &mut FormatMetadata) {
        match format {
            FormatMetadata::Excel(excel) => {
                if let Some(sheet_names) = excel.sheet_names.as_mut() {
                    for name in sheet_names.iter_mut() {
                        self.redact_in_place(name);
                    }
                }
            }
            FormatMetadata::Email(email) => {
                self.redact_optional(&mut email.from_email);
                self.redact_optional(&mut email.from_name);
                self.redact_optional(&mut email.message_id);
                for address in email.to_emails.iter_mut() {
                    self.redact_in_place(address);
                }
                for address in email.cc_emails.iter_mut() {
                    self.redact_in_place(address);
                }
                for address in email.bcc_emails.iter_mut() {
                    self.redact_in_place(address);
                }
                for attachment in email.attachments.iter_mut() {
                    self.redact_in_place(attachment);
                }
            }
            FormatMetadata::Archive(archive) => {
                let format = self.redact(&archive.format);
                archive.format = std::borrow::Cow::Owned(format);
                for path in archive.file_list.iter_mut() {
                    self.redact_in_place(path);
                }
            }
            FormatMetadata::Text(text) => {
                self.redact_text_metadata_fields(text);
            }
            FormatMetadata::Docx(docx) => {
                if let Some(core) = docx.core_properties.as_mut() {
                    self.redact_optional(&mut core.title);
                    self.redact_optional(&mut core.subject);
                    self.redact_optional(&mut core.creator);
                    self.redact_optional(&mut core.keywords);
                    self.redact_optional(&mut core.description);
                    self.redact_optional(&mut core.last_modified_by);
                    self.redact_optional(&mut core.revision);
                    self.redact_optional(&mut core.created);
                    self.redact_optional(&mut core.modified);
                    self.redact_optional(&mut core.category);
                    self.redact_optional(&mut core.content_status);
                    self.redact_optional(&mut core.language);
                    self.redact_optional(&mut core.identifier);
                    self.redact_optional(&mut core.version);
                    self.redact_optional(&mut core.last_printed);
                }
                if let Some(app) = docx.app_properties.as_mut() {
                    self.redact_optional(&mut app.company);
                    self.redact_optional(&mut app.application);
                    self.redact_optional(&mut app.app_version);
                    self.redact_optional(&mut app.template);
                }
                if let Some(custom) = docx.custom_properties.as_mut() {
                    for value in custom.values_mut() {
                        self.redact_json_value(value);
                    }
                }
            }
            FormatMetadata::Bibtex(bibtex) => {
                self.redact_all(&mut bibtex.authors);
                self.redact_all(&mut bibtex.citation_keys);
            }
            FormatMetadata::Citation(citation) => {
                self.redact_optional(&mut citation.format);
                self.redact_all(&mut citation.authors);
                self.redact_all(&mut citation.dois);
                self.redact_all(&mut citation.keywords);
            }
            FormatMetadata::FictionBook(fiction_book) => {
                self.redact_optional(&mut fiction_book.annotation);
                self.redact_all(&mut fiction_book.genres);
                self.redact_all(&mut fiction_book.sequences);
            }
            FormatMetadata::Jats(jats) => {
                self.redact_optional(&mut jats.copyright);
                self.redact_optional(&mut jats.license);
                for date in jats.history_dates.values_mut() {
                    self.redact_in_place(date);
                }
                for contributor in jats.contributor_roles.iter_mut() {
                    self.redact_in_place(&mut contributor.name);
                    self.redact_optional(&mut contributor.role);
                }
            }
            FormatMetadata::Html(html) => {
                self.redact_html_metadata_fields(html);
            }
            FormatMetadata::Code(code) => {
                for chunk in code.chunks.iter_mut() {
                    self.redact_in_place(&mut chunk.text);
                    self.redact_all(&mut chunk.context_path);
                }
                if let Some(data) = code.data.as_mut() {
                    self.redact_code_data_node(data);
                }
            }
            FormatMetadata::Pdf(pdf) => {
                self.redact_optional(&mut pdf.pdf_version);
                self.redact_optional(&mut pdf.producer);
                if let Some(reasons) = pdf.layout_gate_reasons.as_mut() {
                    self.redact_all(reasons);
                }
            }
            // Slide titles are the direct analogue of `ExcelMetadata::sheet_names`
            // handled above — a deck routinely names people in them
            // ("Performance review — J. Smith"). ~keep
            FormatMetadata::Pptx(pptx) => {
                for name in pptx.slide_names.iter_mut() {
                    self.redact_in_place(name);
                }
            }
            // EXIF values carry Artist, Copyright, camera-owner and GPS tags. Only the
            // values are redacted: the keys are EXIF tag names from a fixed vocabulary,
            // and rewriting them would corrupt the map without hiding anything.
            FormatMetadata::Image(image) => {
                self.redact_in_place(&mut image.format);
                for value in image.exif.values_mut() {
                    self.redact_in_place(value);
                }
                if let Some(georeferencing) = image.georeferencing.as_mut() {
                    self.redact_optional(&mut georeferencing.model_type);
                    self.redact_optional(&mut georeferencing.raster_type);
                    self.redact_optional(&mut georeferencing.citation);
                }
            }
            // In the model summaries below, map keys stay as they are: rewriting a key
            // can collide with another and drop its count. ~keep
            FormatMetadata::GeoJson(geojson) => {
                self.redact_in_place(&mut geojson.document_type);
                self.redact_optional(&mut geojson.name);
                self.redact_all(&mut geojson.property_keys);
                self.redact_all(&mut geojson.discarded_categories);
            }
            FormatMetadata::Dxf(dxf) => {
                self.redact_optional(&mut dxf.version);
                self.redact_optional(&mut dxf.code_page);
            }
            FormatMetadata::Gpx(gpx) => {
                self.redact_optional(&mut gpx.version);
                self.redact_optional(&mut gpx.creator);
            }
            FormatMetadata::Gml(gml) => {
                self.redact_in_place(&mut gml.root_element);
                for reference_system in gml.reference_systems.iter_mut() {
                    self.redact_in_place(reference_system);
                }
                self.redact_optional(&mut gml.envelope_reference_system);
            }
            FormatMetadata::Ifc(model) | FormatMetadata::Step(model) => {
                for value in model.schemas.iter_mut().chain(model.units.iter_mut()) {
                    self.redact_in_place(value);
                }
            }
            FormatMetadata::Iges(iges) => {
                self.redact_optional(&mut iges.product);
                self.redact_optional(&mut iges.file_name);
                self.redact_optional(&mut iges.system);
                self.redact_optional(&mut iges.units);
                self.redact_optional(&mut iges.units_name);
                self.redact_optional(&mut iges.author);
                self.redact_optional(&mut iges.organization);
            }
            FormatMetadata::Shapefile(shapefile) => {
                if let Some(geometry) = shapefile.geometry.as_mut() {
                    self.redact_in_place(&mut geometry.geometry_type);
                }
                for layer in shapefile.layers.iter_mut() {
                    self.redact_in_place(&mut layer.shp);
                    self.redact_optional(&mut layer.dbf);
                    self.redact_in_place(&mut layer.geometry.geometry_type);
                    if let Some(crs) = layer.crs.as_mut() {
                        self.redact_in_place(&mut crs.kind);
                        self.redact_in_place(&mut crs.name);
                    }
                    if let Some(attributes) = layer.attributes.as_mut() {
                        for field in attributes.fields.iter_mut() {
                            self.redact_in_place(&mut field.name);
                            self.redact_in_place(&mut field.field_type);
                        }
                    }
                }
            }
            FormatMetadata::Xml(xml) => {
                self.redact_all(&mut xml.unique_elements);
            }
            FormatMetadata::Ocr(ocr) => {
                self.redact_in_place(&mut ocr.language);
            }
            FormatMetadata::Csv(csv) => {
                self.redact_optional(&mut csv.delimiter);
            }
            FormatMetadata::Dbf(dbf) => {
                for field in dbf.fields.iter_mut() {
                    self.redact_in_place(&mut field.name);
                    self.redact_in_place(&mut field.field_type);
                }
            }
            FormatMetadata::Epub(epub) => {
                self.redact_optional(&mut epub.coverage);
                self.redact_optional(&mut epub.dc_format);
                self.redact_optional(&mut epub.relation);
                self.redact_optional(&mut epub.source);
                self.redact_optional(&mut epub.dc_type);
                self.redact_optional(&mut epub.cover_image);
            }
            FormatMetadata::Audio(audio) => {
                self.redact_optional(&mut audio.codec);
                self.redact_optional(&mut audio.container);
            }
            // Counts only.
            FormatMetadata::Pst(_) => {}
        }
    }

    /// Rewrite the free-text surfaces of `TextMetadata` (Markdown headers/links/code).
    fn redact_text_metadata_fields(&mut self, text: &mut crate::types::metadata::TextMetadata) {
        if let Some(headers) = text.headers.as_mut() {
            for header in headers.iter_mut() {
                self.redact_in_place(header);
            }
        }
        if let Some(links) = text.links.as_mut() {
            for link in links.iter_mut() {
                self.redact_in_place(&mut link.text);
                self.redact_in_place(&mut link.url);
            }
        }
        if let Some(code_blocks) = text.code_blocks.as_mut() {
            for code_block in code_blocks.iter_mut() {
                self.redact_in_place(&mut code_block.language);
                self.redact_in_place(&mut code_block.code);
            }
        }
    }

    /// Rewrite both the names and the values of `entries`. Names that become equal are numbered,
    /// so no entry is lost.
    fn redact_named_values(&mut self, entries: &mut std::collections::BTreeMap<String, String>) {
        for (mut name, mut value) in std::mem::take(entries) {
            self.redact_in_place(&mut name);
            self.redact_in_place(&mut value);
            let mut unique = name.clone();
            let mut number = 1;
            while entries.contains_key(&unique) {
                number += 1;
                unique = format!("{name} {number}");
            }
            entries.insert(unique, value);
        }
    }

    /// Rewrite the free-text surfaces of `HtmlMetadata`: page-level metadata,
    /// social-card metadata, and every extracted header/link/image/structured-data
    /// element.
    fn redact_html_metadata_fields(&mut self, html: &mut crate::types::metadata::HtmlMetadata) {
        self.redact_optional(&mut html.title);
        self.redact_optional(&mut html.description);
        self.redact_optional(&mut html.author);
        self.redact_optional(&mut html.canonical_url);
        self.redact_optional(&mut html.base_href);
        self.redact_optional(&mut html.language);
        for keyword in html.keywords.iter_mut() {
            self.redact_in_place(keyword);
        }
        // The keys are names the page chose, and the front matter writes them. ~keep
        self.redact_named_values(&mut html.meta_tags);
        self.redact_named_values(&mut html.open_graph);
        self.redact_named_values(&mut html.twitter_card);
        for header in html.headers.iter_mut() {
            self.redact_in_place(&mut header.text);
            self.redact_optional(&mut header.id);
        }
        for link in html.links.iter_mut() {
            self.redact_in_place(&mut link.href);
            self.redact_in_place(&mut link.text);
            self.redact_optional(&mut link.title);
            self.redact_all(&mut link.rel);
            self.redact_attributes(&mut link.attributes);
        }
        for image in html.images.iter_mut() {
            self.redact_in_place(&mut image.src);
            self.redact_optional(&mut image.alt);
            self.redact_optional(&mut image.title);
            self.redact_attributes(&mut image.attributes);
        }
        for structured in html.structured_data.iter_mut() {
            self.redact_in_place(&mut structured.raw_json);
            self.redact_optional(&mut structured.schema_type);
        }
    }

    /// Rewrite a code-format data-tree node (JSON/YAML/TOML/XML/CSV structural
    /// tree) and its children, bounded by [`MAX_BLOCK_NESTING_DEPTH`].
    fn redact_code_data_node(&mut self, node: &mut crate::types::metadata::CodeDataNode) {
        self.redact_code_data_node_at_depth(node, 0);
    }

    fn redact_code_data_node_at_depth(&mut self, node: &mut crate::types::metadata::CodeDataNode, depth: usize) {
        self.redact_optional(&mut node.key);
        self.redact_optional(&mut node.value);
        for attribute in node.attributes.iter_mut() {
            self.redact_in_place(&mut attribute.name);
            self.redact_in_place(&mut attribute.value);
        }
        if depth >= MAX_BLOCK_NESTING_DEPTH {
            return;
        }
        for child in node.children.iter_mut() {
            self.redact_code_data_node_at_depth(child, depth + 1);
        }
    }

    /// Rewrite processing-warning messages: they can embed source paths or other
    /// diagnostic detail carrying a person's name (e.g. a home-directory path).
    fn redact_processing_warnings(&mut self, doc: &mut ExtractedDocument, incoming: usize) {
        // Static diagnostics produced by this pass carry no source data or replacement identity. ~keep
        for warning in doc.processing_warnings.iter_mut().take(incoming) {
            let redacted = self.redact(&warning.message);
            warning.message = std::borrow::Cow::Owned(redacted);
        }
    }
}

/// When the chunks of `doc` were cut from a JSON rendering, the [`escape_tail`] of each.
fn chunk_escape_tails(doc: &ExtractedDocument) -> Option<Vec<usize>> {
    let chunks = &doc.chunks;
    let rendering = [Some(doc.content.as_str()), doc.formatted_content.as_deref()]
        .into_iter()
        .flatten()
        .find(|text| string_values(text).is_some())?;
    Some(
        chunks
            .iter()
            .map(|chunk| escape_tail(rendering, chunk.metadata.byte_start, &chunk.content))
            .collect(),
    )
}

/// The string that the offsets of a node's annotations index, when the node has one.
fn annotated_text(content: &NodeContent) -> Option<&str> {
    match content {
        // A description with no term keeps its own annotations (`extraction::derive`). ~keep
        NodeContent::DefinitionItem { term, definition } if term.is_empty() => Some(definition),
        _ => content.text(),
    }
}

/// A replaced stretch of a text: its old `(start, end)` and the length of what replaced it.
type Edit = (usize, usize, usize);

fn edits_of(applied: &[(usize, usize, String)]) -> Vec<Edit> {
    applied
        .iter()
        .map(|(start, end, replacement)| (*start, *end, replacement.len()))
        .collect()
}

/// The replacements `applied` to the decoded text of `value`, as edits of its encoded form.
fn encoded_edits(value: &StringValue, applied: &[(usize, usize, String)]) -> Vec<(usize, usize, String)> {
    applied
        .iter()
        .map(|(start, end, replacement)| {
            let literal = serde_json::Value::String(replacement.clone()).to_string();
            let escaped = literal[1..literal.len() - 1].to_string();
            (value.raw_position(*start), value.raw_position(*end), escaped)
        })
        .collect()
}

/// Where the offset `at` of a text lies after `edits`, which are in ascending order. An offset
/// inside a replaced stretch moves to the start of its replacement, or with `is_end` to its end.
fn moved_offset(edits: &[Edit], at: usize, is_end: bool) -> usize {
    let (mut removed, mut added) = (0, 0);
    for &(start, end, length) in edits {
        if end <= at {
            removed += end - start;
            added += length;
        } else if start < at {
            return start + added - removed + if is_end { length } else { 0 };
        } else {
            break;
        }
    }
    at + added - removed
}

/// Move the entity spans and page boundaries of `doc`, which index its `content`, to where
/// their text went. Without `edits` they cannot be followed and are removed.
fn move_content_offsets(doc: &mut ExtractedDocument, edits: Option<&[Edit]>) {
    let boundaries = doc.metadata.pages.as_mut().map(|pages| &mut pages.boundaries);
    let Some(edits) = edits else {
        let mut removed = false;
        for entity in doc.entities.iter_mut() {
            (entity.start, entity.end) = (0, 0);
            removed = true;
        }
        if let Some(boundaries) = boundaries {
            removed |= !boundaries.is_empty();
            boundaries.clear();
        }
        if removed {
            crate::core::diagnostics::push_warning(
                &mut doc.processing_warnings,
                "redaction",
                "Entity offsets and page boundaries could not be followed into the redacted text and were removed",
            );
        }
        return;
    };
    for entity in doc.entities.iter_mut() {
        entity.start = moved_offset(edits, entity.start as usize, false) as u32;
        entity.end = moved_offset(edits, entity.end as usize, true) as u32;
    }
    // Both ends move to the start of a replacement that spans a page break, so pages stay
    // contiguous and disjoint. ~keep
    for boundary in boundaries.into_iter().flatten() {
        boundary.byte_start = moved_offset(edits, boundary.byte_start, false);
        boundary.byte_end = moved_offset(edits, boundary.byte_end, false);
    }
}

/// `text` with each `(start, end, replacement)` edit applied, in one pass into the empty `out`,
/// which is not reallocated if it already holds the result. The edits are in ascending order,
/// do not overlap and lie on character boundaries.
fn splice(mut out: String, text: &str, edits: &[(usize, usize, String)]) -> String {
    debug_assert!(edits.windows(2).all(|pair| pair[0].1 <= pair[1].0));
    let removed: usize = edits.iter().map(|(start, end, _)| end - start).sum();
    let added: usize = edits.iter().map(|(_, _, replacement)| replacement.len()).sum();
    out.reserve(text.len() - removed + added);
    let mut previous_end = 0;
    for (start, end, replacement) in edits {
        out.push_str(&text[previous_end..*start]);
        out.push_str(replacement);
        previous_end = *end;
    }
    out.push_str(&text[previous_end..]);
    out
}

fn append_html_regex_matches(
    text: &str,
    category: &PiiCategory,
    regex: &regex::Regex,
    pattern_cap: Option<usize>,
    budget: &HtmlBudget,
    matches: &mut Vec<PatternMatch>,
) -> Result<()> {
    if pattern_cap.is_none() {
        budget.charge(text.len().saturating_add(1))?;
    }
    let mut search = regex.find_iter(text);
    let mut previous_end = 0;
    loop {
        if let Some(cap) = pattern_cap {
            // An arbitrary pattern can rescan the full suffix for every yield. The iterator
            // can also repeat a search to skip an overlapping empty match. ~keep
            let work = text
                .len()
                .checked_sub(previous_end)
                .and_then(|n| n.checked_add(char::MAX.len_utf8()))
                .and_then(|n| n.checked_mul(2 * cap))
                .ok_or_else(html_budget_error)?;
            budget.charge(work)?;
        }
        let Some(item) = search.next() else {
            return Ok(());
        };
        previous_end = item.end();
        budget.charge(1)?;
        if !item.is_empty() {
            budget.record(
                matches,
                BorrowedMatch {
                    start: item.start(),
                    end: item.end(),
                    text: item.as_str(),
                    detector: None,
                },
                category,
            )?;
        }
    }
}

fn match_ranges(matches: &[PatternMatch]) -> Vec<std::ops::Range<usize>> {
    matches.iter().map(|finding| finding.start..finding.end).collect()
}

/// A match is applied only when its span is a valid slice of `text` that still
/// holds exactly the matched text.
///
/// NER backends report offsets the engine did not compute itself; a stale or
/// shifted span must be skipped rather than rewriting an unrelated region of
/// the document — and must not be reported as redacted either.
fn is_applicable(text: &str, m: &PatternMatch) -> bool {
    m.start < m.end
        && m.end <= text.len()
        && text.is_char_boundary(m.start)
        && text.is_char_boundary(m.end)
        && &text[m.start..m.end] == m.text.as_str()
}

/// Compute the set of categories the engine will consider during this run.
fn active_categories(config: &RedactionConfig) -> HashSet<PiiCategory> {
    if config.categories.is_empty() {
        let mut s: HashSet<PiiCategory> = default_pattern_categories().into_iter().collect();
        if config.ner.is_some() {
            s.insert(PiiCategory::Person);
            s.insert(PiiCategory::Organization);
            s.insert(PiiCategory::Location);
        }
        s
    } else {
        config.categories.clone()
    }
}

#[derive(Default)]
struct CompiledCustom<'a> {
    literals: Option<LiteralMatcher<'a>>,
    regexes: Vec<(String, regex::Regex)>,
    literal_count: usize,
    html_pattern_caps: Vec<usize>,
}

/// Compile user-supplied terms into a shared matcher when possible and keep
/// remaining regexes in declaration order, terms first, then patterns.
///
/// A term or pattern that cannot be compiled is an error: redaction never runs
/// with fewer matchers than configured. Errors name the entry by its index,
/// because labels and patterns can hold the text to redact.
fn compile_custom<'a>(
    config: &'a RedactionConfig,
    html: bool,
    shared_literal_text: Option<&str>,
) -> Result<CompiledCustom<'a>> {
    let literals = shared_literal_text.and_then(|text| LiteralMatcher::build(&config.custom_terms, text));
    let mut out: Vec<(String, regex::Regex)> =
        Vec::with_capacity(config.custom_terms.len() + config.custom_patterns.len());

    if literals.is_none() {
        for (index, term) in config.custom_terms.iter().enumerate() {
            let compiled = compile_literal(term).map_err(|error| {
                crate::XbergError::validation(format!(
                    "RedactionConfig.custom_terms[{index}] cannot be compiled into a matcher: {error}"
                ))
            })?;
            out.extend(compiled);
        }
    }

    let literal_count = out.len();
    let mut html_pattern_caps = Vec::new();
    for (index, pattern) in config.custom_patterns.iter().enumerate() {
        if pattern.pattern.is_empty() {
            continue;
        }
        let pattern_str = if pattern.case_sensitive {
            pattern.pattern.clone()
        } else {
            format!("(?i){}", pattern.pattern)
        };
        if html {
            let (regex, cap) = compile_html_pattern(&pattern_str)?;
            html_pattern_caps.push(cap);
            out.push((pattern.label.clone(), regex));
        } else {
            let regex = regex::Regex::new(&pattern_str).map_err(|error| pattern_error(index, &error))?;
            out.push((pattern.label.clone(), regex));
        }
    }

    Ok(CompiledCustom {
        literals,
        regexes: out,
        literal_count,
        html_pattern_caps,
    })
}

fn pattern_error(index: usize, error: &regex::Error) -> crate::XbergError {
    // A syntax error quotes the pattern, so only the size limit message is passed on. ~keep
    let reason = match error {
        regex::Error::CompiledTooBig(_) => error.to_string(),
        _ => "invalid syntax".to_string(),
    };
    crate::XbergError::validation(format!(
        "RedactionConfig.custom_patterns[{index}] cannot be compiled: {reason}"
    ))
}

fn compile_html_pattern(pattern: &str) -> Result<(regex::Regex, usize)> {
    for cap in HTML_REGEX_SIZE_LIMITS {
        match regex::RegexBuilder::new(pattern).size_limit(cap).build() {
            Ok(regex) => return Ok((regex, cap)),
            Err(regex::Error::CompiledTooBig(_)) => {}
            Err(_) => return Err(html_budget_error()),
        }
    }
    Err(html_budget_error())
}

/// Compile NER detections into literal matchers applied to every field.
///
/// The backend only sees `ExtractedDocument::content`, so its byte spans cannot
/// address a table cell, a chunk, or a metadata value, and matching by span
/// alone also stops at the *first* mention inside `content` itself. Matching
/// the detected mention as a word-boundary-anchored literal instead redacts it
/// wherever it appears (xberg-io/xberg#200, #202).
///
/// Custom NER labels are honoured (xberg-io/xberg#203), but only when the
/// caller actually asked for that label: a backend is free to invent a category
/// string, and an allowlist keeps an invented one from silently widening
/// redaction.
fn compile_ner_terms(content: &str, entities: &[Entity], config: &RedactionConfig) -> Result<NerTerms> {
    let mut allowed_custom: HashSet<String> = config
        .ner
        .as_ref()
        .map(|ner| {
            ner.custom_labels
                .iter()
                .map(|l| l.trim().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    for category in &config.categories {
        if let PiiCategory::Custom(label) = category {
            allowed_custom.insert(label.trim().to_ascii_lowercase());
        }
    }

    let mut seen: HashSet<(PiiCategory, String)> = HashSet::new();
    let mut out: Vec<(PiiCategory, String)> = Vec::new();
    for entity in entities {
        let Some(category) = redactable_category(&entity.category, &allowed_custom) else {
            continue;
        };
        let mention = entity.text.trim();
        if mention.is_empty() {
            continue;
        }
        if !seen.insert((category.clone(), mention.to_string())) {
            continue;
        }
        out.push((category, mention.to_string()));
    }
    NerTerms::build(with_decoded_forms(content, out))
}

/// `terms`, and when `content` is a JSON rendering also the text each term encodes. A term read
/// from such content is in its escaped form, while the other fields hold the text itself. ~keep
fn with_decoded_forms(content: &str, mut terms: Vec<(PiiCategory, String)>) -> Vec<(PiiCategory, String)> {
    if terms.is_empty() || string_values(content).is_none() {
        return terms;
    }
    let decoded: Vec<(PiiCategory, String)> = terms
        .iter()
        .filter_map(|(category, term)| {
            let text: String = serde_json::from_str(&format!("\"{term}\"")).ok()?;
            let text = text.trim();
            (!text.is_empty() && text != term).then(|| (category.clone(), text.to_string()))
        })
        .collect();
    terms.extend(decoded);
    terms
}

/// Map an NER category onto the PII category it redacts as, or `None` when the
/// category is not NER-redactable.
///
/// Email / Phone / Url deliberately return `None`: the pattern engine detects
/// those more reliably and already covers every field.
fn redactable_category(category: &EntityCategory, allowed_custom: &HashSet<String>) -> Option<PiiCategory> {
    match category {
        EntityCategory::Person => Some(PiiCategory::Person),
        EntityCategory::Organization => Some(PiiCategory::Organization),
        EntityCategory::Location => Some(PiiCategory::Location),
        EntityCategory::Custom(label) => {
            let label = label.trim();
            if label.is_empty() || !allowed_custom.contains(&label.to_ascii_lowercase()) {
                return None;
            }
            Some(PiiCategory::Custom(label.to_string()))
        }
        EntityCategory::Date
        | EntityCategory::Time
        | EntityCategory::Money
        | EntityCategory::Percent
        | EntityCategory::Email
        | EntityCategory::Phone
        | EntityCategory::Url => None,
    }
}

pub(super) fn is_word_char(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// Scan `text` with pre-compiled `(category, regex)` pairs.
fn scan_regexes<'a>(text: &str, matchers: impl Iterator<Item = (PiiCategory, &'a regex::Regex)>) -> Vec<PatternMatch> {
    let mut out = Vec::new();
    for (category, regex) in matchers {
        for m in regex.find_iter(text) {
            out.push(PatternMatch {
                start: m.start(),
                end: m.end(),
                category: category.clone(),
                text: m.as_str().to_string(),
                country: None,
                identifier: None,
            });
        }
    }
    out
}

/// Position of `category` in the fixed scan order: the national identifier
/// categories, the other built-in categories, then custom labels by name.
fn category_key(category: &PiiCategory) -> (u8, &str) {
    let rank = match category {
        PiiCategory::NationalId => 0,
        PiiCategory::TaxId => 1,
        PiiCategory::SocialSecurityId => 2,
        PiiCategory::HealthInsuranceId => 3,
        PiiCategory::IdentityDocument => 4,
        PiiCategory::PassportNumber => 5,
        PiiCategory::DriverLicense => 6,
        PiiCategory::VatId => 7,
        PiiCategory::Email => 8,
        PiiCategory::Phone => 9,
        PiiCategory::Ssn => 10,
        PiiCategory::CreditCard => 11,
        PiiCategory::PostalCode => 12,
        PiiCategory::IpAddress => 13,
        PiiCategory::Iban => 14,
        PiiCategory::SwiftBic => 15,
        PiiCategory::DateOfBirth => 16,
        PiiCategory::Person => 17,
        PiiCategory::Organization => 18,
        PiiCategory::Location => 19,
        PiiCategory::Custom(_) => 20,
    };
    let label = match category {
        PiiCategory::Custom(label) => label.as_str(),
        _ => "",
    };
    (rank, label)
}

/// The active categories in [`category_key`] order. `active` is a hash set, so
/// without a fixed order the scan order, and with it which built-in category
/// wins a same-span tie in [`dedupe_overlaps`] and the literal Markdown plan,
/// would vary between runs.
pub(super) fn ordered_categories(active: &HashSet<PiiCategory>) -> Vec<PiiCategory> {
    let mut categories: Vec<PiiCategory> = active.iter().cloned().collect();
    categories.sort_by(|a, b| category_key(a).cmp(&category_key(b)));
    categories
}

/// Resolve overlapping matches into disjoint spans.
///
/// Strategy: walk matches in (start, -length) order; a match starting at or
/// after the previously-kept end is kept as its own span. One that starts inside
/// it and ends after it extends the kept match, which keeps its category and
/// detector, and one that lies inside it is dropped. Among matches of one span,
/// a validated national identifier wins, then input order: built-in categories
/// in scan order, custom literals, custom regexes, NER, then external findings.
fn dedupe_overlaps(mut matches: Vec<PatternMatch>) -> Vec<PatternMatch> {
    if matches.is_empty() {
        return matches;
    }
    matches.sort_by(|a, b| {
        a.start
            .cmp(&b.start)
            .then((b.end - b.start).cmp(&(a.end - a.start)))
            .then_with(|| a.identifier.is_none().cmp(&b.identifier.is_none()))
    });
    let mut kept: Vec<PatternMatch> = Vec::with_capacity(matches.len());
    for m in matches {
        match kept.last_mut() {
            Some(last) if m.start < last.end => {
                if m.end > last.end
                    && let Some(tail) = m.text.get(last.end - m.start..)
                {
                    last.text.push_str(tail);
                    last.end = m.end;
                }
            }
            _ => kept.push(m),
        }
    }
    kept
}

/// Detect entities in `text` with the configured NER backend.
///
/// Custom labels alone are enough to justify the call: a caller can ask for
/// `custom_labels` without asking for PERSON / ORGANIZATION / LOCATION, and
/// skipping the backend in that case meant custom labels were never redacted
/// (xberg-io/xberg#203).
#[cfg(feature = "ner")]
async fn collect_ner_entities(
    text: &str,
    ner_config: &crate::core::config::ner::NerConfig,
    active: &HashSet<PiiCategory>,
    cancel: Option<&CancellationToken>,
    usages: &mut Vec<crate::types::LlmUsage>,
) -> Result<Vec<Entity>> {
    let want_person = active.contains(&PiiCategory::Person);
    let want_organization = active.contains(&PiiCategory::Organization);
    let want_location = active.contains(&PiiCategory::Location);
    let want_custom = ner_config.custom_labels.iter().any(|label| !label.trim().is_empty());
    if !(want_person || want_organization || want_location || want_custom) {
        return Ok(Vec::new());
    }

    let mut categories: Vec<EntityCategory> = Vec::new();
    if want_person {
        categories.push(EntityCategory::Person);
    }
    if want_organization {
        categories.push(EntityCategory::Organization);
    }
    if want_location {
        categories.push(EntityCategory::Location);
    }

    crate::cancellation::check_stopped(cancel)?;
    let backend = make_ner_backend(ner_config).await?;
    let detection = backend.detect_with_usage(text, &categories, &ner_config.custom_labels, usages);
    #[cfg(all(feature = "tokio-runtime", any(feature = "ner-onnx", feature = "ner-candle-backend")))]
    let detection = crate::text::ner::with_cancel(cancel.cloned(), detection);
    detection.await
}

#[cfg(feature = "ner")]
async fn make_ner_backend(
    config: &crate::core::config::ner::NerConfig,
) -> Result<std::sync::Arc<dyn crate::text::ner::NerBackend>> {
    use crate::core::config::ner::NerBackendKind;

    match config.backend {
        NerBackendKind::Onnx => {
            #[cfg(feature = "ner-onnx")]
            {
                Ok(crate::text::ner::gline::get_or_init_backend(
                    config.model.as_deref(),
                    config.cache_dir.as_deref(),
                    config.acceleration.as_ref(),
                )
                .await?)
            }
            #[cfg(not(feature = "ner-onnx"))]
            {
                Err(crate::XbergError::MissingDependency(
                    "ner-onnx feature is not enabled — rebuild xberg with --features ner-onnx".to_string(),
                ))
            }
        }
        NerBackendKind::Llm => {
            #[cfg(all(feature = "ner-llm", not(all(target_os = "android", target_arch = "x86_64"))))]
            {
                let llm = config.llm.clone().ok_or_else(|| {
                    crate::XbergError::validation("Llm NER backend selected but NerConfig.llm is None".to_string())
                })?;
                let backend = crate::text::ner::llm::LlmBackend::new(llm);
                Ok(std::sync::Arc::new(backend))
            }
            #[cfg(not(all(feature = "ner-llm", not(all(target_os = "android", target_arch = "x86_64")))))]
            {
                Err(crate::XbergError::MissingDependency(
                    "ner-llm feature is not enabled — rebuild xberg with --features ner-llm".to_string(),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(category: EntityCategory, text: &str, start: u32, end: u32) -> Entity {
        Entity {
            category,
            text: text.to_string(),
            start,
            end,
            confidence: Some(0.99),
        }
    }

    #[cfg(feature = "ner")]
    #[test]
    fn annotation_text_holds_every_annotation_field_read_by_ner() {
        let document = ExtractedDocument {
            annotations: vec![crate::types::PdfAnnotation {
                annotation_type: crate::types::PdfAnnotationType::Highlight,
                content: Some("content".to_string()),
                page_number: 1,
                bounding_box: None,
                author: Some("author".to_string()),
                modified: None,
                color: None,
                subject: Some("subject".to_string()),
                quad_points: None,
                marked_text: Some("marked".to_string()),
                vertices: None,
                ink_list: None,
                measure: None,
            }],
            ..Default::default()
        };

        let (text, field_breaks) = annotation_text(&document);

        assert_eq!(text, "author\ncontent\nsubject\nmarked");
        assert_eq!(field_breaks, [6, 14, 22]);
    }

    #[cfg(feature = "ner")]
    #[test]
    fn a_mention_across_two_annotation_fields_is_cut_at_the_break() {
        let found = vec![
            entity(EntityCategory::Person, "Jane Doe\nJr.", 0, 12),
            entity(EntityCategory::Person, "Zarnak Quorlim", 13, 27),
        ];

        let texts: Vec<String> = split_at_field_breaks(found, &[8, 12])
            .into_iter()
            .map(|e| e.text)
            .collect();

        assert_eq!(texts, ["Jane Doe", "Jr.", "Zarnak Quorlim"]);
    }

    #[cfg(feature = "ner")]
    #[test]
    fn a_mention_with_a_line_break_inside_one_annotation_field_stays_whole() {
        // Fields "Bank of\nAmerica" and "Jane": the second break is the only inserted one.
        let found = vec![
            entity(EntityCategory::Organization, "Bank of\nAmerica", 0, 15),
            entity(EntityCategory::Person, "Jane", 16, 20),
        ];

        let texts: Vec<String> = split_at_field_breaks(found, &[15])
            .into_iter()
            .map(|e| e.text)
            .collect();

        assert_eq!(texts, ["Bank of\nAmerica", "Jane"]);
    }

    fn generated_literal_terms(
        case: usize,
        case_sensitive: bool,
    ) -> Vec<crate::core::config::redaction::RedactionTerm> {
        use crate::core::config::redaction::RedactionTerm;

        const ALPHABET: [char; 6] = ['a', 'b', 'A', '-', '+', ' '];
        let mut terms: Vec<_> = (0..16 + case)
            .map(|index| {
                // Only the first byte is '@', so the generated literal cannot overlap itself. ~keep
                let identifier: String = (0..6)
                    .map(|bit| if index & (1 << bit) == 0 { 'a' } else { 'b' })
                    .collect();
                let body: String = (0..2 + index % 5)
                    .map(|offset| ALPHABET[(case * 17 + index * 3 + offset * 5) % ALPHABET.len()])
                    .collect();
                RedactionTerm {
                    label: format!("term-{index}"),
                    value: format!("@{identifier}{body}"),
                    case_sensitive,
                }
            })
            .collect();
        terms[0].value = "kilo".to_string();
        terms[1].value = "sample".to_string();
        terms[3].value = format!("{}-", terms[2].value);
        terms[4].value = format!("?{}", terms[2].value);
        terms
    }

    fn match_records(matches: Vec<PatternMatch>) -> Vec<(usize, usize, PiiCategory, String)> {
        dedupe_overlaps(matches)
            .into_iter()
            .map(|matched| (matched.start, matched.end, matched.category, matched.text))
            .collect()
    }

    #[test]
    fn generated_shared_literals_match_regex_spans() {
        for case_sensitive in [false, true] {
            for case in 0..=24 {
                let terms = generated_literal_terms(case, case_sensitive);
                let mut ascii = format!("a b + - {} ?{} ", terms[3].value, terms[3].value);
                for (index, term) in terms.iter().cycle().skip(case).take(terms.len()).enumerate() {
                    let value = if index % 3 == 0 {
                        term.value.to_ascii_uppercase()
                    } else {
                        term.value.clone()
                    };
                    ascii.push_str(&value);
                    ascii.push(' ');
                }
                let unicode = format!("Kilo ſample {ascii}");
                let matcher =
                    LiteralMatcher::build(&terms, &ascii).expect("every generated set must take the shared path");
                let regexes: Vec<_> = terms
                    .iter()
                    .map(|term| {
                        compile_literal(term)
                            .expect("generated literal must compile")
                            .expect("generated literal is not empty")
                    })
                    .collect();

                for text in [&ascii, &unicode] {
                    let old = scan_regexes(
                        text,
                        regexes
                            .iter()
                            .map(|(label, regex)| (PiiCategory::Custom(label.clone()), regex)),
                    );
                    assert!(!old.is_empty(), "generated input must contain a match");
                    let mut shared = Vec::new();
                    matcher.append_matches(text, &mut shared);
                    assert_eq!(
                        match_records(shared),
                        match_records(old),
                        "case {case}, case_sensitive={case_sensitive}, input={text:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn same_span_phone_and_tax_id_resolve_to_the_tax_id_in_either_order() {
        let text = "Steuer-ID 65938214002";
        let phone = crate::text::redaction::patterns::scan_text(text, &[PiiCategory::Phone]);
        let tax = crate::text::redaction::patterns::scan_text(text, &[PiiCategory::TaxId]);
        let span = |matches: &[PatternMatch]| matches.iter().map(|m| (m.start, m.end)).collect::<Vec<_>>();
        assert_eq!(span(&phone), vec![(10, 21)]);
        assert_eq!(span(&tax), vec![(10, 21)]);
        for matches in [
            phone.iter().chain(&tax).cloned().collect::<Vec<_>>(),
            tax.iter().chain(&phone).cloned().collect(),
        ] {
            let kept = dedupe_overlaps(matches);
            assert_eq!(
                kept.iter()
                    .map(|m| (m.category.clone(), m.identifier.as_deref()))
                    .collect::<Vec<_>>(),
                vec![(PiiCategory::TaxId, Some("de.tax_id"))]
            );
        }
    }

    #[test]
    fn same_span_findings_without_an_identifier_keep_input_order() {
        let at = |category: PiiCategory| PatternMatch {
            start: 0,
            end: 11,
            category,
            text: "123-45-6789".into(),
            country: None,
            identifier: None,
        };
        for (first, second) in [
            (PiiCategory::Ssn, PiiCategory::Phone),
            (PiiCategory::Phone, PiiCategory::Ssn),
            (PiiCategory::Custom("zulu".into()), PiiCategory::Custom("alpha".into())),
            (PiiCategory::Custom("vip".into()), PiiCategory::Person),
            (PiiCategory::Email, PiiCategory::Organization),
        ] {
            let kept = dedupe_overlaps(vec![at(first.clone()), at(second)]);
            assert_eq!(kept.len(), 1);
            assert_eq!(kept[0].category, first);
        }
    }

    #[test]
    fn custom_term_beats_an_ner_person_on_the_same_span() {
        let mut doc = ExtractedDocument {
            content: "Zarnak Quorlim signed.".to_string(),
            ..Default::default()
        };
        let config = RedactionConfig {
            custom_terms: vec![crate::core::config::redaction::RedactionTerm::labeled(
                "vip",
                "Zarnak Quorlim",
            )],
            ..Default::default()
        };
        let entities = vec![entity(EntityCategory::Person, "Zarnak Quorlim", 0, 14)];

        redact_with_entities(&mut doc, &config, &entities).expect("redaction must succeed");

        let report = doc.redaction_report.expect("report present");
        assert_eq!(
            report
                .findings
                .iter()
                .map(|finding| (finding.start, finding.end, finding.category.clone()))
                .collect::<Vec<_>>(),
            vec![(0, 14, PiiCategory::Custom("vip".into()))]
        );
    }

    #[test]
    fn two_custom_labels_on_one_span_resolve_in_configuration_order() {
        for (first, second) in [("zulu", "alpha"), ("alpha", "zulu")] {
            let mut doc = ExtractedDocument {
                content: "Ticket QX-1234 closed.".to_string(),
                ..Default::default()
            };
            let config = RedactionConfig {
                custom_patterns: vec![
                    crate::core::config::redaction::RedactionPattern::labeled(first, r"QX-\d{4}"),
                    crate::core::config::redaction::RedactionPattern::labeled(second, r"QX-[0-9]+"),
                ],
                ..Default::default()
            };

            redact_with_entities(&mut doc, &config, &[]).expect("redaction must succeed");

            let report = doc.redaction_report.expect("report present");
            assert_eq!(
                report
                    .findings
                    .iter()
                    .map(|finding| (finding.start, finding.end, finding.category.clone()))
                    .collect::<Vec<_>>(),
                vec![(7, 14, PiiCategory::Custom(first.into()))]
            );
        }
    }

    #[test]
    fn active_categories_are_ordered_national_first_then_by_declaration() {
        let active: HashSet<PiiCategory> = [
            PiiCategory::Custom("b".into()),
            PiiCategory::Phone,
            PiiCategory::Custom("a".into()),
            PiiCategory::TaxId,
            PiiCategory::Email,
        ]
        .into_iter()
        .collect();
        assert_eq!(
            ordered_categories(&active),
            vec![
                PiiCategory::TaxId,
                PiiCategory::Email,
                PiiCategory::Phone,
                PiiCategory::Custom("a".into()),
                PiiCategory::Custom("b".into()),
            ]
        );
    }

    #[test]
    fn test_dedupe_overlaps_keeps_longer_first() {
        let matches = vec![
            PatternMatch {
                start: 0,
                end: 10,
                category: PiiCategory::Email,
                text: "long@x.com".into(),
                country: None,
                identifier: None,
            },
            PatternMatch {
                start: 5,
                end: 8,
                category: PiiCategory::Phone,
                text: "555".into(),
                country: None,
                identifier: None,
            },
        ];
        let kept = dedupe_overlaps(matches);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].category, PiiCategory::Email);
    }

    #[test]
    fn partly_overlapping_matches_become_one_span() {
        let text = "abcdefgh";
        let at = |start: usize, end: usize, category: PiiCategory| PatternMatch {
            start,
            end,
            category,
            text: text[start..end].to_string(),
            country: None,
            identifier: None,
        };

        assert_eq!(
            match_records(vec![
                at(1, 6, PiiCategory::Phone),
                at(0, 4, PiiCategory::Person),
                at(5, 7, PiiCategory::Email),
                at(7, 8, PiiCategory::Ssn),
            ]),
            vec![
                (0, 7, PiiCategory::Person, "abcdefg".to_string()),
                (7, 8, PiiCategory::Ssn, "h".to_string()),
            ]
        );
    }

    #[test]
    fn is_applicable_rejects_a_span_that_no_longer_holds_its_text() {
        let text = "Contact Ada Lovelace today";
        let stale = PatternMatch {
            start: 0,
            end: 7,
            category: PiiCategory::Person,
            text: "Ada Lovelace".into(),
            country: None,
            identifier: None,
        };
        assert!(!is_applicable(text, &stale));

        let out_of_range = PatternMatch {
            start: 100,
            end: 112,
            category: PiiCategory::Person,
            text: "Ada Lovelace".into(),
            country: None,
            identifier: None,
        };
        assert!(!is_applicable(text, &out_of_range));

        let good = PatternMatch {
            start: 8,
            end: 20,
            category: PiiCategory::Person,
            text: "Ada Lovelace".into(),
            country: None,
            identifier: None,
        };
        assert!(is_applicable(text, &good));
    }

    /// A data tree whose deepest node, `depth` levels below the root, holds `value`.
    fn document_with_data_depth(depth: usize, value: &str) -> ExtractedDocument {
        let data_node = |value: Option<String>, children: Vec<CodeDataNode>| CodeDataNode {
            kind: crate::types::metadata::CodeDataNodeKind::default(),
            key: None,
            value,
            attributes: Vec::new(),
            children,
            byte_start: 0,
            byte_end: 0,
        };
        let mut node = data_node(Some(value.to_string()), Vec::new());
        for _ in 0..depth {
            node = data_node(None, vec![node]);
        }
        let mut document = ExtractedDocument {
            content: value.to_string(),
            ..Default::default()
        };
        document.metadata.format = Some(FormatMetadata::Code(crate::types::metadata::CodeMetadata {
            chunks: Vec::new(),
            data: Some(node),
        }));
        document
    }

    fn deepest_data_value(document: &ExtractedDocument) -> Option<&str> {
        let Some(FormatMetadata::Code(code)) = &document.metadata.format else {
            return None;
        };
        let mut node = code.data.as_ref()?;
        while let Some(child) = node.children.first() {
            node = child;
        }
        node.value.as_deref()
    }

    fn zarnak_term_config() -> RedactionConfig {
        RedactionConfig {
            custom_terms: vec![crate::core::config::redaction::RedactionTerm::labeled("vip", "Zarnak")],
            ..Default::default()
        }
    }

    #[test]
    fn data_tree_at_the_nesting_limit_is_redacted() {
        let mut document = document_with_data_depth(MAX_BLOCK_NESTING_DEPTH, "Zarnak");

        redact_with_entities(&mut document, &zarnak_term_config(), &[]).expect("redaction must succeed");

        assert_eq!(deepest_data_value(&document), Some("[REDACTED]"));
    }

    #[test]
    fn data_tree_past_the_nesting_limit_is_an_error_and_changes_nothing() {
        let mut document = document_with_data_depth(MAX_BLOCK_NESTING_DEPTH + 1, "Zarnak");

        let error = redact_with_entities(&mut document, &zarnak_term_config(), &[]).expect_err("must fail");

        assert!(
            matches!(&error, crate::XbergError::Validation { message, .. }
                if message == "Redaction exceeds the block nesting depth limit"),
            "{error:?}"
        );
        assert_eq!(document.content, "Zarnak");
        assert_eq!(deepest_data_value(&document), Some("Zarnak"));
        assert!(document.redaction_report.is_none());
    }

    fn compile_error_message(config: &RedactionConfig) -> String {
        match compile_custom(config, false, None) {
            Err(crate::XbergError::Validation { message, .. }) => message,
            Err(other) => panic!("unexpected error: {other:?}"),
            Ok(_) => panic!("the matcher must not compile"),
        }
    }

    #[tokio::test]
    async fn a_selected_name_category_without_a_backend_is_an_error_unless_entities_are_supplied() {
        let config = RedactionConfig {
            categories: [PiiCategory::Person].into_iter().collect(),
            ..Default::default()
        };
        let mut doc = ExtractedDocument {
            content: "Zarnak signed".to_string(),
            ..Default::default()
        };

        match redact(&mut doc, &config).await {
            Err(crate::XbergError::Validation { message, .. }) => assert_eq!(
                message,
                "RedactionConfig.categories: person, organization and location need RedactionConfig.ner"
            ),
            other => panic!("expected a validation error, got {other:?}"),
        }
        assert_eq!(doc.content, "Zarnak signed");

        let person = Entity {
            category: EntityCategory::Person,
            text: "Zarnak".to_string(),
            start: 0,
            end: 6,
            confidence: None,
        };
        redact_with_entities(&mut doc, &config, &[person]).expect("supplied entities need no backend");
        assert_eq!(doc.content, "[REDACTED] signed");
    }

    #[cfg(not(feature = "ner"))]
    #[tokio::test]
    async fn redact_with_ner_in_a_build_without_the_ner_feature_is_an_error() {
        let config = RedactionConfig {
            ner: Some(crate::core::config::ner::NerConfig::default()),
            ..Default::default()
        };
        let mut doc = ExtractedDocument {
            content: "Zarnak signed".to_string(),
            ..Default::default()
        };

        match redact(&mut doc, &config).await {
            Err(crate::XbergError::Validation { message, .. }) => {
                assert_eq!(message, "RedactionConfig.ner requires a build with the `ner` feature");
            }
            other => panic!("expected a validation error, got {other:?}"),
        }
        assert_eq!(doc.content, "Zarnak signed");
    }

    #[test]
    fn a_term_without_its_own_label_is_reported_as_custom() {
        use crate::core::config::redaction::RedactionTerm;

        let config = RedactionConfig {
            strategy: crate::types::redaction::RedactionStrategy::TokenReplace,
            custom_terms: vec![
                RedactionTerm::literal("Jane Doe"),
                RedactionTerm::literal("Quorlim"),
                RedactionTerm::labeled("vip", "Zarnak"),
            ],
            ..Default::default()
        };
        let mut doc = ExtractedDocument {
            content: "Jane Doe signed for quorlim and Zarnak".to_string(),
            ..Default::default()
        };

        redact_with_entities(&mut doc, &config, &[]).expect("redaction must succeed");

        assert_eq!(doc.content, "[CUSTOM_1] signed for [CUSTOM_2] and [VIP_1]");
        let report = doc.redaction_report.as_ref().expect("report");
        assert_eq!(
            report.findings.iter().map(|f| f.category.clone()).collect::<Vec<_>>(),
            vec![
                PiiCategory::Custom("custom".to_string()),
                PiiCategory::Custom("custom".to_string()),
                PiiCategory::Custom("vip".to_string()),
            ]
        );
        let serialized = serde_json::to_string(&doc).expect("serializes").to_lowercase();
        assert!(!serialized.contains("jane"), "{serialized}");
        assert!(!serialized.contains("quorlim"), "{serialized}");
    }

    #[test]
    fn a_term_that_cannot_be_compiled_is_an_error_without_its_text() {
        let config = RedactionConfig {
            custom_terms: vec![crate::core::config::redaction::RedactionTerm::literal(
                "k".repeat(2_000_000),
            )],
            ..Default::default()
        };

        let message = compile_error_message(&config);

        assert!(
            message.starts_with("RedactionConfig.custom_terms[0] cannot be compiled into a matcher: "),
            "{message:.200}"
        );
        assert!(!message.contains("kkkk"));
    }

    #[test]
    fn a_pattern_that_cannot_be_compiled_is_an_error_without_its_text() {
        for (pattern, reason) in [
            ("a{1000}{1000}{100}", "Compiled regex exceeds size limit"),
            ("(zarnak", "invalid syntax"),
        ] {
            let config = RedactionConfig {
                custom_patterns: vec![crate::core::config::redaction::RedactionPattern::labeled(
                    "vip", pattern,
                )],
                ..Default::default()
            };

            let message = compile_error_message(&config);

            assert!(
                message.starts_with(&format!(
                    "RedactionConfig.custom_patterns[0] cannot be compiled: {reason}"
                )),
                "{message}"
            );
            assert!(!message.contains(pattern), "{message}");
        }
    }

    #[test]
    fn splice_matches_replacing_each_range_from_the_end() {
        const ALPHABET: [char; 5] = ['a', ' ', '\u{e9}', '\u{4e2d}', '\u{1f600}'];
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |bound: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % bound as u64) as usize
        };
        let mut edited = 0;
        for _ in 0..200 {
            let text: String = (0..next(60)).map(|_| ALPHABET[next(ALPHABET.len())]).collect();
            let boundaries: Vec<usize> = text.char_indices().map(|(at, _)| at).chain([text.len()]).collect();
            let mut edits = Vec::new();
            let mut index = 0;
            while index + 1 < boundaries.len() {
                let start = index + next(4);
                let end = start + 1 + next(3);
                if end >= boundaries.len() {
                    break;
                }
                let replacement: String = (0..next(5)).map(|_| ALPHABET[next(ALPHABET.len())]).collect();
                edits.push((boundaries[start], boundaries[end], replacement));
                index = end;
            }
            let mut expected = text.clone();
            for (start, end, replacement) in edits.iter().rev() {
                expected.replace_range(*start..*end, replacement);
            }
            edited += edits.len();
            let spliced = splice(String::new(), &text, &edits);
            assert_eq!(spliced, expected, "{text:?} {edits:?}");
        }
        assert!(edited > 200, "the inputs must carry edits, got {edited}");
    }

    #[test]
    fn redactable_category_requires_an_allowlisted_custom_label() {
        let allowed: HashSet<String> = ["treatment".to_string()].into_iter().collect();
        assert_eq!(
            redactable_category(&EntityCategory::Custom("Treatment".into()), &allowed),
            Some(PiiCategory::Custom("Treatment".into()))
        );
        assert_eq!(
            redactable_category(&EntityCategory::Custom("Invented".into()), &allowed),
            None
        );
        assert_eq!(
            redactable_category(&EntityCategory::Person, &allowed),
            Some(PiiCategory::Person)
        );
        assert_eq!(redactable_category(&EntityCategory::Email, &allowed), None);
    }

    /// The capturing variant returns exactly the TokenReplace substitutions:
    /// every token in the rewritten content maps back to the original PII.
    #[cfg(feature = "redaction-rehydrate")]
    #[tokio::test]
    async fn capture_returns_token_to_original_map() {
        let email = "alice@example.com";
        let phone = "+1-555-123-4567";
        let mut doc = ExtractedDocument {
            content: format!("Contact {email} or call {phone}. Again: {email}."),
            ..Default::default()
        };
        let config = RedactionConfig {
            strategy: crate::types::redaction::RedactionStrategy::TokenReplace,
            ..Default::default()
        };

        let map = redact_capturing_rehydration_map(&mut doc, &config)
            .await
            .expect("capture must succeed");

        assert!(
            !doc.content.contains(email),
            "content still holds the email: {}",
            doc.content
        );
        assert_eq!(
            map.values().filter(|v| v.as_str() == email).count(),
            1,
            "repeated originals must dedupe to one token: {map:?}"
        );
        let mut rehydrated = doc.content.clone();
        for (token, original) in &map {
            rehydrated = rehydrated.replace(token, original);
        }
        assert!(
            rehydrated.contains(email) && rehydrated.contains(phone),
            "rehydrated: {rehydrated}"
        );
    }

    /// Regression for xberg-io/xberg#1223: redaction must mask PII on every
    /// structured surface, not just `content`.
    #[tokio::test]
    async fn redaction_rewrites_the_kept_text_layer() {
        let email = "alice@example.com";
        let mut doc = ExtractedDocument {
            pages: vec![crate::types::PageContent {
                page_number: 1,
                content: format!("OCR reading of {email}."),
                tables: Vec::new(),
                image_indices: Vec::new(),
                image_preprocessing: None,
                hierarchy: None,
                is_blank: None,
                layout_regions: Vec::new(),
                speaker_notes: None,
                section_name: None,
                sheet_name: None,
                ocr_confidence: None,
                native_content: Some(format!("Text layer with {email}.")),
                geometry: None,
                viewports: Vec::new(),
            }],
            ..Default::default()
        };

        redact(&mut doc, &RedactionConfig::default())
            .await
            .expect("redaction must succeed");

        let page = &doc.pages[0];
        let native_content = page
            .native_content
            .as_deref()
            .expect("the kept text layer stays present");
        assert!(
            native_content.starts_with("Text layer with ") && !native_content.contains(email),
            "the kept text layer must be redacted in place: {native_content:?}"
        );
        assert!(
            page.content.starts_with("OCR reading of ") && !page.content.contains(email),
            "the page content must be redacted too: {:?}",
            page.content
        );
    }

    #[tokio::test]
    async fn redacts_every_text_bearing_field() {
        use crate::types::form_field::PdfFormField;
        use crate::types::uri::{ExtractedUri, UriKind};

        let email = "alice@example.com";
        let mut doc = ExtractedDocument {
            content: format!("Contact {email} for details."),
            tables: vec![std::sync::Arc::new(crate::types::tables::Table {
                cells: vec![vec!["Name".into(), email.into()]],
                columns: Some(vec!["Name".into(), email.into()]),
                page_number: 1,
                bounding_box: None,
                ..Default::default()
            })],
            pages: vec![crate::types::PageContent {
                page_number: 1,
                content: format!("Page mentions {email}."),
                tables: vec![std::sync::Arc::new(crate::types::tables::Table {
                    cells: vec![vec!["Name".into(), email.into()]],
                    columns: Some(vec!["Name".into(), email.into()]),
                    ..Default::default()
                })],
                image_indices: Vec::new(),
                image_preprocessing: None,
                hierarchy: None,
                is_blank: None,
                layout_regions: Vec::new(),
                speaker_notes: None,
                section_name: None,
                sheet_name: None,
                ocr_confidence: None,
                native_content: None,
                geometry: None,
                viewports: Vec::new(),
            }],
            uris: vec![ExtractedUri {
                url: format!("mailto:{email}"),
                label: Some(email.into()),
                page: None,
                kind: UriKind::Email,
            }],
            form_fields: vec![PdfFormField {
                name: "applicant_email".into(),
                full_name: "form.applicant_email".into(),
                field_type: crate::types::form_field::FormFieldType::Text,
                value: Some(email.into()),
                default_value: None,
                flags: 0,
                page: None,
                bbox: None,
                max_length: None,
                tooltip: None,
            }],
            structured_output: Some(serde_json::json!({ "email": email })),
            ..Default::default()
        };
        doc.metadata.subject = Some(format!("Re: {email}"));
        doc.metadata.created_by = Some(email.to_string());

        let config = RedactionConfig::default();
        redact(&mut doc, &config).await.expect("redaction must succeed");

        let mut leaks: Vec<&str> = Vec::new();
        if doc.content.contains(email) {
            leaks.push("content");
        }
        if doc.tables[0].cells.iter().flatten().any(|c| c.contains(email))
            || crate::table_to_markdown(&doc.tables[0]).contains(email)
            || doc.tables[0]
                .columns
                .as_ref()
                .is_some_and(|columns| columns.iter().any(|column| column.contains(email)))
        {
            leaks.push("tables");
        }
        let page = &doc.pages[0];
        if page.content.contains(email) {
            leaks.push("pages");
        }
        if page.tables[0]
            .columns
            .as_ref()
            .is_some_and(|columns| columns.iter().any(|column| column.contains(email)))
        {
            leaks.push("page.tables");
        }
        let uri = &doc.uris.as_slice()[0];
        if uri.url.contains(email) || uri.label.as_deref().unwrap_or("").contains(email) {
            leaks.push("uris");
        }
        if doc.form_fields[0].value.as_deref().unwrap_or("").contains(email) {
            leaks.push("form_fields");
        }
        if doc.metadata.subject.as_deref().unwrap_or("").contains(email) {
            leaks.push("metadata.subject");
        }
        if doc.metadata.created_by.as_deref().unwrap_or("").contains(email) {
            leaks.push("metadata.created_by");
        }
        if doc.structured_output.as_ref().unwrap().to_string().contains(email) {
            leaks.push("structured_output");
        }
        assert!(leaks.is_empty(), "PII leaked on fields: {leaks:?}");
    }

    async fn assert_format_strings_redacted(format_with: impl Fn(&str) -> FormatMetadata) {
        let mut doc = ExtractedDocument::default();
        doc.metadata.format = Some(format_with("alice@example.com"));

        redact(&mut doc, &RedactionConfig::default())
            .await
            .expect("redaction must succeed");

        assert_eq!(
            serde_json::to_value(&doc.metadata.format).expect("format metadata serializes"),
            serde_json::to_value(Some(format_with("[REDACTED]"))).expect("format metadata serializes"),
        );
    }

    #[tokio::test]
    async fn should_redact_geojson_and_geotiff_metadata_strings() {
        use crate::types::metadata::{GeoJsonMetadata, GeoTiffMetadata, ImageMetadata};

        assert_format_strings_redacted(|value| {
            FormatMetadata::GeoJson(GeoJsonMetadata {
                document_type: value.to_string(),
                name: Some(value.to_string()),
                property_keys: vec![value.to_string()],
                ..Default::default()
            })
        })
        .await;
        assert_format_strings_redacted(|value| {
            FormatMetadata::Image(ImageMetadata {
                georeferencing: Some(GeoTiffMetadata {
                    citation: Some(value.to_string()),
                    ..Default::default()
                }),
                ..Default::default()
            })
        })
        .await;
    }

    #[cfg(feature = "office")]
    #[tokio::test]
    async fn should_redact_model_summary_strings() {
        use crate::types::metadata::{
            DxfMetadata, IfcMetadata, IgesMetadata, ShapefileAttributes, ShapefileCrs, ShapefileField,
            ShapefileGeometry, ShapefileLayer, ShapefileMetadata,
        };

        assert_format_strings_redacted(|value| {
            FormatMetadata::Dxf(DxfMetadata {
                version: Some(value.to_string()),
                code_page: Some(value.to_string()),
                ..Default::default()
            })
        })
        .await;
        let model = |value: &str| IfcMetadata {
            schemas: vec![value.to_string()],
            units: vec![value.to_string()],
            ..Default::default()
        };
        assert_format_strings_redacted(|value| FormatMetadata::Ifc(model(value))).await;
        assert_format_strings_redacted(|value| FormatMetadata::Step(model(value))).await;
        assert_format_strings_redacted(|value| {
            FormatMetadata::Iges(IgesMetadata {
                product: Some(value.to_string()),
                file_name: Some(value.to_string()),
                system: Some(value.to_string()),
                units: Some(value.to_string()),
                units_name: Some(value.to_string()),
                author: Some(value.to_string()),
                organization: Some(value.to_string()),
                ..Default::default()
            })
        })
        .await;
        assert_format_strings_redacted(|value| {
            let geometry = ShapefileGeometry {
                geometry_type: value.to_string(),
                ..Default::default()
            };
            FormatMetadata::Shapefile(ShapefileMetadata {
                geometry: Some(geometry.clone()),
                layers: vec![ShapefileLayer {
                    shp: value.to_string(),
                    dbf: Some(value.to_string()),
                    geometry,
                    crs: Some(ShapefileCrs {
                        name: value.to_string(),
                        ..Default::default()
                    }),
                    attributes: Some(ShapefileAttributes {
                        fields: vec![ShapefileField {
                            name: value.to_string(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                }],
            })
        })
        .await;
    }

    #[cfg(feature = "xml")]
    #[tokio::test]
    async fn should_redact_gpx_and_gml_summary_strings() {
        use crate::types::metadata::{GmlMetadata, GpxMetadata};

        assert_format_strings_redacted(|value| {
            FormatMetadata::Gpx(GpxMetadata {
                version: Some(value.to_string()),
                creator: Some(value.to_string()),
                ..Default::default()
            })
        })
        .await;
        assert_format_strings_redacted(|value| {
            FormatMetadata::Gml(GmlMetadata {
                root_element: value.to_string(),
                reference_systems: vec![value.to_string()],
                envelope_reference_system: Some(value.to_string()),
                ..Default::default()
            })
        })
        .await;
    }

    /// xberg-io/xberg#200 — every occurrence of an NER mention must be redacted,
    /// not just the first.
    #[test]
    fn should_redact_a_table_term_split_by_script_tags_gh3541() {
        let table = crate::types::tables::Table {
            cells: vec![
                vec!["Name".into()],
                vec!["Zarnak Quorlim".into()],
                vec!["H<sub>2</sub>O".into()],
            ],
            ..Default::default()
        };
        let mut doc = ExtractedDocument {
            content: "Zarnak Quorlim".to_string(),
            tables: vec![std::sync::Arc::new(table.clone())],
            pages: vec![crate::types::PageContent {
                page_number: 1,
                content: "Zarnak Quorlim".to_string(),
                tables: vec![std::sync::Arc::new(table)],
                image_indices: Vec::new(),
                image_preprocessing: None,
                hierarchy: None,
                is_blank: None,
                layout_regions: Vec::new(),
                speaker_notes: None,
                section_name: None,
                sheet_name: None,
                ocr_confidence: None,
                native_content: None,
                geometry: None,
                viewports: Vec::new(),
            }],
            ..Default::default()
        };
        let entities = vec![entity(EntityCategory::Person, "Zarnak Quorlim", 0, 14)];

        redact_with_entities(&mut doc, &RedactionConfig::default(), &entities).expect("redaction must succeed");

        let page_table = &doc.pages[0].tables[0];
        for table in [&doc.tables[0], page_table.as_ref()] {
            assert_eq!(table.cells[1], ["[REDACTED]"]);
            assert_eq!(
                crate::table_to_markdown(table),
                "| Name |\n| --- |\n| [REDACTED] |\n| H<sub>2</sub>O |\n"
            );
        }
    }

    #[test]
    fn should_redact_a_table_term_split_by_underline_and_strikethrough_tags_gh3541() {
        for markup in ["<u>Quorlim</u>", "~~Quorlim~~"] {
            let mut doc = table_doc(vec![vec!["Name".into()], vec!["Zarnak Quorlim".into()]], None);

            redact_person(&mut doc).expect("redaction must succeed");

            assert_eq!(doc.tables[0].cells[1], ["[REDACTED]"], "{markup}");
            assert_eq!(
                crate::table_to_markdown(&doc.tables[0]),
                "| Name |\n| --- |\n| [REDACTED] |\n",
                "{markup}"
            );
        }
    }

    #[test]
    fn should_write_a_rewritten_table_cell_as_literal_markdown_gh3541() {
        let cell = "`Jane *Doe*` Zarnak <sup>Quorlim</sup>";
        let mut doc = ExtractedDocument {
            content: "Zarnak Quorlim".to_string(),
            tables: vec![std::sync::Arc::new(crate::types::tables::Table {
                cells: vec![vec![cell.into()]],
                ..Default::default()
            })],
            ..Default::default()
        };
        let entities = vec![
            entity(EntityCategory::Person, "Zarnak Quorlim", 0, 14),
            entity(EntityCategory::Person, "Jane Doe", 0, 8),
        ];

        redact_with_entities(&mut doc, &RedactionConfig::default(), &entities).expect("redaction must succeed");

        assert_eq!(doc.tables[0].cells[0], ["Jane *Doe* [REDACTED]"]);
        assert_eq!(
            crate::table_to_markdown(&doc.tables[0]),
            crate::rendering::common::render_table_markdown(&[vec!["Jane *Doe* [REDACTED]".to_string()]])
        );
    }

    #[test]
    fn should_drop_node_annotations_only_where_the_node_text_changed() {
        use crate::types::document_structure::{DocumentNode, DocumentStructure, TextAnnotation};
        let node = |content: NodeContent| DocumentNode {
            id: String::new(),
            content,
            parent: None,
            children: vec![],
            content_layer: Default::default(),
            page: None,
            page_end: None,
            bbox: None,
            annotations: vec![TextAnnotation {
                start: 0,
                end: 4,
                kind: AnnotationKind::Bold,
            }],
            attributes: None,
        };
        let paragraph = |text: &str| NodeContent::Paragraph { text: text.to_string() };
        let mut doc = ExtractedDocument {
            content: "safe content".to_string(),
            document: Some(DocumentStructure {
                nodes: vec![
                    node(paragraph("met Zarnak today")),
                    node(paragraph("untouched")),
                    node(NodeContent::Citation {
                        key: "Zarnak".to_string(),
                        text: "untouched".to_string(),
                    }),
                    node(NodeContent::Slide {
                        number: 1,
                        title: Some("Zarnak".to_string()),
                    }),
                ],
                source_format: None,
                relationships: vec![],
                node_types: vec![],
            }),
            ..Default::default()
        };
        let config = RedactionConfig {
            custom_terms: vec![crate::core::config::redaction::RedactionTerm::labeled("name", "Zarnak")],
            strategy: crate::types::redaction::RedactionStrategy::Mask,
            ..Default::default()
        };

        redact_with_entities(&mut doc, &config, &[]).expect("redaction must succeed");

        let nodes = &doc.document.as_ref().expect("structure").nodes;
        let kept: Vec<usize> = nodes.iter().map(|node| node.annotations.len()).collect();
        assert_eq!(kept, [0, 1, 1, 0]);
        assert_eq!(nodes[0].content.text(), Some("met [REDACTED] today"));
    }

    #[test]
    fn should_drop_the_annotations_of_a_redacted_cell_only() {
        let mut doc = table_doc(vec![vec!["Zarnak Quorlim".into(), "x2".into()]], None);
        std::sync::Arc::make_mut(&mut doc.tables[0]).cell_annotations = [0, 1]
            .map(|col| crate::types::TableCellAnnotation {
                row: 0,
                col,
                annotation: crate::types::builder::superscript(1, 2),
            })
            .to_vec();

        redact_person(&mut doc).expect("redaction must succeed");

        assert_eq!(doc.tables[0].cells[0], ["[REDACTED]", "x2"]);
        let kept: Vec<_> = doc.tables[0].cell_annotations.iter().map(|record| record.col).collect();
        assert_eq!(kept, [1]);
    }

    fn table_doc(cells: Vec<Vec<String>>, columns: Option<Vec<String>>) -> ExtractedDocument {
        ExtractedDocument {
            content: "Zarnak Quorlim".to_string(),
            tables: vec![std::sync::Arc::new(crate::types::tables::Table {
                cells,
                columns,
                ..Default::default()
            })],
            ..Default::default()
        }
    }

    fn redact_person(doc: &mut ExtractedDocument) -> Result<()> {
        let entities = vec![entity(EntityCategory::Person, "Zarnak Quorlim", 0, 14)];
        redact_with_entities(doc, &RedactionConfig::default(), &entities)
    }

    #[test]
    fn should_refuse_a_table_cell_whose_markdown_reading_cannot_be_proved_gh3541() {
        let cell = format!("{}Zarnak <sup>Quorlim</sup>", "> ".repeat(1100));
        let mut doc = table_doc(vec![vec![cell]], None);

        let error = redact_person(&mut doc).expect_err("an unreadable cell must fail closed");

        assert!(error.to_string().contains("table cell"), "{error}");
    }

    #[test]
    fn should_redact_table_cells_holding_character_references_gh3541() {
        let mut doc = table_doc(
            vec![vec!["Smith &amp; Sons".into(), "a?x=1&amp;y=2&nbsp;&#39;&copy;".into()]],
            Some(vec!["Q &amp; A".into()]),
        );

        redact_person(&mut doc).expect("a cell with character references must redact");

        assert_eq!(
            doc.tables[0].cells[0],
            ["Smith &amp; Sons", "a?x=1&amp;y=2&nbsp;&#39;&copy;"]
        );
        assert_eq!(doc.tables[0].columns.as_deref(), Some(&["Q &amp; A".to_string()][..]));
    }

    #[test]
    fn should_redact_a_table_term_hidden_by_a_character_reference_gh3541() {
        let mut doc = table_doc(vec![vec!["Zar&#110;ak Quorlim".into()]], None);

        redact_person(&mut doc).expect("redaction must succeed");

        assert_eq!(doc.tables[0].cells[0], ["[REDACTED]"]);
        let markdown = crate::table_to_markdown(&doc.tables[0]);
        assert!(!markdown.contains("Quorlim"), "{markdown}");
    }

    #[test]
    fn should_redact_a_table_holding_an_empty_footnote_definition_cell_gh3541() {
        let cells = ["[^1]:", "a[^1]\n\n[^1]:"];
        for cell in cells {
            assert!(
                crate::rendering::VisibleMarkdown::parse(cell, &SecurityLimits::default()).is_some(),
                "{cell:?}"
            );
        }
        let mut doc = table_doc(vec![cells.iter().map(|cell| cell.to_string()).collect()], None);

        redact_person(&mut doc).expect("an empty footnote definition cell must redact");

        assert_eq!(doc.tables[0].cells[0], cells);
    }

    #[test]
    fn should_keep_a_pipe_in_a_rewritten_table_cell_one_column_gh3541() {
        let mut doc = table_doc(vec![vec!["a|b Zarnak <sup>Quorlim</sup>".into()]], None);

        redact_person(&mut doc).expect("redaction must succeed");

        assert_eq!(doc.tables[0].cells[0], ["a|b [REDACTED]"]);
        assert_eq!(
            crate::table_to_markdown(&doc.tables[0]),
            crate::rendering::common::render_table_markdown(&[vec!["a|b [REDACTED]".to_string()]])
        );
    }

    #[test]
    fn should_redact_a_table_column_label_term_split_by_script_tags_gh3541() {
        let mut doc = table_doc(vec![vec!["x".into()]], Some(vec!["Zarnak <sup>Quorlim</sup>".into()]));

        redact_person(&mut doc).expect("redaction must succeed");

        assert_eq!(doc.tables[0].columns.as_deref(), Some(&["[REDACTED]".to_string()][..]));
    }

    #[test]
    fn redacts_every_occurrence_of_an_ner_mention() {
        let mut doc = ExtractedDocument {
            content: "Zarnak Quorlim signed. Later Zarnak Quorlim paid. Zarnak Quorlim left.".to_string(),
            ..Default::default()
        };
        let entities = vec![entity(EntityCategory::Person, "Zarnak Quorlim", 0, 14)];

        redact_with_entities(&mut doc, &RedactionConfig::default(), &entities).expect("redaction must succeed");

        assert_eq!(doc.content.matches("[REDACTED]").count(), 3, "content: {}", doc.content);
        assert!(!doc.content.contains("Zarnak Quorlim"), "content: {}", doc.content);
    }

    /// The Markdown writer escapes math, so `x*y` in math is `x&#42;y` in the formatted text. The
    /// redaction pass must read that text as `x*y`, find the term, and not keep the formatted
    /// content with the term hidden behind a character reference.
    #[tokio::test]
    async fn should_not_keep_formatted_markdown_that_hides_a_term_in_escaped_math() {
        let mut doc = ExtractedDocument {
            content: "Take x*y and more.\n".to_string(),
            formatted_content: Some("Take $x&#42;y$ and more.\n".to_string()),
            ..Default::default()
        };
        let config = RedactionConfig {
            strategy: crate::types::redaction::RedactionStrategy::Mask,
            custom_terms: vec![crate::core::config::redaction::RedactionTerm::labeled("expr", "x*y")],
            ..Default::default()
        };

        struct MarkdownSurfaces;
        impl RedactionSurfaces for MarkdownSurfaces {
            fn formatted_markdown(&self) -> bool {
                true
            }
            fn formatted_written_by_xberg(&self) -> bool {
                true
            }
        }

        redact_with_security_limits(&mut doc, &config, &SecurityLimits::default(), &MarkdownSurfaces, None)
            .await
            .expect("redaction must succeed");

        assert!(!doc.content.contains("x*y"), "content: {}", doc.content);
        assert!(
            doc.formatted_content
                .as_deref()
                .is_none_or(|text| !text.contains("x&#42;y")),
            "formatted: {:?}",
            doc.formatted_content
        );
    }

    /// Formatted Markdown that an extractor made, not the Markdown writer, holds a doubled backslash
    /// in its math as the author wrote it. The pass must not read it as one backslash: a term of one
    /// backslash is not in that text, and the formatted content stays as it is.
    #[tokio::test]
    async fn should_not_unescape_the_math_of_formatted_markdown_that_the_writer_did_not_make() {
        let formatted = r"Take $a \\ b$ now.".to_string() + "\n";
        let mut doc = ExtractedDocument {
            content: formatted.clone(),
            formatted_content: Some(formatted.clone()),
            ..Default::default()
        };
        let config = RedactionConfig {
            strategy: crate::types::redaction::RedactionStrategy::Mask,
            custom_terms: vec![crate::core::config::redaction::RedactionTerm::labeled("expr", r"a \ b")],
            ..Default::default()
        };

        struct SourceMarkdownSurfaces;
        impl RedactionSurfaces for SourceMarkdownSurfaces {
            fn formatted_markdown(&self) -> bool {
                true
            }
        }

        redact_with_security_limits(
            &mut doc,
            &config,
            &SecurityLimits::default(),
            &SourceMarkdownSurfaces,
            None,
        )
        .await
        .expect("redaction must succeed");

        assert_eq!(doc.formatted_content.as_deref(), Some(formatted.as_str()));
    }

    #[test]
    fn should_redact_numbers_in_json_values() {
        let mut doc = ExtractedDocument {
            content: "Card 4111111111111111".to_string(),
            structured_output: Some(serde_json::json!({"card": 4111111111111111u64, "paid": true, "ratio": 0.12345})),
            code_intelligence: Some(serde_json::json!({"start_byte": 12345})),
            ..Default::default()
        };
        doc.metadata
            .additional
            .insert("ssn".into(), serde_json::json!([123456789]));
        doc.metadata
            .additional
            .insert("word_count".into(), serde_json::json!(12345));
        let frames = serde_json::json!([{"page_number": 1, "width": 12000, "height": 16000}]);
        doc.metadata
            .additional
            .insert("ocr_page_coordinate_frames".into(), frames.clone());
        doc.metadata
            .additional
            .insert("ocr_processed_image_width".into(), serde_json::json!(12000));
        let config = RedactionConfig {
            custom_terms: vec![crate::core::config::redaction::RedactionTerm::labeled(
                "id",
                "123456789",
            )],
            ..Default::default()
        };

        redact_with_entities(&mut doc, &config, &[]).expect("redaction must succeed");

        assert_eq!(
            doc.structured_output,
            Some(serde_json::json!({"card": "[REDACTED]", "paid": true, "ratio": 0.12345}))
        );
        assert_eq!(doc.code_intelligence, Some(serde_json::json!({"start_byte": 12345})));
        assert_eq!(doc.metadata.additional["ssn"], serde_json::json!(["[REDACTED]"]));
        assert_eq!(doc.metadata.additional["word_count"], serde_json::json!(12345));
        assert_eq!(doc.metadata.additional["ocr_page_coordinate_frames"], frames);
        assert_eq!(
            doc.metadata.additional["ocr_processed_image_width"],
            serde_json::json!(12000)
        );
    }

    #[test]
    fn should_move_entity_spans_and_page_boundaries_with_the_redacted_content() {
        let boundary = |byte_start, byte_end, page_number| crate::types::PageBoundary {
            byte_start,
            byte_end,
            page_number,
        };
        let mut doc = ExtractedDocument {
            content: "alice@example.com met Bob".to_string(),
            entities: vec![
                entity(EntityCategory::Email, "alice@example.com", 0, 17),
                entity(EntityCategory::Custom("visitor".into()), "Bob", 22, 25),
            ],
            ..Default::default()
        };
        doc.metadata.pages = Some(crate::types::PageStructure {
            total_count: 2,
            unit_type: crate::types::PageUnitType::Page,
            boundaries: vec![boundary(0, 18, 1), boundary(18, 25, 2)],
            pages: Vec::new(),
        });

        redact_with_entities(&mut doc, &RedactionConfig::default(), &[]).expect("redaction must succeed");

        assert_eq!(doc.content, "[REDACTED] met Bob");
        let spans: Vec<(u32, u32)> = doc.entities.iter().map(|e| (e.start, e.end)).collect();
        assert_eq!(spans, [(0, 10), (15, 18)]);
        let pages: Vec<(usize, usize)> = doc
            .metadata
            .pages
            .map(|pages| pages.boundaries)
            .filter(|boundaries| !boundaries.is_empty())
            .expect("boundaries are kept")
            .iter()
            .map(|page| (page.byte_start, page.byte_end))
            .collect();
        assert_eq!(pages, [(0, 11), (11, 18)]);
    }

    #[test]
    fn should_move_the_byte_ranges_of_every_chunk_when_preserving_offsets() {
        for (preserve_offsets, expected) in [(true, [(0, 10), (11, 23)]), (false, [(0, 17), (18, 30)])] {
            let chunk = |content: &str, byte_start, byte_end| crate::types::Chunk {
                content: content.to_string(),
                chunk_type: Default::default(),
                embedding: None,
                sparse_embedding: None,
                late_interaction: None,
                metadata: crate::types::ChunkMetadata {
                    byte_start,
                    byte_end,
                    token_count: None,
                    chunk_index: 0,
                    total_chunks: 2,
                    first_page: None,
                    last_page: None,
                    heading_context: None,
                    heading_path: Vec::new(),
                    image_indices: Vec::new(),
                    node_ids: Vec::new(),
                    page_spans: Vec::new(),
                    classifications: Vec::new(),
                },
            };
            let mut doc = ExtractedDocument {
                content: "alice@example.com\nsecond chunk".to_string(),
                chunks: vec![chunk("alice@example.com", 0, 17), chunk("second chunk", 18, 30)],
                ..Default::default()
            };
            let config = RedactionConfig {
                preserve_offsets,
                ..Default::default()
            };

            redact_with_entities(&mut doc, &config, &[]).expect("redaction must succeed");

            let ranges: Vec<(usize, usize)> = doc
                .chunks
                .iter()
                .map(|chunk| (chunk.metadata.byte_start, chunk.metadata.byte_end))
                .collect();
            assert_eq!(ranges, expected, "preserve_offsets = {preserve_offsets}");
        }
    }

    #[test]
    fn should_move_an_offset_inside_a_replacement_to_its_bounds() {
        let edits = [(2, 6, 1), (8, 8 + 2, 5)];
        assert_eq!(moved_offset(&edits, 4, false), 2);
        assert_eq!(moved_offset(&edits, 4, true), 3);
        assert_eq!(moved_offset(&edits, 6, false), 3);
        assert_eq!(moved_offset(&edits, 12, true), 12);
    }

    /// xberg-io/xberg#204 — the report must count findings from every field.
    #[test]
    fn report_counts_findings_from_secondary_fields() {
        let mut doc = ExtractedDocument {
            content: "Zarnak Quorlim signed.".to_string(),
            ..Default::default()
        };
        doc.metadata.title = Some("Zarnak Quorlim".to_string());
        let entities = vec![entity(EntityCategory::Person, "Zarnak Quorlim", 0, 14)];

        redact_with_entities(&mut doc, &RedactionConfig::default(), &entities).expect("redaction must succeed");

        let report = doc.redaction_report.expect("report present");
        assert_eq!(report.total_redacted, 2);
        assert_eq!(report.findings.len(), 2);
        let places: Vec<(Option<&str>, u32, u32)> = report
            .findings
            .iter()
            .map(|finding| (finding.surface.as_deref(), finding.start, finding.end))
            .collect();
        assert_eq!(places, [(None, 0, 14), (Some("metadata"), 0, 14)]);
    }

    #[test]
    fn redaction_covers_the_source_uris_of_a_document() {
        let mut doc = ExtractedDocument {
            content: "Zarnak Quorlim signed.".to_string(),
            ..Default::default()
        };
        doc.metadata.source = Some(crate::types::SourceInfo {
            index: 0,
            uri: "file:///home/Zarnak Quorlim/report.pdf".to_string(),
            kind: "uri".to_string(),
            final_uri: "/home/Zarnak Quorlim/report.pdf".to_string(),
        });
        let entities = vec![entity(EntityCategory::Person, "Zarnak Quorlim", 0, 14)];

        redact_with_entities(&mut doc, &RedactionConfig::default(), &entities).expect("redaction must succeed");

        let source = doc.metadata.source.expect("source present");
        assert_eq!(source.uri, "file:///home/[REDACTED]/report.pdf");
        assert_eq!(source.final_uri, "/home/[REDACTED]/report.pdf");
        assert_eq!(source.kind, "uri");
    }

    #[test]
    fn redaction_covers_every_text_bearing_document_structure_field() {
        use crate::types::document_structure::{
            AnnotationKind, DocumentNode, DocumentStructure, GridCell, NodeContent, TableGrid, TextAnnotation,
        };
        use crate::types::metadata::KeyValueAttribute;

        let term = "Zarnak Quorlim";
        let node = |content: NodeContent| DocumentNode {
            id: String::new(),
            content,
            parent: None,
            children: vec![],
            content_layer: Default::default(),
            page: None,
            page_end: None,
            bbox: None,
            annotations: vec![],
            attributes: None,
        };
        let annotation = |start: u32, kind: AnnotationKind| TextAnnotation {
            start,
            end: start + 1,
            kind,
        };
        let mut nodes = vec![
            node(NodeContent::Group {
                label: Some(term.to_string()),
                heading_level: Some(1),
                heading_text: Some(term.to_string()),
            }),
            node(NodeContent::Image {
                description: Some(term.to_string()),
                image_index: None,
                src: Some(term.to_string()),
            }),
            node(NodeContent::Code {
                text: term.to_string(),
                language: Some(term.to_string()),
            }),
            node(NodeContent::Citation {
                key: term.to_string(),
                text: term.to_string(),
            }),
            node(NodeContent::Admonition {
                kind: term.to_string(),
                title: Some(term.to_string()),
            }),
            node(NodeContent::RawBlock {
                format: term.to_string(),
                content: term.to_string(),
            }),
            node(NodeContent::Table {
                grid: TableGrid {
                    rows: 1,
                    cols: 1,
                    cells: vec![GridCell {
                        content: term.to_string(),
                        row: 0,
                        col: 0,
                        row_span: 1,
                        col_span: 1,
                        is_header: false,
                        bbox: None,
                        heading_level: None,
                        style_name: Some(term.to_string()),
                    }],
                },
            }),
            node(NodeContent::MetadataBlock {
                entries: vec![KeyValueAttribute {
                    key: term.to_string(),
                    value: term.to_string(),
                }],
            }),
        ];
        nodes[0].attributes = Some(std::collections::HashMap::from([(
            "list_marker".to_string(),
            term.to_string(),
        )]));
        nodes[0].annotations = vec![
            annotation(
                0,
                AnnotationKind::Link {
                    url: term.to_string(),
                    title: Some(term.to_string()),
                },
            ),
            annotation(
                1,
                AnnotationKind::Color {
                    value: term.to_string(),
                },
            ),
            annotation(
                2,
                AnnotationKind::FontSize {
                    value: term.to_string(),
                },
            ),
            annotation(
                3,
                AnnotationKind::Custom {
                    name: term.to_string(),
                    value: Some(term.to_string()),
                },
            ),
        ];

        let mut doc = ExtractedDocument {
            content: "safe content".to_string(),
            ..Default::default()
        };
        doc.document = Some(DocumentStructure {
            nodes,
            source_format: None,
            relationships: vec![],
            node_types: vec![],
        });
        assert!(
            serde_json::to_string(&doc.document).unwrap().contains(term),
            "control must carry the term in every node surface"
        );

        let config = RedactionConfig {
            custom_terms: vec![crate::core::config::redaction::RedactionTerm::labeled("person", term)],
            ..Default::default()
        };
        redact_with_entities(&mut doc, &config, &[]).expect("redaction must succeed");

        let serialized = serde_json::to_string(&doc.document).unwrap();
        assert!(!serialized.contains("Zarnak"), "{serialized}");
        assert!(!serialized.contains("Quorlim"), "{serialized}");
    }

    #[cfg(all(
        feature = "ner-llm",
        not(target_arch = "wasm32"),
        not(all(target_os = "android", target_arch = "x86_64"))
    ))]
    #[tokio::test]
    async fn llm_usage_of_the_redaction_ner_request_is_recorded_on_the_document() {
        use crate::core::config::ner::{NerBackendKind, NerConfig};
        use crate::llm::usage::test_support::{answering_once, billed_reply};
        let (_server, llm) = answering_once(billed_reply(Some("{\"entities\":[]}"), "stop")).await;
        let mut document = ExtractedDocument {
            content: "Alice works at Acme".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        let config = RedactionConfig {
            ner: Some(NerConfig {
                backend: NerBackendKind::Llm,
                llm: Some(llm),
                ..Default::default()
            }),
            ..Default::default()
        };

        redact(&mut document, &config).await.expect("redaction succeeds");

        let usage = document.llm_usage;
        let billed: Vec<(&str, Option<u64>)> = usage
            .iter()
            .map(|usage| (usage.source.as_str(), usage.total_tokens))
            .collect();
        assert_eq!(billed, [("ner", Some(14))]);
    }

    #[cfg(all(
        feature = "ner-llm",
        not(target_arch = "wasm32"),
        not(all(target_os = "android", target_arch = "x86_64"))
    ))]
    #[tokio::test]
    async fn llm_usage_of_a_failed_redaction_ner_request_is_recorded_on_the_document() {
        use crate::core::config::ner::{NerBackendKind, NerConfig};
        use crate::llm::usage::test_support::{answering_once, billed_reply};
        let (_server, llm) = answering_once(billed_reply(Some("not json"), "stop")).await;
        let mut document = ExtractedDocument {
            content: "Alice works at Acme".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        let config = RedactionConfig {
            ner: Some(NerConfig {
                backend: NerBackendKind::Llm,
                llm: Some(llm),
                ..Default::default()
            }),
            ..Default::default()
        };

        redact(&mut document, &config)
            .await
            .expect_err("the reply is not the requested JSON");

        let usage = document.llm_usage;
        let billed: Vec<(&str, Option<u64>)> = usage
            .iter()
            .map(|usage| (usage.source.as_str(), usage.total_tokens))
            .collect();
        assert_eq!(billed, [("ner", Some(14))]);
    }
}
