//! Re-read a page whose automatic segmentation read a table's value column apart from its rows.
//!
//! Automatic page segmentation (PSM 3) takes a wide, evenly spaced gap for a column gutter, as
//! on a monospace table page: every row label comes first, then every amount. A single-column
//! read (PSM 4) keeps each row whole (GH#4258).

use super::merge_primary_warnings_into_selected;
use crate::cancellation::{CancellationToken, check_cancelled};
use crate::core::config::OcrConfig;
use crate::plugins::OcrBackend;
use crate::types::ExtractedDocument;
use crate::types::extraction::BoundingBox;
use std::sync::Arc;

const VALUE_COLUMN_RETRY_PSM: i32 = 4;

/// Fewest amounts stacked in one block for the block to count as a value column.
const MIN_VALUE_ROWS: usize = 3;

/// The single-column read must read about as many tokens as the automatic read, in percent.
const MIN_RETAINED_TOKENS_PERCENT: usize = 90;
const MAX_RETAINED_TOKENS_PERCENT: usize = 115;

/// An amount with two decimals, such as `+9,250.25` or `(99,75)`. Bare integers are left out, so
/// the margin line numbers beside a column of prose are not taken for values.
fn is_amount(line: &str) -> bool {
    let line = line.trim().trim_end_matches(')');
    let mut tail = line.chars().rev();
    !line.chars().any(char::is_alphabetic)
        && tail.next().is_some_and(|c| c.is_ascii_digit())
        && tail.next().is_some_and(|c| c.is_ascii_digit())
        && matches!(tail.next(), Some('.' | ','))
        && tail.next().is_some_and(|c| c.is_ascii_digit())
}

/// Whether one block holds only amounts while a block to its left holds the same number of lines
/// over the same rows: the two halves of table rows that were read apart.
fn splits_value_column(blocks: &[(BoundingBox, &str)]) -> bool {
    blocks.iter().any(|&(values, text)| {
        let rows = text.lines().count();
        if rows < MIN_VALUE_ROWS || !text.lines().all(is_amount) {
            return false;
        }
        let row_height = (values.y1 - values.y0) / rows as f64;
        blocks.iter().any(|&(labels, text)| {
            labels.x1 < values.x0
                && text.lines().count() == rows
                && (labels.y0 - values.y0).abs() < row_height
                && (labels.y1 - values.y1).abs() < row_height
        })
    })
}

fn text_blocks(document: &ExtractedDocument) -> Vec<(BoundingBox, &str)> {
    document
        .ocr_internal_document
        .iter()
        .flat_map(|internal| &internal.elements)
        .filter_map(|element| element.bbox.map(|bounds| (bounds, element.text.as_str())))
        .collect()
}

fn improves(primary: &ExtractedDocument, candidate: &ExtractedDocument) -> bool {
    let read = primary.content.split_whitespace().count();
    let kept = candidate.content.split_whitespace().count();
    kept * 100 >= read * MIN_RETAINED_TOKENS_PERCENT
        && kept * 100 <= read * MAX_RETAINED_TOKENS_PERCENT
        && !splits_value_column(&text_blocks(candidate))
}

pub(super) async fn retry(
    backend: &Arc<dyn OcrBackend>,
    bytes: Arc<Vec<u8>>,
    effective: &OcrConfig,
    cancel: Option<&CancellationToken>,
    primary: ExtractedDocument,
) -> crate::Result<ExtractedDocument> {
    if !splits_value_column(&text_blocks(&primary)) {
        return Ok(primary);
    }
    check_cancelled(cancel)?;
    let mut config = effective.clone();
    config.tesseract_config.get_or_insert_default().psm = Some(VALUE_COLUMN_RETRY_PSM);
    let result = backend.process_image_owned(bytes, &config).await;
    check_cancelled(cancel)?;
    match result {
        Ok(mut candidate) if improves(&primary, &candidate) => {
            tracing::debug!("Selected single-column segmentation for a split table value column");
            merge_primary_warnings_into_selected(&primary, &mut candidate);
            Ok(candidate)
        }
        Ok(_) => Ok(primary),
        Err(error @ crate::XbergError::Cancelled) => Err(error),
        Err(error) => {
            #[cfg(feature = "tokio-runtime")]
            crate::core::extractor::cacheability::invalidate_current();
            tracing::warn!(%error, "single-column OCR re-read failed");
            Ok(primary)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{is_amount, splits_value_column};
    use crate::types::extraction::BoundingBox;

    const LABELS: &str = "Anchor Bolts\nAdhesive Tube\nCalibration Fee";
    const AMOUNTS: &str = "99.75\n74.00\n25.24";

    fn block(x0: f64, y0: f64, x1: f64, y1: f64) -> BoundingBox {
        BoundingBox { x0, y0, x1, y1 }
    }

    #[test]
    fn should_recognise_amounts_with_two_decimals_only() {
        for amount in ["99.75", "+9,250.25", "-4,120.80", "$1,200.00", "(16,42)"] {
            assert!(is_amount(amount), "{amount}");
        }
        for other in ["12", "11/04", "8.25%", "11,920", "USD 5.00", ".75", ""] {
            assert!(!is_amount(other), "{other}");
        }
    }

    #[test]
    fn should_detect_amounts_read_apart_from_their_labels() {
        let labels = (block(210.0, 543.0, 1189.0, 709.0), LABELS);
        let amounts = (block(1834.0, 546.0, 1964.0, 709.0), AMOUNTS);
        assert!(splits_value_column(&[labels, amounts]));
    }

    #[test]
    fn should_keep_the_read_when_no_block_shares_the_amount_rows() {
        let amounts = (block(1834.0, 546.0, 1964.0, 709.0), AMOUNTS);
        let above = (block(210.0, 140.0, 1189.0, 306.0), LABELS);
        let right = (block(2000.0, 543.0, 2600.0, 709.0), LABELS);
        let shorter = (block(210.0, 543.0, 1189.0, 709.0), "Anchor Bolts\nAdhesive Tube");
        for other in [above, right, shorter] {
            assert!(!splits_value_column(&[other, amounts]), "{other:?}");
        }
    }

    #[test]
    fn should_keep_the_read_of_side_by_side_prose() {
        let left = (block(210.0, 543.0, 900.0, 709.0), LABELS);
        let right = (block(1000.0, 543.0, 1900.0, 709.0), LABELS);
        assert!(!splits_value_column(&[left, right]));
    }
}
