//! Lossless intermediate pipeline snapshots stored in S3/MinIO.
//!
//! [`PipelineSnapshot`] wraps [`xberg::types::internal::InternalDocumentSnapshot`]
//! (preserving all `#[serde(skip)]` internal fields), strips raw `ExtractedImage.data`
//! bytes into dedicated S3 objects, and serializes compactly with MessagePack + zstd.

use std::sync::Arc;

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use xberg::types::internal::{InternalDocument, InternalDocumentSnapshot};

use crate::error::{TemporalPipelineError, TemporalResult};
use crate::storage::{BlobStore, keys};

/// Pointer to an embedded image whose raw binary payload was offloaded to S3/MinIO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffloadedImageRef {
    /// Index into `InternalDocument::images`.
    pub index: usize,
    /// Object key in S3/MinIO holding the raw image bytes.
    pub s3_key: String,
    /// Original byte length of the offloaded image.
    pub byte_len: usize,
}

/// Lossless intermediate snapshot passed between Temporal activities via S3/MinIO.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineSnapshot {
    /// Snapshot schema version for forward compatibility.
    pub version: u32,
    /// Whether the document came from the built-in HTML extractor (needed by Djot/redaction).
    pub builtin_html_origin: bool,
    /// Lossless internal document (preserving internal-only fields).
    pub document: InternalDocumentSnapshot,
    /// Offloaded binary image payloads keyed by `InternalDocument::images` index.
    pub offloaded_images: Vec<OffloadedImageRef>,
}

impl PipelineSnapshot {
    /// Current snapshot binary schema version.
    pub const CURRENT_VERSION: u32 = 1;

    /// Build a snapshot from an [`InternalDocument`].
    pub fn from_document(doc: InternalDocument, builtin_html_origin: bool) -> Self {
        Self {
            version: Self::CURRENT_VERSION,
            builtin_html_origin,
            document: InternalDocumentSnapshot::from_document(doc),
            offloaded_images: Vec::new(),
        }
    }

    /// Offload non-empty raw image bytes from `document.document.images` to S3/MinIO so
    /// the snapshot blob stays small and images can be processed independently in parallel.
    pub async fn offload_images(
        &mut self,
        store: &Arc<dyn BlobStore>,
        workflow_id: &str,
        run_id: &str,
    ) -> TemporalResult<Vec<OffloadedImageRef>> {
        let mut refs = Vec::new();
        for (idx, image) in self.document.document.images.iter_mut().enumerate() {
            if image.data.is_empty() {
                continue;
            }
            let raw = std::mem::take(&mut image.data);
            let byte_len = raw.len();
            let key = keys::offloaded_image(workflow_id, run_id, idx);
            let obj_ref = store.put_bytes(&key, raw).await?;
            let entry = OffloadedImageRef {
                index: idx,
                s3_key: obj_ref.key,
                byte_len,
            };
            refs.push(entry);
        }
        self.offloaded_images = refs.clone();
        Ok(refs)
    }

    /// Hydrate previously offloaded image bytes back into `document.document.images`.
    pub async fn hydrate_images(&mut self, store: &Arc<dyn BlobStore>) -> TemporalResult<()> {
        for entry in &self.offloaded_images {
            if let Some(image) = self.document.document.images.get_mut(entry.index)
                && image.data.is_empty()
            {
                let bytes = store.get_bytes(&entry.s3_key).await?;
                image.data = bytes;
            }
        }
        Ok(())
    }

    /// Reconstruct the [`InternalDocument`] and `builtin_html_origin` flag.
    pub fn into_document(self) -> (InternalDocument, bool) {
        (self.document.into_document(), self.builtin_html_origin)
    }

    /// Encode this snapshot as zstd-compressed MessagePack bytes.
    pub fn to_compressed_bytes(&self) -> TemporalResult<Bytes> {
        let encoded = rmp_serde::to_vec_named(self)
            .map_err(|e| TemporalPipelineError::Codec(format!("MessagePack encode failed: {e}")))?;
        let compressed = zstd::encode_all(encoded.as_slice(), 3)
            .map_err(|e| TemporalPipelineError::Codec(format!("zstd compress failed: {e}")))?;
        Ok(Bytes::from(compressed))
    }

    /// Decode a zstd-compressed MessagePack snapshot.
    pub fn from_compressed_bytes(bytes: &[u8]) -> TemporalResult<Self> {
        let decompressed = zstd::decode_all(bytes)
            .map_err(|e| TemporalPipelineError::Codec(format!("zstd decompress failed: {e}")))?;
        let snapshot: Self = rmp_serde::from_slice(&decompressed)
            .map_err(|e| TemporalPipelineError::Codec(format!("MessagePack decode failed: {e}")))?;
        if snapshot.version != Self::CURRENT_VERSION {
            return Err(TemporalPipelineError::Codec(format!(
                "unsupported PipelineSnapshot version {}",
                snapshot.version
            )));
        }
        Ok(snapshot)
    }

    /// Convenience: serialize and store this snapshot in S3/MinIO at `key`.
    pub async fn save_to_store(&self, store: &Arc<dyn BlobStore>, key: &str) -> TemporalResult<String> {
        let bytes = self.to_compressed_bytes()?;
        let obj_ref = store.put_bytes(key, bytes).await?;
        Ok(obj_ref.key)
    }

    /// Convenience: load and deserialize a snapshot from S3/MinIO at `key`.
    pub async fn load_from_store(store: &Arc<dyn BlobStore>, key: &str) -> TemporalResult<Self> {
        let bytes = store.get_bytes(key).await?;
        Self::from_compressed_bytes(&bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::ObjectStoreBlobStore;
    use xberg::types::ExtractedImage;
    use xberg::types::internal::{ElementKind, InternalElement};

    #[tokio::test]
    async fn snapshot_preserves_internal_fields_and_offloads_images() {
        let store: Arc<dyn BlobStore> = Arc::new(ObjectStoreBlobStore::in_memory("xberg-test"));

        let mut doc = InternalDocument::new("pdf");
        doc.mime_type = "application/pdf".to_string();
        doc.elements.push(InternalElement::text(ElementKind::Paragraph, "Hello world", 0));
        doc.uris_dropped = 7;
        doc.ocr_text_pages = vec![1, 3];
        doc.escape_markdown = false;
        doc.include_watermarks = true;
        doc.table_anchors = true;
        doc.page_marker_format = Some("<!-- PAGE {page_num} -->".to_string());
        doc.images.push(ExtractedImage {
            data: Bytes::from_static(b"\x89PNG\r\n\x1a\nfake-image-payload"),
            format: "png".into(),
            image_index: 0,
            page_number: Some(1),
            width: Some(100),
            height: Some(50),
            colorspace: None,
            bits_per_component: None,
            is_mask: false,
            description: None,
            ocr_result: None,
            bounding_box: None,
            source_path: None,
            image_kind: None,
            kind_confidence: None,
            cluster_id: None,
            caption: None,
            qr_codes: None,
            data_base64: None,
        });

        let mut snap = PipelineSnapshot::from_document(doc, true);
        let refs = snap.offload_images(&store, "wf-1", "run-1").await.unwrap();
        assert_eq!(refs.len(), 1);
        assert!(snap.document.document.images[0].data.is_empty());

        let snap_key = keys::stage_snapshot("wf-1", "run-1", "extract");
        snap.save_to_store(&store, &snap_key).await.unwrap();

        let mut loaded = PipelineSnapshot::load_from_store(&store, &snap_key).await.unwrap();
        assert!(loaded.builtin_html_origin);
        assert_eq!(loaded.offloaded_images.len(), 1);
        loaded.hydrate_images(&store).await.unwrap();

        let (restored, builtin_html) = loaded.into_document();
        assert!(builtin_html);
        assert_eq!(restored.uris_dropped, 7);
        assert_eq!(restored.ocr_text_pages, vec![1, 3]);
        assert!(!restored.escape_markdown);
        assert!(restored.include_watermarks);
        assert!(restored.table_anchors);
        assert_eq!(restored.page_marker_format.as_deref(), Some("<!-- PAGE {page_num} -->"));
        assert_eq!(
            restored.images[0].data.as_ref(),
            b"\x89PNG\r\n\x1a\nfake-image-payload"
        );
    }
}
