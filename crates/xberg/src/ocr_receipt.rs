//! Native OCR read provenance and the corresponding public metadata keys.
//!
//! The receipt records raster geometry, page segmentation mode and retained words. Legacy backends
//! supply their observations through `Metadata::additional`. Ungated for the same reason as
//! [`crate::ocr_metadata_keys`]. ~keep

// Reduced feature sets use only some of these accessors. ~keep
#![allow(dead_code)]

use serde_json::Value;

use crate::ocr_metadata_keys::{OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY};
use crate::types::metadata_keys::{PSM, WORD_COUNT};
use crate::types::{ExtractedDocument, Metadata};

/// The backend's turn relative to its input, in the frame that owns the current geometry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum OcrBackendRotation {
    #[default]
    Unturned,
    Clockwise90,
    HalfTurn,
    Clockwise270,
    Undone,
    /// The geometry could not be placed and has been dropped.
    Unmapped,
    /// An older cache entry did not record rotation in the receipt.
    Unrecorded,
}

impl OcrBackendRotation {
    fn missing_from_cache() -> Self {
        Self::Unrecorded
    }

    pub(crate) fn from_applied_degrees(degrees: u32) -> Self {
        match degrees {
            90 => Self::Clockwise90,
            180 => Self::HalfTurn,
            270 => Self::Clockwise270,
            _ => Self::Unturned,
        }
    }

    pub(crate) fn correction_degrees(self) -> Option<u16> {
        match self {
            Self::Unturned | Self::Unmapped | Self::Unrecorded => None,
            Self::Clockwise90 => Some(90),
            Self::HalfTurn => Some(180),
            Self::Clockwise270 => Some(270),
            Self::Undone => Some(0),
        }
    }
}

/// Retained word evidence from the selected backend read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum RetainedWordCount {
    /// A legacy receipt or a producer that supplies this information through metadata.
    #[default]
    Unrecorded,
    /// A native producer recorded the count, or recorded that it could not measure one.
    Recorded(Option<u32>),
}

/// The typed receipt of one read. A field is `None` when the backend left the value out or wrote
/// one of another type or range.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct OcrReadReceipt {
    /// Width and height, both present as integers that fit `u32`. Zero is kept: whether an empty
    /// raster is usable is the reader's rule.
    pub(crate) processed_size: Option<(u32, u32)>,
    /// The page segmentation mode, which backends publish as a string.
    pub(crate) psm: Option<i32>,
    #[serde(default = "OcrBackendRotation::missing_from_cache")]
    pub(crate) backend_rotation: OcrBackendRotation,
    #[serde(default)]
    pub(crate) retained_word_count: RetainedWordCount,
    /// The engine binarized a flat digital picture and lost its pale text, so a second read without
    /// binarization can add words.
    #[serde(default)]
    pub(crate) pale_strokes_lost: bool,
}

impl OcrReadReceipt {
    pub(crate) fn from_metadata(metadata: &Metadata) -> Self {
        let (width, height) = processed_sides(metadata);
        Self {
            processed_size: width.zip(height),
            psm: psm_text(metadata).and_then(|psm| psm.parse().ok()),
            ..Self::default()
        }
    }
}

// Scratch #6274 observer. Tables remain in their current frame and ownership.
pub(crate) fn proof6274_tables<'a>(
    phase: &str,
    page: u32,
    tables: impl ExactSizeIterator<Item = &'a crate::types::Table>,
) {
    if std::env::var_os("XBERG_PROOF_6274_INTERNAL").is_none() {
        return;
    }
    use std::io::Write as _;
    let mut output = std::io::stderr().lock();
    let _ = writeln!(output, "proof6274-internal tables phase={phase} page={page} count={}", tables.len());
    for (index, table) in tables.enumerate().take(8) {
        let rows = table.cells.len();
        let cols = table.cells.iter().map(Vec::len).max().unwrap_or(0);
        let positioned = table.bounding_box.is_some_and(|bbox| {
            [bbox.x0, bbox.y0, bbox.x1, bbox.y1].into_iter().all(f64::is_finite)
                && bbox.x0 < bbox.x1
                && bbox.y0 < bbox.y1
        });
        let (words, complete) = table.ocr_read.0.as_ref().map_or((0, false), |read| {
            (read.cell_words.len(), read.cell_words_complete)
        });
        let _ = writeln!(
            output,
            "proof6274-internal table phase={phase} page={page} index={index} rows={rows} cols={cols} positioned={positioned} words={words} complete={complete}"
        );
    }
}

/// The selected read's raster for routes that require integer dimensions from legacy backends.
pub(crate) fn selected_processed_size(read: &ExtractedDocument) -> Option<(u32, u32)> {
    match read.ocr_read_receipt {
        Some(receipt) => receipt.processed_size,
        None => {
            let (width, height) = processed_sides(&read.metadata);
            width.zip(height)
        }
    }
}

/// Whether the selected read used sparse text mode. The legacy route requires the exact published string.
pub(crate) fn is_sparse_text_read(read: &ExtractedDocument) -> bool {
    match read.ocr_read_receipt {
        Some(receipt) => receipt.psm == Some(11),
        None => psm_text(&read.metadata) == Some("11"),
    }
}

/// The selected read's retained word count, including an authoritative lack of a measurement.
pub(crate) fn selected_word_count(read: &ExtractedDocument) -> Option<u32> {
    match read.ocr_read_receipt.map(|receipt| receipt.retained_word_count) {
        Some(RetainedWordCount::Recorded(count)) => count,
        _ => word_count_value(read.metadata.additional.get(WORD_COUNT)?),
    }
}

/// The legacy ABI publishes an unsigned count, saturated for private `u32` consumers.
pub(crate) fn word_count_value(value: &Value) -> Option<u32> {
    Some(u32::try_from(value.as_u64()?).unwrap_or(u32::MAX))
}

/// Width and height, each on its own, for readers that accept a receipt with one side.
pub(crate) fn processed_sides(metadata: &Metadata) -> (Option<u32>, Option<u32>) {
    let side = |value: Option<&Value>| value?.as_u64().and_then(|side| u32::try_from(side).ok());
    let (width, height) = processed_size_values(metadata);
    (side(width), side(height))
}

/// Width and height as published, for readers with their own number rule.
pub(crate) fn processed_size_values(metadata: &Metadata) -> (Option<&Value>, Option<&Value>) {
    (
        metadata.additional.get(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY),
        metadata.additional.get(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY),
    )
}

/// The page segmentation mode as published, for readers with their own rule.
pub(crate) fn psm_value(metadata: &Metadata) -> Option<&Value> {
    metadata.additional.get(PSM)
}

/// The published page segmentation mode, when it is a string.
pub(crate) fn psm_text(metadata: &Metadata) -> Option<&str> {
    psm_value(metadata)?.as_str()
}

/// Publishes the processed raster size, width first, into any metadata map.
pub(crate) fn set_processed_size<K: From<&'static str>>(map: &mut impl Extend<(K, Value)>, width: u32, height: u32) {
    map.extend([
        (K::from(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY), Value::from(width)),
        (K::from(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY), Value::from(height)),
    ]);
}

/// Publishes the page segmentation mode as a string.
pub(crate) fn set_psm<K: From<&'static str>>(map: &mut impl Extend<(K, Value)>, psm: impl ToString) {
    map.extend([(K::from(PSM), Value::String(psm.to_string()))]);
}

/// Removes the raster size once the geometry it described is gone.
pub(crate) fn clear_processed_size(metadata: &mut Metadata) {
    metadata.additional.remove(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY);
    metadata.additional.remove(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY);
}

/// Copies whichever sides `from` publishes, unchanged.
pub(crate) fn copy_processed_size(from: &Metadata, to: &mut Metadata) {
    for key in [
        OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
        OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY,
    ] {
        if let Some(value) = from.additional.get(key) {
            to.additional.insert(key.into(), value.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::borrow::Cow;
    use std::collections::HashMap;

    fn metadata(entries: &[(&'static str, Value)]) -> Metadata {
        let mut metadata = Metadata::default();
        for (key, value) in entries {
            metadata.additional.insert(Cow::Borrowed(*key), value.clone());
        }
        metadata
    }

    #[test]
    fn a_published_receipt_reads_back() {
        let mut written = Metadata::default();
        set_processed_size(&mut written.additional, 640, 480);
        set_psm(&mut written.additional, 11);

        assert_eq!(
            written.additional.get(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY),
            Some(&json!(640))
        );
        assert_eq!(
            written.additional.get(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY),
            Some(&json!(480))
        );
        assert_eq!(written.additional.get(PSM), Some(&json!("11")));
        assert_eq!(
            OcrReadReceipt::from_metadata(&written),
            OcrReadReceipt {
                processed_size: Some((640, 480)),
                psm: Some(11),
                ..Default::default()
            }
        );
    }

    #[test]
    fn a_backend_map_takes_the_same_entries() {
        let mut map: HashMap<String, Value> = HashMap::new();
        set_processed_size(&mut map, 3, 2);
        set_psm(&mut map, 6);

        assert_eq!(
            map,
            HashMap::from([
                (OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.to_string(), json!(3)),
                (OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.to_string(), json!(2)),
                (PSM.to_string(), json!("6")),
            ])
        );
    }

    #[test]
    fn a_missing_or_unusable_side_leaves_no_size() {
        for height in [
            None,
            Some(json!("480")),
            Some(json!(480.0)),
            Some(json!(-1)),
            Some(json!(u64::from(u32::MAX) + 1)),
        ] {
            let mut read = metadata(&[(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY, json!(640))]);
            if let Some(height) = &height {
                read.additional
                    .insert(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(), height.clone());
            }

            assert_eq!(OcrReadReceipt::from_metadata(&read).processed_size, None, "{height:?}");
            assert_eq!(processed_sides(&read), (Some(640), None), "{height:?}");
        }

        let zero = metadata(&[
            (OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY, json!(0)),
            (OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, json!(480)),
        ]);
        assert_eq!(OcrReadReceipt::from_metadata(&zero).processed_size, Some((0, 480)));
    }

    #[test]
    fn only_a_string_page_segmentation_mode_is_a_receipt() {
        let text = metadata(&[(PSM, json!("11"))]);
        let number = metadata(&[(PSM, json!(11))]);

        assert_eq!(OcrReadReceipt::from_metadata(&text).psm, Some(11));
        assert_eq!(OcrReadReceipt::from_metadata(&number).psm, None);
        assert_eq!(psm_value(&number), Some(&json!(11)));
        assert_eq!(psm_text(&number), None);
    }

    #[test]
    fn legacy_word_counts_accept_only_unsigned_values_and_saturate() {
        for (value, expected) in [
            (json!("2"), None),
            (json!(2.0), None),
            (json!(-1), None),
            (json!(0), Some(0)),
            (json!(u64::MAX), Some(u32::MAX)),
        ] {
            let read = ExtractedDocument {
                metadata: metadata(&[(WORD_COUNT, value)]),
                ..Default::default()
            };
            assert_eq!(selected_word_count(&read), expected);
        }
    }

    #[test]
    fn clearing_and_copying_touch_only_the_size() {
        let source = metadata(&[(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY, json!(640)), (PSM, json!("3"))]);
        let mut copy = Metadata::default();
        copy_processed_size(&source, &mut copy);
        assert_eq!(
            copy.additional,
            metadata(&[(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY, json!(640))]).additional
        );

        let mut cleared = source;
        clear_processed_size(&mut cleared);
        assert_eq!(cleared.additional, metadata(&[(PSM, json!("3"))]).additional);
    }
}
