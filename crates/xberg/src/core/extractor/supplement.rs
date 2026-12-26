//! What a caller knows about a document beyond its payload.

use std::borrow::Cow;

use ahash::AHashMap;

use crate::types::internal::InternalDocument;
use crate::types::{ExtractedUri, FormatMetadata, HtmlMetadata, UriKind};

/// Surfaces held beside the payload, added to the extractor's document before the pipeline runs so
/// that every processing stage covers them.
#[cfg_attr(
    not(feature = "url-ingestion"),
    allow(dead_code, reason = "only URL ingestion supplements a document")
)]
#[derive(Default)]
pub(crate) struct DocumentSupplement {
    /// Links added to the ones the extractor found. One that resolves to a link the extractor
    /// already has, with the same kind, replaces its spelling instead of repeating it. A link
    /// into a page that the extractor has as an anchor is left out.
    pub(crate) uris: Vec<ExtractedUri>,
    /// The address relative links are resolved against.
    pub(crate) base_url: Option<url::Url>,
    /// HTML metadata used when the extractor reports no format metadata.
    pub(crate) html: Option<HtmlMetadata>,
    /// Entries of `metadata.additional`.
    pub(crate) additional: Vec<(&'static str, serde_json::Value)>,
}

/// What a caller of a byte extraction wants done with the extractor's document before the pipeline
/// renders it.
#[derive(Default)]
pub(super) struct DocumentHooks<'a> {
    /// Receives the document as the extractor built it.
    pub(super) keep_document: Option<&'a mut Option<InternalDocument>>,
    /// Added to the document.
    pub(super) supplement: Option<&'a DocumentSupplement>,
}

impl DocumentSupplement {
    pub(super) fn apply(&self, doc: &mut InternalDocument) {
        if doc.metadata.format.is_none()
            && let Some(html) = &self.html
        {
            doc.metadata.format = Some(FormatMetadata::Html(Box::new(html.clone())));
        }
        for (key, value) in &self.additional {
            doc.metadata.additional.insert(Cow::Borrowed(*key), value.clone());
        }
        self.add_uris(doc);
    }

    fn add_uris(&self, doc: &mut InternalDocument) {
        if self.uris.is_empty() {
            return;
        }
        let resolved = |uri: &ExtractedUri| {
            let joined = self.base_url.as_ref().and_then(|base| base.join(&uri.url).ok());
            (joined.map_or_else(|| uri.url.clone(), String::from), uri.kind)
        };
        let mut positions: AHashMap<_, Vec<usize>> = AHashMap::new();
        for (position, uri) in doc.uris.iter().enumerate() {
            positions.entry(resolved(uri)).or_default().push(position);
        }
        for uri in &self.uris {
            let key = resolved(uri);
            // The caller reports an in-page link as an ordinary one with the page's address. ~keep
            if key.1 == UriKind::Hyperlink
                && key.0.contains('#')
                && positions.contains_key(&(key.0.clone(), UriKind::Anchor))
            {
                continue;
            }
            let Some(known) = positions.get(&key) else {
                positions.insert(key, vec![doc.uris.len()]);
                doc.push_uri(uri.clone());
                continue;
            };
            // The caller's address is the resolved one, which following a link needs. ~keep
            for &position in known {
                if let Some(existing) = doc.uris.get_mut(position) {
                    existing.url.clone_from(&uri.url);
                    if existing.label.is_none() {
                        existing.label.clone_from(&uri.label);
                    }
                }
            }
        }
    }
}
