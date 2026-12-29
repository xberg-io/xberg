//! Bounded OLE1 native data from live RTF embedded objects.

use std::io::Cursor;
use std::iter::Peekable;
use std::str::Chars;

use crate::core::config::ExtractionConfig;
use crate::core::diagnostics::push_warning;
use crate::extractors::security::{SecurityBudget, charge_child_output, is_cancelled};
use crate::types::{ArchiveEntry, ProcessingWarning, internal::InternalDocument};

pub(super) struct Object {
    path: String,
    bytes: Vec<u8>,
    mime: String,
}

struct Group {
    depth: i32,
    embedded: bool,
    unsupported: bool,
    data_seen: bool,
    data: Option<Vec<u8>>,
}

/// Observe only objects in the ordinary text parser's live groups.
pub(super) struct Observer {
    child_config: ExtractionConfig,
    budget: SecurityBudget,
    max_depth: usize,
    max_objects: usize,
    max_bytes: usize,
    visited: usize,
    active: Option<Group>,
    objects: Vec<Object>,
    warnings: Vec<ProcessingWarning>,
    error: Option<crate::XbergError>,
}

impl Observer {
    pub(super) fn new(parent: &ExtractionConfig, child: &ExtractionConfig) -> Option<Self> {
        if parent.max_archive_depth == 0 {
            return None;
        }
        let limits = parent.security_limits.clone().unwrap_or_default();
        let max_bytes = parent
            .max_embedded_file_bytes
            .unwrap_or(u64::MAX)
            .min(limits.max_content_size as u64) as usize;
        Some(Self {
            child_config: child.clone(),
            budget: SecurityBudget::from_config(parent),
            max_depth: limits.max_nesting_depth,
            max_objects: limits.max_files_in_archive,
            max_bytes,
            visited: 0,
            active: None,
            objects: Vec::new(),
            warnings: Vec::new(),
            error: None,
        })
    }

    pub(super) fn destination(&mut self, word: &str, depth: i32, ignorable: bool) {
        if word == "object" && !ignorable && self.active.is_none() && (1..=self.max_depth).contains(&(depth as usize)) {
            self.active = Some(Group {
                depth,
                embedded: false,
                unsupported: false,
                data_seen: false,
                data: None,
            });
        }
    }

    pub(super) fn control(
        &mut self,
        word: &str,
        depth: i32,
        live: bool,
        ignorable_destination: bool,
        chars: &Peekable<Chars<'_>>,
    ) {
        let Some(group) = &mut self.active else {
            return;
        };
        if depth == group.depth {
            match word {
                "objemb" => group.embedded = true,
                "objlink" | "objautlink" | "objsub" | "objpub" | "objicemb" | "objhtml" | "objocx" | "objattph" => {
                    group.unsupported = true;
                    group.data = None;
                }
                _ => {}
            }
        }
        if word != "objdata" || !ignorable_destination || depth != group.depth + 1 {
            return;
        }
        if group.data_seen {
            group.unsupported = true;
            group.data = None;
            return;
        }
        group.data_seen = true;
        if !live || !group.embedded || group.unsupported || self.error.is_some() {
            return;
        }
        if self.visited == self.max_objects {
            push_warning(
                &mut self.warnings,
                super::RTF_WARNING_SOURCE,
                format!(
                    "Skipped additional RTF embedded objects after the limit of {}",
                    self.max_objects
                ),
            );
            return;
        }
        self.visited += 1;
        let remaining = self
            .child_config
            .runtime
            .archive_budget
            .as_ref()
            .map_or(0, |budget| budget.remaining_decompressed());
        match decode_hex_body(chars.clone(), self.max_bytes.min(remaining), &mut self.budget) {
            Ok(data) => group.data = data,
            Err(error @ crate::XbergError::Cancelled) => self.error = Some(error),
            Err(error) => push_warning(&mut self.warnings, super::RTF_WARNING_SOURCE, error.to_string()),
        }
    }

    pub(super) fn close(&mut self, depth: i32, live: bool) {
        if !self.active.as_ref().is_some_and(|group| group.depth == depth) {
            return;
        }
        let Some(group) = self.active.take() else {
            return;
        };
        if !live || group.unsupported || self.error.is_some() {
            return;
        }
        if is_cancelled(&self.child_config) {
            self.error = Some(crate::XbergError::Cancelled);
            return;
        }
        let Some(native) = group.data.as_deref().and_then(ole1_native_data) else {
            return;
        };
        let Ok(mut compound) = cfb::CompoundFile::open(Cursor::new(native)) else {
            return;
        };
        if !compound.is_stream("Package") {
            return;
        }
        let Some(shared) = &self.child_config.runtime.archive_budget else {
            return;
        };
        if let Err(error) = shared.charge_decompressed(native.len()) {
            push_warning(&mut self.warnings, super::RTF_WARNING_SOURCE, error.to_string());
            return;
        }
        if let Some((bytes, mime)) =
            crate::extraction::ole::read_ole_package(&mut compound, native.len(), &self.child_config)
        {
            self.objects.push(Object {
                path: format!("embedded-object-{}", self.visited),
                bytes,
                mime,
            });
        }
    }

    pub(super) fn finish(self) -> crate::Result<(Vec<Object>, Vec<ProcessingWarning>)> {
        match self.error {
            Some(error) => Err(error),
            None => Ok((self.objects, self.warnings)),
        }
    }
}

fn decode_hex_body(
    chars: impl Iterator<Item = char>,
    max_bytes: usize,
    budget: &mut SecurityBudget,
) -> crate::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    let mut first = None;
    for ch in chars {
        budget.step()?;
        match ch {
            '}' if first.is_none() && !bytes.is_empty() => return Ok(Some(bytes)),
            ch if ch.is_ascii_whitespace() => continue,
            ch if ch.is_ascii_hexdigit() => {
                let digit = ch.to_digit(16).expect("ASCII hexadecimal digit") as u8;
                if let Some(high) = first.take() {
                    if bytes.len() == max_bytes {
                        return Err(crate::extractors::security::SecurityError::ContentTooLarge {
                            size: bytes.len().saturating_add(1),
                            max: max_bytes,
                        }
                        .into());
                    }
                    budget.account_text(1)?;
                    bytes.push(high << 4 | digit);
                } else {
                    first = Some(digit);
                }
            }
            _ => return Ok(None),
        }
    }
    Ok(None)
}

/// MS-OLEDS EmbeddedObject: only the bounded native data, without the presentation.
fn ole1_native_data(mut data: &[u8]) -> Option<&[u8]> {
    fn take<'a>(data: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
        let (prefix, rest) = data.split_at_checked(len)?;
        *data = rest;
        Some(prefix)
    }
    fn word(data: &mut &[u8]) -> Option<u32> {
        Some(u32::from_le_bytes(take(data, 4)?.try_into().ok()?))
    }

    word(&mut data)?; // OLEVersion is ignored on receipt.
    if word(&mut data)? != 2 {
        return None;
    }
    for field in 0..3 {
        let length = usize::try_from(word(&mut data)?).ok()?;
        let string = take(&mut data, length)?;
        match string.split_last() {
            Some((&0, text)) if (field != 0 || !text.is_empty()) && !text.contains(&0) => {}
            None if field != 0 => {}
            _ => return None,
        }
    }
    let length = usize::try_from(word(&mut data)?).ok()?;
    take(&mut data, length)
}

pub(super) async fn finish(
    mut doc: InternalDocument,
    objects: Vec<Object>,
    child_config: &ExtractionConfig,
) -> crate::Result<InternalDocument> {
    let mut children = Vec::new();
    for Object { path, bytes, mime } in objects {
        if is_cancelled(child_config) {
            return Err(crate::XbergError::Cancelled);
        }
        match crate::core::extractor::extract_bytes(&bytes, &mime, child_config).await {
            Err(crate::XbergError::Cancelled) => return Err(crate::XbergError::Cancelled),
            Err(error) => push_warning(
                &mut doc.processing_warnings,
                super::RTF_WARNING_SOURCE,
                format!("Failed to extract embedded '{path}': {error}"),
            ),
            Ok(result) => {
                if let Err(error) = charge_child_output(child_config, result.content.len()) {
                    push_warning(
                        &mut doc.processing_warnings,
                        super::RTF_WARNING_SOURCE,
                        format!("Skipped '{path}' and remaining objects: {error}"),
                    );
                    break;
                }
                children.push(ArchiveEntry {
                    path,
                    mime_type: mime,
                    result: Box::new(result),
                });
            }
        }
    }
    if !children.is_empty() {
        doc.children = Some(children);
    }
    Ok(doc)
}

#[cfg(all(test, feature = "tokio-runtime"))]
mod tests {
    use super::*;
    use crate::plugins::InternalDocumentExtractor;
    use std::io::Write;

    fn synthetic_object_data() -> String {
        let mut compound = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        compound
            .create_stream("Package")
            .unwrap()
            .write_all(b"Synthetic RTF child text.")
            .unwrap();
        let wrapper = compound.into_inner().into_inner();

        // The native-data prefix is sufficient for the supported subset. The
        // visible RTF result group supplies this synthetic object's preview.
        let mut native = Vec::new();
        for word in [0x501u32, 2, 8] {
            native.extend_from_slice(&word.to_le_bytes());
        }
        native.extend_from_slice(b"Package\0");
        for word in [0, 0, u32::try_from(wrapper.len()).unwrap()] {
            native.extend_from_slice(&word.to_le_bytes());
        }
        native.extend_from_slice(&wrapper);
        let hex = hex::encode(native);
        format!(r"{{\*\objdata {hex}}}")
    }

    #[tokio::test]
    async fn rtf_extracts_only_a_live_embedded_package_and_keeps_its_preview() {
        let data = synthetic_object_data();
        let mut rtf = String::from(r"{\rtf1 Before ");
        rtf.push_str(&format!(r"{{\object\objemb {data}{{\result Preview}}}}"));
        rtf.push_str(&format!(r"{{\object\objlink {data}}}"));
        rtf.push_str(&format!(r"{{\header {{\object\objemb {data}}}}}"));
        rtf.push_str(&format!(r"{{\v {{\object\objemb {data}}}}}"));
        rtf.push_str(&format!(r"{{\*\ignored {{\object\objemb {data}}}}}"));
        rtf.push_str(r" \{\\object\\objemb\} After}");

        let extractor = super::super::RtfExtractor::new();
        let mut baseline = None;
        for (depth, cap, expected) in [(0, None, 0), (1, None, 1), (1, Some(1), 0)] {
            let config = ExtractionConfig {
                max_archive_depth: depth,
                max_embedded_file_bytes: cap,
                content_filter: Some(crate::core::config::ContentFilterConfig {
                    include_hidden_text: false,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let doc = extractor
                .extract_content(rtf.as_bytes(), "application/rtf", &config)
                .await
                .expect("extract RTF");
            let children = doc.children.as_deref().unwrap_or_default();
            assert_eq!(children.len(), expected);
            if let Some(child) = children.first() {
                assert!(child.result.content.contains("Synthetic RTF child text."));
            }
            let text = doc
                .elements
                .iter()
                .map(|element| element.text.as_str())
                .collect::<String>();
            assert!(text.contains("Before") && text.contains("Preview") && text.contains("After"));
            assert_eq!(baseline.get_or_insert_with(|| text.clone()).as_str(), text.as_str());
        }
    }

    #[tokio::test]
    async fn rtf_warns_once_when_the_object_limit_skips_multiple_children() {
        let data = synthetic_object_data();
        let object = format!(r"{{\object\objemb {data}}}");
        let rtf = format!(r"{{\rtf1 Before {object}{object}{object} After}}");
        let config = ExtractionConfig {
            max_archive_depth: 1,
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_files_in_archive: 1,
                ..Default::default()
            }),
            ..Default::default()
        };
        let doc = super::super::RtfExtractor::new()
            .extract_content(rtf.as_bytes(), "application/rtf", &config)
            .await
            .expect("extract RTF with partial children");
        assert_eq!(doc.children.as_deref().unwrap_or_default().len(), 1);
        assert_eq!(
            doc.processing_warnings
                .iter()
                .filter(|warning| warning.message.contains("Skipped additional RTF embedded objects"))
                .count(),
            1
        );
    }
}
