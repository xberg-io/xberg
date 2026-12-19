//! Re-read a page whose automatic segmentation read a table's value column apart from its rows.
//!
//! Automatic page segmentation (PSM 3) takes a wide, evenly spaced gap for a column gutter, as
//! on a monospace table page: every row label comes first, then every amount. A single-column
//! read (PSM 4) keeps each row whole (GH#4258). PSM 4 would also merge side-by-side blocks of text (columns
//! of prose, the two addresses of an invoice), so a page that has those keeps its automatic read.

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

/// Fewest lines, and fewest tokens per line on average, for a block to count as running text:
/// prose, or an address. Table label cells are shorter or stand alone.
const MIN_TEXT_LINES: usize = 3;
const MIN_TEXT_TOKENS_PER_LINE: usize = 3;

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

/// Whether `text` is a block of running text, not a column of values or of short labels: every
/// line has a letter, and the lines average [`MIN_TEXT_TOKENS_PER_LINE`] tokens or more.
fn is_text_block(text: &str) -> bool {
    let lines = text.lines().count();
    lines >= MIN_TEXT_LINES
        && text.lines().all(|line| line.chars().any(char::is_alphabetic))
        && text.split_whitespace().count() >= lines * MIN_TEXT_TOKENS_PER_LINE
}

/// Whether two blocks of text stand side by side, such as the prose columns of a page or the
/// Bill To and Ship To addresses of an invoice. A single-column read would merge them line by
/// line, which the token count of the re-read cannot show.
fn has_side_by_side_text(blocks: &[(BoundingBox, &str)]) -> bool {
    let text: Vec<BoundingBox> = blocks
        .iter()
        .filter(|(_, text)| is_text_block(text))
        .map(|&(bounds, _)| bounds)
        .collect();
    text.iter().any(|left| {
        text.iter()
            .any(|right| left.x1 < right.x0 && left.y0 < right.y1 && right.y0 < left.y1)
    })
}

fn should_reread(blocks: &[(BoundingBox, &str)]) -> bool {
    splits_value_column(blocks) && !has_side_by_side_text(blocks)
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
    if !should_reread(&text_blocks(&primary)) {
        return Ok(primary);
    }
    check_cancelled(cancel)?;
    let mut config = effective.clone();
    config.tesseract_config.get_or_insert_default().psm = Some(VALUE_COLUMN_RETRY_PSM);
    let result = backend
        .process_image_owned(crate::plugins::shared_image_bytes(&bytes), &config)
        .await;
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
    use super::{has_side_by_side_text, improves, is_amount, is_text_block, retry, should_reread, splits_value_column};
    use crate::cancellation::CancellationToken;
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use crate::types::extraction::BoundingBox;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    use std::sync::{Arc, Mutex};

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

    const PROSE: &str =
        "The committee reviewed the annual\nbudget and agreed that the new\nprogram should begin in spring";

    fn document(content: &str, blocks: &[(BoundingBox, &str)]) -> ExtractedDocument {
        let mut internal = InternalDocument::new("image");
        for &(bounds, text) in blocks {
            let mut element = InternalElement::text(ElementKind::Paragraph, text, 0);
            element.bbox = Some(bounds);
            internal.push_element(element);
        }
        ExtractedDocument {
            content: content.into(),
            ocr_internal_document: Some(internal),
            ..Default::default()
        }
    }

    fn split_table() -> [(BoundingBox, &'static str); 2] {
        [
            (block(210.0, 543.0, 1189.0, 709.0), LABELS),
            (block(1834.0, 546.0, 1964.0, 709.0), AMOUNTS),
        ]
    }

    fn words(count: usize) -> String {
        vec!["word"; count].join(" ")
    }

    #[test]
    fn should_not_reread_a_page_with_prose_columns_beside_a_split_amount_column() {
        let [labels, amounts] = split_table();
        let left = (block(200.0, 100.0, 900.0, 300.0), PROSE);
        let right = (block(1100.0, 100.0, 1900.0, 300.0), PROSE);
        assert!(should_reread(&[labels, amounts]));
        assert!(!should_reread(&[left, right, labels, amounts]));
    }

    #[test]
    fn should_treat_only_prose_over_the_same_height_as_side_by_side() {
        let left = (block(200.0, 100.0, 900.0, 300.0), PROSE);
        let below = (block(1100.0, 400.0, 1900.0, 600.0), PROSE);
        let cells = (block(1100.0, 100.0, 1900.0, 300.0), LABELS);
        assert!(!has_side_by_side_text(&[left, below, cells]));
    }

    const BILL_TO: &str = "Lone Star Civil Works\n1200 Congress Avenue\nAustin TX 78701";
    const SHIP_TO: &str = "Lone Star Civil Works\n88 Quarry Road Yard 4\nRound Rock TX 78664";

    #[test]
    fn should_not_reread_an_invoice_with_billing_and_shipping_addresses_side_by_side() {
        let [labels, amounts] = split_table();
        let bill = (block(105.0, 150.0, 640.0, 300.0), BILL_TO);
        let ship = (block(840.0, 150.0, 1180.0, 300.0), SHIP_TO);
        assert!(should_reread(&[bill, labels, amounts]));
        assert!(!should_reread(&[bill, ship, labels, amounts]));
    }

    #[test]
    fn should_take_addresses_and_prose_for_text_but_not_columns_of_labels_or_values() {
        for text in [BILL_TO, SHIP_TO, PROSE] {
            assert!(is_text_block(text), "{text}");
        }
        for other in [
            LABELS,
            AMOUNTS,
            "7\n4\n3",
            "Anchor Bolts\nAdhesive Tube",
            "1.5 2.5 3.5\n4 5 6\n7 8 9",
        ] {
            assert!(!is_text_block(other), "{other}");
        }
    }

    #[test]
    fn should_accept_a_reread_only_within_the_token_bounds_and_without_a_split() {
        let primary = document(&words(100), &split_table());
        for (count, accepted) in [(89, false), (90, true), (115, true), (116, false)] {
            assert_eq!(improves(&primary, &document(&words(count), &[])), accepted, "{count}");
        }
        assert!(!improves(&primary, &document(&words(100), &split_table())));
    }

    enum Reread {
        Whole,
        Short,
        Failed,
        Cancelled,
    }

    struct RereadBackend {
        reread: Reread,
        calls: Mutex<Vec<Option<i32>>>,
    }

    impl Plugin for RereadBackend {
        fn name(&self) -> &str {
            "value-column-reread"
        }
        fn version(&self) -> String {
            "1.0.0".into()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl OcrBackend for RereadBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let psm = config.tesseract_config.as_ref().and_then(|tesseract| tesseract.psm);
            self.calls.lock().unwrap().push(psm);
            match self.reread {
                Reread::Whole => Ok(document("one two three four", &[])),
                Reread::Short => Ok(document("one", &[])),
                Reread::Failed => Err(crate::XbergError::Other("re-read failed".into())),
                Reread::Cancelled => Err(crate::XbergError::Cancelled),
            }
        }
    }

    async fn run(
        reread: Reread,
        primary: ExtractedDocument,
        cancel: Option<&CancellationToken>,
    ) -> (crate::Result<String>, Vec<Option<i32>>) {
        let backend = Arc::new(RereadBackend {
            reread,
            calls: Mutex::new(Vec::new()),
        });
        let erased: Arc<dyn OcrBackend> = backend.clone();
        let outcome = retry(&erased, Arc::new(Vec::new()), &OcrConfig::default(), cancel, primary).await;
        let calls = backend.calls.lock().unwrap().clone();
        (outcome.map(|selected| selected.content), calls)
    }

    #[tokio::test]
    async fn should_select_a_whole_reread_with_single_column_segmentation() {
        let (content, calls) = run(Reread::Whole, document("a b c d", &split_table()), None).await;
        assert_eq!(content.unwrap(), "one two three four");
        assert_eq!(calls, [Some(4)]);
    }

    #[tokio::test]
    async fn should_keep_the_primary_read_when_the_reread_is_rejected_or_fails() {
        for reread in [Reread::Short, Reread::Failed] {
            let (content, calls) = run(reread, document("a b c d", &split_table()), None).await;
            assert_eq!(content.unwrap(), "a b c d");
            assert_eq!(calls, [Some(4)]);
        }
    }

    #[tokio::test]
    async fn should_propagate_cancellation_of_the_reread() {
        let (content, calls) = run(Reread::Cancelled, document("a b c d", &split_table()), None).await;
        assert!(matches!(content, Err(crate::XbergError::Cancelled)));
        assert_eq!(calls, [Some(4)]);

        let token = CancellationToken::new();
        token.cancel();
        let (content, calls) = run(Reread::Whole, document("a b c d", &split_table()), Some(&token)).await;
        assert!(matches!(content, Err(crate::XbergError::Cancelled)));
        assert!(calls.is_empty());
    }

    #[tokio::test]
    async fn should_not_reread_a_page_without_a_split_amount_column() {
        let (content, calls) = run(Reread::Whole, document("a b c d", &[]), None).await;
        assert_eq!(content.unwrap(), "a b c d");
        assert!(calls.is_empty());
    }

    /// Reads a split table with automatic segmentation and a whole one with PSM 4, so the page
    /// path's wiring is pinned without tesseract, whose output depends on the host's data.
    #[cfg(feature = "ocr")]
    struct SplitUnlessSingleColumn;

    #[cfg(feature = "ocr")]
    impl Plugin for SplitUnlessSingleColumn {
        fn name(&self) -> &str {
            "split-unless-single-column"
        }
        fn version(&self) -> String {
            "1.0.0".into()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[cfg(feature = "ocr")]
    #[async_trait::async_trait]
    impl OcrBackend for SplitUnlessSingleColumn {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let psm = config.tesseract_config.as_ref().and_then(|tesseract| tesseract.psm);
            Ok(match psm {
                Some(4) => document("whole rows", &[]),
                _ => document("split rows", &split_table()),
            })
        }
    }

    #[cfg(feature = "ocr")]
    #[tokio::test]
    async fn should_reread_a_split_page_only_when_it_is_not_a_whole_page_raster() {
        use super::super::{SparseRetryPolicy, process_whole_image_ocr_with_sparse_retry};

        let backend: Arc<dyn OcrBackend> = Arc::new(SplitUnlessSingleColumn);
        let config = OcrConfig {
            backend: "tesseract".into(),
            ..Default::default()
        };
        let read = |whole_page_raster| {
            let backend = backend.clone();
            let config = config.clone();
            async move {
                process_whole_image_ocr_with_sparse_retry(
                    &backend,
                    Arc::new(vec![1]),
                    &config,
                    &config,
                    SparseRetryPolicy {
                        whole_page_raster,
                        allow_standard_retry: false,
                    },
                    None,
                )
                .await
                .expect("OCR must succeed")
                .content
            }
        };

        assert_eq!(read(false).await, "whole rows");
        assert_eq!(read(true).await, "split rows");
    }

    /// Real tesseract on the rasters of the evalmatch monospace PDFs, committed as PNGs. The PDFs
    /// name the unembedded font Courier, so rendering them depends on the fonts of the host. The
    /// English model is the bundled one, written to a private directory: the host's own data
    /// would change what tesseract reads.
    #[cfg(all(feature = "ocr", feature = "bundle-tessdata-eng"))]
    mod tesseract_pages {
        use super::super::super::{
            SparseRetryPolicy, enable_image_ocr_elements, process_whole_image_ocr_with_sparse_retry,
        };
        use crate::core::config::OcrConfig;
        use crate::plugins::OcrBackend;
        use std::sync::Arc;

        const STATEMENT: &[u8] = include_bytes!("../../tests/fixtures/ocr/monospace_bank_statement_page.png");
        const INVOICE: &[u8] = include_bytes!("../../tests/fixtures/ocr/monospace_invoice_page.png");
        const RENT_ROLL: &[u8] = include_bytes!("../../tests/fixtures/ocr/monospace_rent_roll_page.png");

        const STATEMENT_ROWS: &[&str] = &[
            "Beginning Balance (11/01/2026): 42,815.50",
            "Ending Balance (11/30/2026): 49,344.95",
            "11/04 ACH Deposit - Stripe Settlement +9,250.25",
            "11/18 ACH Debit - AWS & Cloud Compute -4,120.80",
        ];
        const INVOICE_ROWS: &[&str] = &[
            "3/4 in Galvanized Anchor Bolts (Box) 7 14.25 99.75",
            "Epoxy Structural Adhesive Tube 4 18.50 74.00",
            "Laser Grade Rod Calibration Fee 3 8.41 25.24",
            "GRAND TOTAL DUE (USD): 215.41",
        ];
        const RENT_ROLL_ROWS: &[&str] = &["Brazos Coffee Roasters LLC 1,850 4,625.00"];

        /// Whether one output line holds the whole row. Only the spacing within the line is normalized.
        fn contains_row(text: &str, row: &str) -> bool {
            text.lines()
                .any(|line| line.split_whitespace().collect::<Vec<_>>().join(" ").contains(row))
        }

        #[test]
        fn should_match_a_row_only_within_one_output_line() {
            let row = "Stripe Settlement +9,250.25";
            assert!(contains_row("11/04 Stripe   Settlement    +9,250.25\n", row));
            assert!(!contains_row("11/04 Stripe Settlement\n+9,250.25", row));
        }

        async fn read(page: &[u8], whole_page_raster: bool) -> String {
            let backend: Arc<dyn OcrBackend> = Arc::new(crate::ocr::tesseract_backend::TesseractBackend::new());
            let tessdata = tempfile::tempdir().expect("private tessdata");
            let model = xberg_tesseract::bundled_eng_traineddata().expect("bundled English model");
            std::fs::write(tessdata.path().join("eng.traineddata"), model).expect("write the English model");
            let original = OcrConfig {
                tessdata_path: Some(tessdata.path().to_path_buf()),
                language: vec!["eng".to_string()],
                tesseract_config: Some(crate::types::TesseractConfig {
                    language: vec!["eng".to_string()],
                    use_cache: false,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let mut effective = original.clone();
            enable_image_ocr_elements(&mut effective, true);
            process_whole_image_ocr_with_sparse_retry(
                &backend,
                Arc::new(page.to_vec()),
                &original,
                &effective,
                SparseRetryPolicy {
                    whole_page_raster,
                    allow_standard_retry: false,
                },
                None,
            )
            .await
            .expect("OCR of a monospace table page must succeed")
            .content
        }

        #[tokio::test]
        async fn should_keep_table_rows_whole_on_a_page_read_with_automatic_layout() {
            for (page, rows) in [
                (STATEMENT, STATEMENT_ROWS),
                (INVOICE, INVOICE_ROWS),
                (RENT_ROLL, RENT_ROLL_ROWS),
            ] {
                let content = read(page, false).await;
                for row in rows {
                    assert!(
                        contains_row(&content, row),
                        "the row `{row}` must be read whole:\n{content}"
                    );
                }
            }
        }

        #[tokio::test]
        async fn should_leave_a_whole_page_raster_with_its_automatic_read() {
            let content = read(STATEMENT, true).await;
            assert!(!contains_row(&content, STATEMENT_ROWS[0]), "{content}");
        }
    }
}
