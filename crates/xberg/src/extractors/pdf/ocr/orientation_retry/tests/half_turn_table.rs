//! The retry of a page turned 180 degrees whose first read formed a table. The recognition read must run for such a
//! first read, and only its page-down proof starts the half-turn read. Every test runs through
//! `OrientationRetry::after_ocr` with a scripted backend.

use super::*;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

const TABLE_TEXT: &str = "Cash 100 31,290 Rent 107 77,078 Fuel 114 71,433";
const LINES: [&str; 3] = ["The tenant shall pay", "rent on the first", "day of each month"];

/// The first read of an upside-down page: garbage words in a garbage table, a low mean confidence.
fn table_primary() -> ExtractedDocument {
    let mut primary = table_candidate();
    primary.content = "zzq xkv".into();
    primary.metadata.additional.insert("mean_text_conf".into(), 10.into());
    primary
}

/// The recognition read of the unrotated pixels: it proves the page down; its text is the witness.
fn turned_read(content: &str) -> ExtractedDocument {
    let mut read = marked_recognition_read();
    read.content = content.into();
    read.metadata
        .additional
        .insert(OCR_RECOGNITION_PAGE_TURNED_METADATA_KEY.into(), true.into());
    read
}

fn word(text: &str, level: OcrElementLevel, rect: (u32, u32, u32, u32)) -> OcrElement {
    OcrElement {
        text: text.into(),
        level,
        geometry: crate::types::OcrBoundingGeometry::Rectangle {
            left: rect.0,
            top: rect.1,
            width: rect.2,
            height: rect.3,
        },
        confidence: crate::types::OcrConfidence {
            recognition: 0.95,
            detection: None,
        },
        backend_metadata: std::collections::HashMap::from([("backend".into(), "tesseract-iterator".into())]),
        ..Default::default()
    }
}

/// An upright read of three lines of words that holds no table.
fn upright_prose() -> ExtractedDocument {
    let mut read = table_candidate();
    read.tables.clear();
    let (mut words, mut lines) = (Vec::new(), Vec::new());
    for (row, line) in LINES.iter().enumerate() {
        let top = 50 + 30 * row as u32;
        let mut right = 20;
        for token in line.split_whitespace() {
            let width = 8 * token.chars().count() as u32;
            words.push(word(token, OcrElementLevel::Word, (right, top, width, 12)));
            right += width + 8;
        }
        lines.push(word(line, OcrElementLevel::Line, (20, top, right - 28, 12)));
    }
    let count = words.len();
    words.extend(lines);
    read.ocr_elements = Some(words);
    read.content = LINES.join("\n");
    read.metadata.additional.insert("word_count".into(), count.into());
    read
}

/// Runs `after_ocr` for the recovery kind, with or without the OSD model, and reports the result, every raster the
/// backend was given, and whether the classifier route was asked for its model.
async fn run(
    primary: ExtractedDocument,
    replies: Vec<ExtractedDocument>,
    recovery: RecognitionRecovery,
    with_osd: bool,
) -> (ExtractedDocument, Vec<Vec<u8>>, bool) {
    let models = tempfile::tempdir().unwrap();
    let languages: &[&str] = if with_osd { &["eng", "osd"] } else { &["eng"] };
    for language in languages {
        std::fs::write(models.path().join(format!("{language}.traineddata")), b"fixture").unwrap();
    }
    let ocr = OcrConfig {
        tessdata_path: Some(models.path().into()),
        ..Default::default()
    };
    let config = ExtractionConfig {
        ocr: Some(ocr.clone()),
        ..Default::default()
    };
    let retry = OrientationRetry::new(&config, OcrQualityThresholds::default());
    let scripted = Arc::new(ScriptedBackend {
        replies: parking_lot::Mutex::new(replies.into()),
        rasters: Default::default(),
        configs: Default::default(),
    });
    let backend: Arc<dyn OcrBackend> = scripted.clone();
    let result = retry
        .after_ocr(
            &backend,
            Arc::new(png_with_one_red_corner()),
            (&ocr, &ocr),
            Ok(primary),
            None,
            recovery,
        )
        .await
        .unwrap();
    let rasters = scripted.rasters.lock().clone();
    #[cfg(auto_rotate)]
    let classifier_asked = retry.cached_model_ready.get().is_some();
    #[cfg(not(auto_rotate))]
    let classifier_asked = false;
    (result, rasters, classifier_asked)
}

async fn run_table(primary: ExtractedDocument, replies: Vec<ExtractedDocument>) -> (ExtractedDocument, Vec<Vec<u8>>) {
    let (result, rasters, _) = run(primary, replies, RecognitionRecovery::Table, true).await;
    (result, rasters)
}

#[tokio::test]
async fn a_confident_table_first_read_is_never_retried() {
    let mut primary = table_primary();
    primary.content = TABLE_TEXT.into();
    primary.metadata.additional.insert("mean_text_conf".into(), 94.into());
    let (result, rasters) = run_table(primary.clone(), vec![turned_read(TABLE_TEXT), table_candidate()]).await;
    assert!(rasters.is_empty(), "no read runs for a confident first read");
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_page_proven_down_whose_first_read_formed_a_table_is_read_upright() {
    let primary = table_primary();
    let (result, rasters) = run_table(primary.clone(), vec![turned_read(TABLE_TEXT), table_candidate()]).await;
    assert_eq!(rasters.len(), 2, "the recognition read and the half-turn read both ran");
    assert_eq!(result.tables.len(), 1);
    assert_eq!(result.tables[0].cells, table_candidate().tables[0].cells);
    assert_ne!(
        result.content, primary.content,
        "the upright table replaces the garbage table"
    );
}

#[tokio::test]
async fn a_first_read_with_two_tables_is_read_upright() {
    let mut primary = table_primary();
    primary.tables.push(primary.tables[0].clone());
    let (result, rasters) = run_table(primary.clone(), vec![turned_read(TABLE_TEXT), table_candidate()]).await;
    assert_eq!(rasters.len(), 2);
    assert_eq!(result.tables.len(), 1);
    assert_ne!(result.content, primary.content);
}

#[tokio::test]
async fn an_upright_read_that_is_prose_replaces_a_table_first_read() {
    let (result, rasters) = run_table(table_primary(), vec![turned_read(&LINES.join("\n")), upright_prose()]).await;
    assert_eq!(rasters.len(), 2);
    assert_eq!(result.content, LINES.join("\n"));
    assert!(result.tables.is_empty());
}

#[tokio::test]
async fn a_witness_that_disagrees_keeps_the_table_first_read() {
    let primary = table_primary();
    let witness = turned_read("alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima");
    let (result, rasters) = run_table(primary.clone(), vec![witness, table_candidate()]).await;
    assert_eq!(
        rasters.len(),
        2,
        "the half-turn read ran and its witness check refused it"
    );
    assert_eq!(result.content, primary.content);
    assert_eq!(result.tables[0].cells, primary.tables[0].cells);
}

#[tokio::test]
async fn an_upright_read_with_a_low_mean_confidence_keeps_the_table_first_read() {
    let mut upright = table_candidate();
    upright.metadata.additional.insert("mean_text_conf".into(), 40.into());
    let primary = table_primary();
    let (result, rasters) = run_table(primary.clone(), vec![turned_read(TABLE_TEXT), upright]).await;
    assert_eq!(rasters.len(), 2);
    assert_eq!(result.content, primary.content);
    assert_eq!(result.tables[0].cells, primary.tables[0].cells);
}

#[tokio::test]
async fn a_table_first_read_without_the_page_down_proof_keeps_its_read() {
    let mut unmarked = turned_read(TABLE_TEXT);
    unmarked
        .metadata
        .additional
        .remove(OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY);
    unmarked
        .metadata
        .additional
        .remove(OCR_RECOGNITION_PAGE_TURNED_METADATA_KEY);
    let primary = table_primary();
    let (result, rasters) = run_table(primary.clone(), vec![unmarked, table_candidate()]).await;
    assert_eq!(
        rasters.len(),
        1,
        "the recognition read ran and no half-turn read followed"
    );
    assert_eq!(result.content, primary.content);
    assert_eq!(result.tables[0].cells, primary.tables[0].cells);
}

#[tokio::test]
async fn a_sideways_proof_never_starts_the_half_turn_of_a_table_first_read() {
    let mut sideways = turned_read(TABLE_TEXT);
    sideways
        .metadata
        .additional
        .remove(OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY);
    let primary = table_primary();
    let (result, rasters) = run_table(primary.clone(), vec![sideways, table_candidate()]).await;
    assert_eq!(rasters.len(), 1);
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_table_first_read_with_a_nested_element_is_never_retried() {
    let mut primary = table_primary();
    let mut document = InternalDocument::new("ocr");
    document.push_element(InternalElement::text(ElementKind::Paragraph, "nested", 1));
    primary.ocr_internal_document = Some(document);
    let (result, rasters) = run_table(primary.clone(), vec![turned_read(TABLE_TEXT), table_candidate()]).await;
    assert!(
        rasters.is_empty(),
        "the first read holds an element a replacement could drop"
    );
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_table_first_read_with_a_formula_is_never_retried() {
    let mut primary = table_primary();
    primary.formulas.push(crate::types::Formula {
        latex: "a".into(),
        bbox: None,
        page: Some(1),
    });
    let (result, rasters) = run_table(primary.clone(), vec![turned_read(TABLE_TEXT), table_candidate()]).await;
    assert!(rasters.is_empty());
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn an_upright_read_whose_table_is_inexact_keeps_the_table_first_read() {
    let mut inexact = table_candidate();
    inexact.tables[0].cells[0][1] = "31,299".into();
    let primary = table_primary();
    let (result, rasters) = run_table(primary.clone(), vec![turned_read(TABLE_TEXT), inexact]).await;
    assert_eq!(rasters.len(), 2);
    assert_eq!(result.content, primary.content);
    assert_eq!(result.tables[0].cells, primary.tables[0].cells);
}

#[cfg(all(auto_rotate, feature = "pdf"))]
#[tokio::test]
async fn the_prose_only_route_never_retries_a_table_first_read() {
    let primary = table_primary();
    let replies = vec![turned_read(TABLE_TEXT), table_candidate()];
    let (result, rasters, _) = run(primary.clone(), replies, RecognitionRecovery::ProseOnly, true).await;
    assert!(rasters.is_empty());
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn without_the_osd_model_a_table_first_read_stays_and_no_read_runs() {
    let primary = table_primary();
    let replies = vec![turned_read(TABLE_TEXT), table_candidate()];
    let (result, rasters, classifier_asked) = run(primary.clone(), replies, RecognitionRecovery::Table, false).await;
    assert!(rasters.is_empty(), "no read runs without the OSD model");
    assert!(!classifier_asked, "a table first read never takes the classifier route");
    assert_eq!(result.content, primary.content);
    assert_eq!(result.tables[0].cells, primary.tables[0].cells);
}

#[tokio::test]
async fn a_plain_first_read_still_takes_the_exact_table_route() {
    let mut primary = table_primary();
    primary.tables.clear();
    let (result, rasters) = run_table(primary, vec![turned_read(TABLE_TEXT), table_candidate()]).await;
    assert_eq!(rasters.len(), 2);
    assert_eq!(result.tables.len(), 1);
}

#[cfg(auto_rotate)]
#[tokio::test]
async fn a_plain_first_read_without_the_osd_model_still_asks_the_classifier() {
    let mut primary = table_primary();
    primary.tables.clear();
    let replies = vec![turned_read(TABLE_TEXT), table_candidate()];
    let (_, _, classifier_asked) = run(primary, replies, RecognitionRecovery::Table, false).await;
    assert!(
        classifier_asked,
        "the classifier route is unchanged for a plain first read"
    );
}

#[tokio::test]
async fn a_table_first_read_whose_internal_document_holds_the_table_is_read_upright() {
    let mut primary = table_primary();
    let mut document = InternalDocument::new("ocr");
    document.tables.push(primary.tables[0].clone());
    primary.ocr_internal_document = Some(document);
    let (result, rasters) = run_table(primary.clone(), vec![turned_read(TABLE_TEXT), table_candidate()]).await;
    assert_eq!(rasters.len(), 2);
    assert_ne!(result.content, primary.content);
}
