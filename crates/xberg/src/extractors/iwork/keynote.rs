//! Apple Keynote (.key) extractor.

use super::{numbers::keynote_storage_lines, read_varint};
use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extractors::iwork::{
    IwaExpansionBudget, IworkArchive, dedup_text, embedded, extract_metadata_from_zip, extract_text_from_proto,
    open_iwork_zip, push_member_parse_warning, read_iwa_file, validate_iwork_zip,
};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{SecurityBudget, SecurityLimits};
use crate::types::ProcessingWarning;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use async_trait::async_trait;
use std::cmp::Ordering;

/// Apple Keynote presentation extractor.
///
/// Supports `.key` files (modern iWork format, 2013+).
///
/// Extracts slide text and speaker notes from the IWA container:
/// ZIP → Snappy → protobuf text fields.
#[cfg_attr(alef, alef(skip))]
pub struct KeynoteExtractor;

impl KeynoteExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for KeynoteExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for KeynoteExtractor {
    fn name(&self) -> &str {
        "iwork-keynote-extractor"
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

/// Parsed Keynote data: per-slide text and metadata.
struct KeynoteData {
    /// Text extracted from individual slide IWA files, ordered by the numbers in their names.
    slide_texts: Vec<Vec<String>>,
    /// Additional text from non-slide IWA files (notes, master slides, etc.).
    other_texts: Vec<String>,
    /// Metadata extracted from the ZIP archive.
    metadata: crate::types::metadata::Metadata,
    /// Warnings for IWA members that failed to parse (#106).
    warnings: Vec<ProcessingWarning>,
}

/// Parse a Keynote ZIP and extract all text from IWA files.
///
/// Keynote stores its content across many IWA files:
/// - `Index/Presentation.iwa` — master slide structure and layout
/// - `Index/Slide-*.iwa` / `Index/Slide_*.iwa` — individual slide content and speaker notes
/// - `Index/MasterSlide-*.iwa` / `Index/MasterSlide_*.iwa` — master slide text
///
/// We separate slide-specific IWA files from other files to produce
/// per-slide structured output. Slides are ordered by the numbers in their file
/// names; the order shown by Keynote is recorded in `Index/Presentation.iwa`,
/// which is not decoded.
/// Reject a Keynote deck whose slide count exceeds `max_pages` before any
/// per-slide work (IWA read, Snappy decompression, protobuf text extraction in
/// the loop below) begins (#1451).
///
/// Slide count is exact by the time this runs: `slide_paths` comes from
/// filtering `iwa_paths`, a ZIP entry-name listing already produced by
/// `collect_iwa_paths` before any member is read or decompressed.
fn enforce_slide_limit(slide_count: usize, max_pages: Option<usize>) -> Result<()> {
    Ok(crate::security::enforce_page_count(slide_count, max_pages)?)
}

/// Order two member paths so that digit runs compare as numbers (`Slide-2` before
/// `Slide-10`). Paths that differ only in leading zeros fall back to byte order.
pub(super) fn natural_path_order(a: &str, b: &str) -> Ordering {
    fn split_digits(s: &str) -> (&str, &str) {
        s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()))
    }

    let (mut left, mut right) = (a, b);
    while let (Some(x), Some(y)) = (left.chars().next(), right.chars().next()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (left_run, left_rest) = split_digits(left);
            let (right_run, right_rest) = split_digits(right);
            let left_value = left_run.trim_start_matches('0');
            let right_value = right_run.trim_start_matches('0');
            // Comparing length, then digits, orders numbers of any size without parsing them.
            let order = (left_value.len(), left_value).cmp(&(right_value.len(), right_value));
            if order != Ordering::Equal {
                return order;
            }
            (left, right) = (left_rest, right_rest);
        } else if x != y {
            return x.cmp(&y);
        } else {
            (left, right) = (&left[x.len_utf8()..], &right[y.len_utf8()..]);
        }
    }
    left.len().cmp(&right.len()).then_with(|| a.cmp(b))
}

/// Old fixtures can contain one bare protobuf text field instead of an IWA archive.
fn is_bare_text_member(data: &[u8]) -> bool {
    let Some((tag, tag_len)) = read_varint(data, 0) else {
        return false;
    };
    if tag & 7 != 2 || !(1..(1 << 29)).contains(&(tag >> 3)) {
        return false;
    }
    let Some((text_len, prefix_len)) = read_varint(data, tag_len) else {
        return false;
    };
    let Some(text) = data.get(tag_len + prefix_len..) else {
        return false;
    };
    usize::try_from(text_len).ok() == Some(text.len())
        && std::str::from_utf8(text).is_ok_and(|text| {
            text.chars()
                .all(|character| !character.is_control() || matches!(character, '\t' | '\n' | '\r'))
        })
}

fn read_member_texts(
    archive: &mut IworkArchive<'_>,
    path: &str,
    budget: &mut SecurityBudget,
    expansion: &mut IwaExpansionBudget,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<Vec<String>> {
    use crate::error::XbergError;

    let read = read_iwa_file(archive, path, expansion).and_then(|decompressed| {
        match keynote_storage_lines(&decompressed, budget) {
            Ok(texts) => Ok(texts),
            Err(error @ (XbergError::Security { .. } | XbergError::Cancelled)) => Err(error),
            Err(_) if is_bare_text_member(&decompressed) => {
                extract_text_from_proto(&decompressed, budget).map(dedup_text)
            }
            Err(error) => Err(error),
        }
    });
    match read {
        Ok(texts) => Ok(texts),
        Err(error @ (XbergError::Security { .. } | XbergError::Cancelled)) => Err(error),
        Err(error) => {
            tracing::debug!(member = path, %error, "Skipping unreadable Keynote IWA file");
            push_member_parse_warning(warnings, path, &error);
            Ok(Vec::new())
        }
    }
}

/// Read each slide IWA in `slide_paths` order, preserving typed paragraph occurrences.
/// A slide with no text, or one that could not be read, keeps an empty entry so
/// later slides keep their number.
fn collect_slide_texts(
    archive: &mut IworkArchive<'_>,
    slide_paths: &[&String],
    budget: &mut SecurityBudget,
    expansion: &mut IwaExpansionBudget,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<Vec<Vec<String>>> {
    let mut slide_texts: Vec<Vec<String>> = Vec::new();

    for path in slide_paths {
        slide_texts.push(read_member_texts(archive, path, budget, expansion, warnings)?);
    }

    Ok(slide_texts)
}

fn parse_keynote(
    content: &[u8],
    limits: &SecurityLimits,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<KeynoteData> {
    validate_iwork_zip(content, limits)?;
    let mut budget = SecurityBudget::for_iwork(limits).with_cancel(cancel);
    let mut expansion = IwaExpansionBudget::from_limits(limits);
    let iwa_paths = super::collect_iwa_paths(content)?;
    let metadata = extract_metadata_from_zip(content, limits)?;

    let mut slide_paths: Vec<&String> = iwa_paths
        .iter()
        .filter(|p| {
            let filename = p.rsplit('/').next().unwrap_or(p);
            filename.starts_with("Slide") && !filename.starts_with("MasterSlide")
        })
        .collect();

    slide_paths.sort_by(|a, b| natural_path_order(a, b));
    enforce_slide_limit(slide_paths.len(), limits.max_pages)?;

    let other_paths: Vec<&String> = iwa_paths
        .iter()
        .filter(|p| {
            let filename = p.rsplit('/').next().unwrap_or(p);
            !filename.starts_with("Slide") || filename.starts_with("MasterSlide")
        })
        .collect();

    let mut warnings: Vec<ProcessingWarning> = Vec::new();
    let mut archive = open_iwork_zip(content, limits)?;
    let slide_texts = collect_slide_texts(&mut archive, &slide_paths, &mut budget, &mut expansion, &mut warnings)?;

    // Text already shown on a slide is only worth repeating in "Additional
    // Content" if it says something new; text unique to a slide's own repeats
    // was already preserved above.
    let mut seen_in_slides: std::collections::HashSet<String> = slide_texts.iter().flatten().cloned().collect();

    let mut other_raw: Vec<String> = Vec::new();
    for path in &other_paths {
        other_raw.extend(read_member_texts(
            &mut archive,
            path,
            &mut budget,
            &mut expansion,
            &mut warnings,
        )?);
    }

    let other_texts: Vec<String> = dedup_text(other_raw)
        .into_iter()
        .filter(|t| seen_in_slides.insert(t.clone()))
        .collect();

    Ok(KeynoteData {
        slide_texts,
        other_texts,
        metadata,
        warnings,
    })
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for KeynoteExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let data = {
            #[cfg(feature = "tokio-runtime")]
            if crate::core::batch_mode::is_batch_mode() {
                if config
                    .runtime
                    .cancel_token
                    .as_ref()
                    .map(|t| t.is_cancelled())
                    .unwrap_or(false)
                {
                    return Err(crate::error::XbergError::Cancelled);
                }
                let content_owned = content.to_vec();
                let cancel = config.runtime.cancel_token.clone();
                let limits = config.security_limits.clone().unwrap_or_default();
                let span = tracing::Span::current();
                tokio::task::spawn_blocking(move || {
                    let _guard = span.entered();
                    parse_keynote(&content_owned, &limits, cancel.as_ref())
                })
                .await
                .map_err(crate::core::runtime::join_error)??
            } else {
                let limits = config.security_limits.clone().unwrap_or_default();
                parse_keynote(content, &limits, config.runtime.cancel_token.as_ref())?
            }

            #[cfg(not(feature = "tokio-runtime"))]
            {
                if config
                    .runtime
                    .cancel_token
                    .as_ref()
                    .map(|t| t.is_cancelled())
                    .unwrap_or(false)
                {
                    return Err(crate::error::XbergError::Cancelled);
                }
                let limits = config.security_limits.clone().unwrap_or_default();
                parse_keynote(content, &limits, config.runtime.cancel_token.as_ref())?
            }
        };

        let mut doc = build_keynote_internal_document(&data);
        doc.mime_type = mime_type.to_string();
        for warning in data.warnings {
            crate::core::diagnostics::push_warning_deduped(&mut doc.processing_warnings, warning);
        }
        embedded::attach_children(&mut doc, content, embedded::IworkApp::Keynote, config).await?;
        Ok(doc)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/x-iwork-keynote-sffkey"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

/// Build an `InternalDocument` from parsed Keynote data.
///
/// Creates a slide element for each detected slide group, using the first text
/// line as the slide title. Additional lines become paragraphs.
/// Metadata from the ZIP archive is applied to the document.
fn build_keynote_internal_document(data: &KeynoteData) -> InternalDocument {
    let mut builder = InternalDocumentBuilder::new("keynote");

    if data.metadata.title.is_some() || data.metadata.authors.is_some() {
        builder.set_metadata(data.metadata.clone());
    }

    for (index, slide_lines) in data.slide_texts.iter().enumerate() {
        let title = slide_lines.first().map(|line| line.trim());
        builder.push_slide((index + 1) as u32, title, None);

        for line in slide_lines.iter().skip(1) {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                builder.push_paragraph(trimmed, vec![], None, None);
            }
        }
    }

    if !data.other_texts.is_empty() {
        let has_slides = data.slide_texts.iter().any(|lines| !lines.is_empty());
        if has_slides {
            builder.push_heading(2, "Additional Content", None, None);
        }
        for text in &data.other_texts {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                builder.push_paragraph(trimmed, vec![], None, None);
            }
        }
    }

    builder.build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::internal::ElementKind;

    #[test]
    fn test_keynote_extractor_plugin_interface() {
        let extractor = KeynoteExtractor::new();
        assert_eq!(extractor.name(), "iwork-keynote-extractor");
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    #[test]
    fn test_keynote_extractor_supported_mime_types() {
        let extractor = KeynoteExtractor::new();
        let types = extractor.supported_mime_types();
        assert!(types.contains(&"application/x-iwork-keynote-sffkey"));
    }

    #[test]
    fn keeps_interleaved_storage_and_comment_messages_in_archive_order() {
        fn append_archive(member: &mut Vec<u8>, id: u8, messages: &[(u32, u8, &str)]) {
            let mut header = vec![8, id];
            let mut payloads = Vec::new();
            for &(kind, text_field, text) in messages {
                let payload = [vec![(text_field << 3) | 2, text.len() as u8], text.as_bytes().to_vec()].concat();
                let info = [
                    8,
                    ((kind & 0x7f) as u8) | 0x80,
                    (kind >> 7) as u8,
                    24,
                    payload.len() as u8,
                ];
                header.extend([18, info.len() as u8]);
                header.extend(info);
                payloads.extend(payload);
            }
            member.push(header.len() as u8);
            member.extend(header);
            member.extend(payloads);
        }

        let mut member = Vec::new();
        append_archive(&mut member, 91, &[(2001, 3, "Upper title"), (3056, 1, "Early comment")]);
        append_archive(&mut member, 3, &[(2001, 3, "Later body")]);
        append_archive(&mut member, 7, &[(2001, 3, "Later body")]);
        let mut frame = vec![1, member.len() as u8, 0, 0];
        frame.extend(member);
        let archive = keynote_zip(&[("Index/Slide-1.iwa", &frame)]);
        let data = parse_keynote(&archive, &SecurityLimits::default(), None).unwrap();

        assert_eq!(
            data.slide_texts,
            [vec![
                "Upper title".to_string(),
                "Early comment".to_string(),
                "Later body".to_string(),
                "Later body".to_string(),
            ]],
            "Keynote text and comments follow archive order, including repeated paragraphs"
        );
        assert!(data.warnings.is_empty());
    }

    /// Build an uncompressed (chunk type 0x01) IWA byte stream wrapping a
    /// single length-delimited protobuf text field.
    fn iwa_text_frame(text: &str) -> Vec<u8> {
        let mut payload = vec![0x1A, text.len() as u8];
        payload.extend_from_slice(text.as_bytes());
        let mut frame = vec![1, 0, 0, 0];
        let length = payload.len();
        frame[1] = (length & 0xff) as u8;
        frame[2] = ((length >> 8) & 0xff) as u8;
        frame[3] = ((length >> 16) & 0xff) as u8;
        frame.extend_from_slice(&payload);
        frame
    }

    fn keynote_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;

        let mut buf = Vec::new();
        {
            let cursor = std::io::Cursor::new(&mut buf);
            let mut zip = zip::ZipWriter::new(cursor);
            let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
            for (name, data) in entries {
                zip.start_file(*name, options).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap();
        }
        buf
    }

    /// Regression for #101: the same repeated text ("Confidential") on two
    /// different slides must appear on *both* slides, not just the first.
    #[test]
    fn should_keep_text_repeated_across_different_slides() {
        let slide1 = iwa_text_frame("Confidential");
        let slide2 = iwa_text_frame("Confidential");
        let archive = keynote_zip(&[("Index/Slide-1.iwa", &slide1), ("Index/Slide-2.iwa", &slide2)]);

        let data = parse_keynote(&archive, &SecurityLimits::default(), None).unwrap();

        assert_eq!(
            data.slide_texts.len(),
            2,
            "both slides must be kept: {:?}",
            data.slide_texts
        );
        assert_eq!(data.slide_texts[0], vec!["Confidential".to_string()]);
        assert_eq!(
            data.slide_texts[1],
            vec!["Confidential".to_string()],
            "repeated content on the second slide must not be dropped"
        );
    }

    /// Regression for #106: a member that fails to decompress must surface a
    /// named `ProcessingWarning`, not vanish silently.
    #[test]
    fn should_warn_when_an_iwa_member_fails_to_parse() {
        let good_slide = iwa_text_frame("Body");
        // Malformed IWA framing: a chunk type byte with no length/payload.
        let broken_slide: Vec<u8> = vec![1, 0, 0];
        let archive = keynote_zip(&[("Index/Slide-1.iwa", &good_slide), ("Index/Slide-2.iwa", &broken_slide)]);

        let data = parse_keynote(&archive, &SecurityLimits::default(), None).unwrap();

        assert_eq!(data.slide_texts, vec![vec!["Body".to_string()], Vec::new()]);
        assert_eq!(data.warnings.len(), 1, "the broken member must be named in a warning");
        assert_eq!(data.warnings[0].source, "iwork");
        assert!(
            data.warnings[0].message.contains("Index/Slide-2.iwa"),
            "warning must name the failed member: {}",
            data.warnings[0].message
        );
    }

    #[test]
    fn should_preserve_slide_element_semantics() {
        let data = KeynoteData {
            slide_texts: vec![vec!["Title".to_string(), "Body".to_string()]],
            other_texts: Vec::new(),
            metadata: crate::types::metadata::Metadata::default(),
            warnings: Vec::new(),
        };

        let document = build_keynote_internal_document(&data);

        assert_eq!(document.elements[0].kind, ElementKind::Slide { number: 1 });
        assert_eq!(document.elements[0].text, "Title");
        assert_eq!(document.elements[1].kind, ElementKind::Paragraph);
        assert_eq!(document.elements[1].text, "Body");
    }

    #[test]
    fn should_keep_slide_numbers_after_a_slide_without_text() {
        let first = iwa_text_frame("First");
        let third = iwa_text_frame("Third");
        let archive = keynote_zip(&[
            ("Index/Slide-1.iwa", &first),
            ("Index/Slide-2.iwa", &[]),
            ("Index/Slide-3.iwa", &third),
        ]);

        let data = parse_keynote(&archive, &SecurityLimits::default(), None).unwrap();
        let document = build_keynote_internal_document(&data);

        let slides: Vec<(ElementKind, &str)> = document
            .elements
            .iter()
            .map(|element| (element.kind, element.text.as_str()))
            .collect();
        assert_eq!(
            slides,
            [
                (ElementKind::Slide { number: 1 }, "First"),
                (ElementKind::Slide { number: 2 }, ""),
                (ElementKind::Slide { number: 3 }, "Third"),
            ]
        );
    }

    fn three_slide_keynote_zip() -> Vec<u8> {
        let slide1 = iwa_text_frame("Slide 1");
        let slide2 = iwa_text_frame("Slide 2");
        let slide3 = iwa_text_frame("Slide 3");
        keynote_zip(&[
            ("Index/Slide-1.iwa", &slide1),
            ("Index/Slide-2.iwa", &slide2),
            ("Index/Slide-3.iwa", &slide3),
        ])
    }

    /// #1451: `max_pages` must reject a deck once its slide count is known, before
    /// any per-slide work (IWA read, Snappy decompression, protobuf parsing)
    /// begins. Against unfixed code `enforce_slide_limit` does not exist and
    /// nothing checks `limits.max_pages`, so this fails to compile; once wired up
    /// but not enforced, `parse_keynote` would return `Ok` with 3 slides instead
    /// of the expected `SecurityError::TooManyPages`.
    #[test]
    fn should_reject_keynote_deck_exceeding_max_pages() {
        let archive = three_slide_keynote_zip();
        let limits = SecurityLimits {
            max_pages: Some(2),
            ..Default::default()
        };

        // `expect_err` would need `KeynoteData: Debug`, which it does not implement, so
        // destructure instead of unwrapping.
        let Err(error) = parse_keynote(&archive, &limits, None) else {
            panic!("a deck with more slides than max_pages must be rejected");
        };
        let message = error.to_string();
        assert!(
            message.contains("too many pages") || message.contains("max_pages"),
            "error must name the limit that was hit: {message}"
        );
    }

    /// A deck exactly at the configured `max_pages` ceiling must parse in full --
    /// the off-by-one boundary case #1451 asked to get right.
    #[test]
    fn should_accept_keynote_deck_at_max_pages_boundary() {
        let archive = three_slide_keynote_zip();
        let limits = SecurityLimits {
            max_pages: Some(3),
            ..Default::default()
        };

        let data = parse_keynote(&archive, &limits, None).expect("a deck exactly at max_pages must not be rejected");
        assert_eq!(data.slide_texts.len(), 3, "all three slides must be parsed");
    }

    /// The default `SecurityLimits` (`max_pages: None`) must never reject a
    /// multi-slide deck: a real ceiling here is opt-in.
    #[test]
    fn should_accept_keynote_deck_under_default_max_pages() {
        let archive = three_slide_keynote_zip();
        let result = parse_keynote(&archive, &SecurityLimits::default(), None);
        assert!(
            result.is_ok(),
            "default security limits must not reject a normal multi-slide deck: {:?}",
            result.err()
        );
    }

    #[test]
    fn should_order_slide_paths_by_their_numbers() {
        let mut paths = vec![
            "Index/Slide-10.iwa",
            "Index/Slide-2-10.iwa",
            "Index/Slide-2.iwa",
            "Index/Slide.iwa",
            "Index/Slide-2-9.iwa",
            "Index/Slide-99999999999999999999999.iwa",
            "Index/Slide-02.iwa",
        ];
        paths.sort_by(|a, b| natural_path_order(a, b));

        assert_eq!(
            paths,
            vec![
                "Index/Slide-2-9.iwa",
                "Index/Slide-2-10.iwa",
                "Index/Slide-02.iwa",
                "Index/Slide-2.iwa",
                "Index/Slide-10.iwa",
                "Index/Slide-99999999999999999999999.iwa",
                "Index/Slide.iwa",
            ]
        );
    }

    #[test]
    fn should_extract_the_second_slide_before_the_tenth() {
        let second = iwa_text_frame("Second");
        let tenth = iwa_text_frame("Tenth");
        let archive = keynote_zip(&[("Index/Slide-10.iwa", &tenth), ("Index/Slide-2.iwa", &second)]);

        let data = parse_keynote(&archive, &SecurityLimits::default(), None).unwrap();

        assert_eq!(
            data.slide_texts,
            vec![vec!["Second".to_string()], vec!["Tenth".to_string()]]
        );
    }
}
