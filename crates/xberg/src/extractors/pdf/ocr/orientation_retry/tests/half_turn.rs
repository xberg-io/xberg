//! The retry of a page that the recognition read proves is turned 180 degrees: what the upright read must hold
//! before it replaces the first read. Every test runs through `OrientationRetry::after_ocr` with a scripted backend.

use super::*;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement, OCR_HEADING_TEXT_ATTRIBUTE};

const GARBLE: &str = "UOISJOAUOD";
const LINES: [&str; 3] = ["The tenant shall pay", "rent on the first", "day of each month"];
const TABLE_TEXT: &str = "Cash 100 31,290 Rent 107 77,078 Fuel 114 71,433";

/// A first read of an upside-down page, with a merged second read that added `garble` when given.
fn garbled_primary(garble: Option<&str>) -> ExtractedDocument {
    let mut primary = inverted_primary();
    let mut tokens = Vec::new();
    for (index, word) in primary.ocr_elements.as_mut().unwrap().iter_mut().enumerate() {
        word.text = format!("qzx{index}");
        word.confidence.recognition = 0.30;
        tokens.push(word.text.clone());
    }
    primary.content = tokens.join(" ");
    if let Some(garble) = garble {
        primary.content = format!("{} {garble}", primary.content);
        let mut element = InternalElement::text(ElementKind::Paragraph, garble, 0);
        element.attributes = Some(
            [(OCR_HEADING_TEXT_ATTRIBUTE.to_owned(), String::new())]
                .into_iter()
                .collect(),
        );
        let mut document = InternalDocument::new("ocr");
        document.push_element(element);
        primary.ocr_internal_document = Some(document);
    }
    primary
}

/// The recognition read of the unrotated pixels: it reports the page down, and its text is the witness.
fn turned_read(content: &str) -> ExtractedDocument {
    let mut read = marked_recognition_read();
    read.content = content.into();
    read.metadata
        .additional
        .insert(OCR_RECOGNITION_PAGE_TURNED_METADATA_KEY.into(), true.into());
    read
}

fn word(text: &str, level: OcrElementLevel, rect: (u32, u32, u32, u32), confidence: f64) -> OcrElement {
    let (left, top, width, height) = rect;
    OcrElement {
        text: text.into(),
        level,
        geometry: crate::types::OcrBoundingGeometry::Rectangle {
            left,
            top,
            width,
            height,
        },
        confidence: crate::types::OcrConfidence {
            recognition: confidence,
            detection: None,
        },
        backend_metadata: std::collections::HashMap::from([("backend".into(), "tesseract-iterator".into())]),
        ..Default::default()
    }
}

/// The upright read of a half-turned page: one line of words per entry of `lines`, no table, every word at
/// `confidence`.
fn prose_read(lines: &[&str], confidence: f64) -> ExtractedDocument {
    let mut read = table_candidate();
    read.tables.clear();
    let (mut words, mut line_elements) = (Vec::new(), Vec::new());
    for (row, line) in lines.iter().enumerate() {
        let top = 50 + 30 * row as u32;
        let mut right = 20;
        for token in line.split_whitespace() {
            let width = 8 * token.chars().count() as u32;
            words.push(word(token, OcrElementLevel::Word, (right, top, width, 12), confidence));
            right += width + 8;
        }
        right -= 8;
        line_elements.push(word(line, OcrElementLevel::Line, (20, top, right - 20, 12), confidence));
    }
    let count = words.len();
    words.extend(line_elements);
    read.ocr_elements = Some(words);
    read.content = lines.join("\n");
    read.metadata.additional.insert("word_count".into(), count.into());
    read
}

fn prose() -> ExtractedDocument {
    prose_read(&LINES, 0.95)
}

fn prose_text() -> String {
    LINES.join("\n")
}

fn words_of(read: &mut ExtractedDocument) -> impl Iterator<Item = &mut OcrElement> {
    read.ocr_elements
        .as_mut()
        .unwrap()
        .iter_mut()
        .filter(|element| element.level == OcrElementLevel::Word)
}

/// Runs the retry and checks that the recognition read and the half-turn read both ran.
async fn retry(primary: ExtractedDocument, replies: Vec<ExtractedDocument>) -> ExtractedDocument {
    let (result, rasters, _) = run_recognition_retry_with(primary, replies, None).await;
    assert_eq!(rasters.len(), 2, "the recognition read and the half-turn read both ran");
    result
}

fn garbled_table_primary() -> ExtractedDocument {
    let mut primary = garbled_primary(None);
    primary.tables = vec![std::sync::Arc::new(crate::types::Table {
        cells: vec![
            vec!["garble".into(), "111".into()],
            vec!["nonsense".into(), "222".into()],
            vec!["qzx".into(), "333".into()],
        ],
        bounding_box: Some(crate::types::BoundingBox {
            x0: 30.0,
            y0: 50.0,
            x1: 190.0,
            y1: 160.0,
        }),
        ..Default::default()
    })];
    primary.content = crate::table_to_markdown(&primary.tables[0]);
    primary
}

fn table_with_heading() -> ExtractedDocument {
    let mut candidate = table_candidate();
    let markdown = crate::table_to_markdown(&candidate.tables[0]);
    candidate.content = format!("Veterinary Log\n\n{markdown}");
    let heading = word("Veterinary", OcrElementLevel::Word, (30, 15, 40, 10), 0.96);
    let log = word("Log", OcrElementLevel::Word, (75, 15, 16, 10), 0.96);
    let count = candidate
        .metadata
        .additional
        .get("word_count")
        .and_then(serde_json::Value::as_u64)
        .unwrap()
        + 2;
    candidate.metadata.additional.insert("word_count".into(), count.into());
    candidate.ocr_elements.as_mut().unwrap().extend([heading, log]);
    candidate
}

#[tokio::test]
async fn a_garbled_table_primary_is_replaced_by_its_half_turned_table() {
    let result = retry(
        garbled_table_primary(),
        vec![turned_read(TABLE_TEXT), table_candidate()],
    )
    .await;
    assert_eq!(result.tables.len(), 1);
    assert_eq!(result.tables[0].cells, table_candidate().tables[0].cells);
}

#[tokio::test]
async fn a_garbled_table_with_a_heading_is_replaced_by_its_half_turned_table() {
    let candidate = table_with_heading();
    let witness_text = super::super::prose::complete_text(&candidate, 0.5)
        .map(|(text, _)| text)
        .expect("the heading and table are complete");
    let result = retry(
        garbled_table_primary(),
        vec![turned_read(&witness_text), candidate.clone()],
    )
    .await;
    assert_eq!(result.tables.len(), 1);
    assert_eq!(result.tables[0].cells, candidate.tables[0].cells);
    assert!(result.content.contains("Veterinary"));
}

#[tokio::test]
async fn a_page_down_page_without_a_merged_second_read_is_replaced_by_its_upright_table() {
    let result = retry(garbled_primary(None), vec![turned_read(TABLE_TEXT), table_candidate()]).await;
    assert_eq!(result.tables.len(), 1);
}

#[tokio::test]
async fn a_page_proven_down_does_not_owe_the_garble_of_its_merged_second_read() {
    let result = retry(
        garbled_primary(Some(GARBLE)),
        vec![turned_read(TABLE_TEXT), table_candidate()],
    )
    .await;
    assert_eq!(
        result.tables.len(),
        1,
        "the upright read replaces the garbled first read"
    );
    assert!(!result.content.contains(GARBLE));
}

#[tokio::test]
async fn a_merged_page_whose_recognition_read_disagrees_keeps_its_first_read() {
    let primary = garbled_primary(Some(GARBLE));
    let witness = turned_read("alpha bravo charlie delta echo foxtrot");
    let result = retry(primary.clone(), vec![witness, table_candidate()]).await;
    assert!(result.tables.is_empty());
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_merged_page_whose_upright_table_is_inexact_keeps_its_first_read() {
    let mut broken = table_candidate();
    std::sync::Arc::make_mut(&mut broken.tables[0]).cells[0][1] = "31,299".into();
    let primary = garbled_primary(Some(GARBLE));
    let result = retry(primary.clone(), vec![turned_read(TABLE_TEXT), broken]).await;
    assert!(result.tables.is_empty());
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_merged_page_turned_but_not_down_never_reads_the_half_turn() {
    let mut sideways = turned_read(TABLE_TEXT);
    sideways
        .metadata
        .additional
        .remove(OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY);
    let primary = garbled_primary(Some(GARBLE));
    let (result, rasters, _) =
        run_recognition_retry_with(primary.clone(), vec![sideways, table_candidate()], None).await;
    assert_eq!(rasters.len(), 1, "only the recognition read ran");
    assert!(result.tables.is_empty());
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_confident_first_read_word_missing_from_the_upright_read_does_not_refuse_it() {
    // On an upside-down page the confident words of the first read are upside-down readings. ~keep
    let mut primary = garbled_primary(None);
    primary.ocr_elements.as_mut().unwrap()[0].confidence.recognition = 0.99;
    let result = retry(primary, vec![turned_read(TABLE_TEXT), table_candidate()]).await;
    assert_eq!(result.tables.len(), 1);
}

#[tokio::test]
async fn a_merged_page_with_a_content_word_no_evidence_explains_is_replaced_like_a_plain_one() {
    let mut primary = garbled_primary(Some(GARBLE));
    primary.content = format!("{} unexplained", primary.content);
    let result = retry(primary, vec![turned_read(TABLE_TEXT), table_candidate()]).await;
    assert_eq!(result.tables.len(), 1);
}

#[tokio::test]
async fn an_upright_read_that_is_not_a_table_is_used_as_text() {
    let primary = inverted_primary();
    let result = retry(primary, vec![turned_read(&prose_text()), prose()]).await;
    assert_eq!(
        result.content,
        prose_text(),
        "the upright text replaces the upside-down read"
    );
    assert!(result.tables.is_empty());
}

#[tokio::test]
async fn an_upright_prose_read_replaces_a_merged_garbled_first_read() {
    let result = retry(garbled_primary(Some(GARBLE)), vec![turned_read(&prose_text()), prose()]).await;
    assert_eq!(result.content, prose_text());
}

#[tokio::test]
async fn weak_words_do_not_refuse_an_upright_read_whose_mean_confidence_passes() {
    let mut read = prose();
    for word in words_of(&mut read).take(3) {
        word.confidence.recognition = 0.40;
    }
    let result = retry(inverted_primary(), vec![turned_read(&prose_text()), read]).await;
    assert_eq!(result.content, prose_text());
}

#[tokio::test]
async fn a_prose_read_with_a_low_mean_confidence_keeps_the_first_read() {
    let mut read = prose();
    read.metadata.additional.insert("mean_text_conf".into(), 40.into());
    let primary = inverted_primary();
    let result = retry(primary.clone(), vec![turned_read(&prose_text()), read]).await;
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_prose_read_whose_recognition_read_disagrees_keeps_the_first_read() {
    let primary = inverted_primary();
    let witness = turned_read("alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima");
    let result = retry(primary.clone(), vec![witness, prose()]).await;
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_recognition_read_that_agrees_on_more_than_half_of_the_prose_corroborates_it() {
    // 7 of the 12 upright tokens occur in the witness.
    let witness = turned_read("The tenant shall pay rent on the zzz zzz zzz zzz zzz");
    let result = retry(inverted_primary(), vec![witness, prose()]).await;
    assert_eq!(result.content, prose_text());
}

#[tokio::test]
async fn a_recognition_read_that_agrees_on_exactly_half_of_the_prose_keeps_the_first_read() {
    // 6 of the 12 upright tokens occur in the witness: not more than half.
    let witness = turned_read("The tenant shall pay rent on zzz zzz zzz zzz zzz zzz");
    let primary = inverted_primary();
    let result = retry(primary.clone(), vec![witness, prose()]).await;
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_prose_read_that_holds_an_inexact_table_is_not_read_as_text() {
    let mut read = prose();
    read.tables = vec![std::sync::Arc::new(crate::types::Table {
        cells: vec![
            vec!["The".into(), "tenant".into()],
            vec!["shall".into(), "pay".into()],
            vec!["rent".into(), "on".into()],
        ],
        bounding_box: Some(crate::types::BoundingBox {
            x0: 10.0,
            y0: 40.0,
            x1: 190.0,
            y1: 150.0,
        }),
        ..Default::default()
    })];
    let primary = inverted_primary();
    let result = retry(primary.clone(), vec![turned_read(&prose_text()), read]).await;
    assert!(result.tables.is_empty());
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_prose_read_with_a_content_word_no_evidence_explains_keeps_the_first_read() {
    let mut read = prose();
    read.content.push_str(" ghost");
    let witness = turned_read(&read.content.clone());
    let primary = inverted_primary();
    let result = retry(primary.clone(), vec![witness, read]).await;
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_prose_read_whose_content_is_in_another_order_than_its_evidence_keeps_the_first_read() {
    let mut read = prose();
    read.content = LINES.iter().rev().copied().collect::<Vec<_>>().join("\n");
    let witness = turned_read(&read.content.clone());
    let primary = inverted_primary();
    let result = retry(primary.clone(), vec![witness, read]).await;
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_prose_read_with_a_line_repeated_on_a_second_line_is_used_as_text() {
    let lines = [
        "The tenant shall pay",
        "rent on the first",
        "The tenant shall pay",
        "rent on the first",
    ];
    let read = prose_read(&lines, 0.95);
    let text = read.content.clone();
    let result = retry(inverted_primary(), vec![turned_read(&text), read]).await;
    assert_eq!(result.content, text);
}

#[tokio::test]
async fn a_grid_of_digits_is_not_read_as_prose() {
    let digits = ["4410 9021 7733 5128", "8842 1067 3359 7721", "6013 2284 9950 1476"];
    let read = prose_read(&digits, 0.95);
    let witness = turned_read(&read.content.clone());
    let primary = inverted_primary();
    let result = retry(primary.clone(), vec![witness, read]).await;
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_quarter_of_thin_boxes_does_not_refuse_a_prose_read_whose_median_box_is_text_sized() {
    let mut read = prose();
    for word in words_of(&mut read).take(4) {
        let (left, top, width, _) = word.geometry.to_aabb();
        word.geometry = crate::types::OcrBoundingGeometry::Rectangle {
            left,
            top,
            width,
            height: 3,
        };
    }
    let result = retry(inverted_primary(), vec![turned_read(&prose_text()), read]).await;
    assert_eq!(result.content, prose_text());
}

/// Runs the retry on a page of `side` by `side` pixels whose upright read has every word box `height` high.
/// Returns the text of the result and of the first read.
async fn retry_with_boxes(side: u32, height: u32) -> (String, String) {
    retry_with_box_heights(side, |_| height).await
}

/// Runs the retry on a page of `side` by `side` pixels whose upright read gives the word at each index the box
/// height `height_of` returns. Returns the text of the result and of the first read.
async fn retry_with_box_heights(side: u32, height_of: impl Fn(usize) -> u32) -> (String, String) {
    retry_on_page(side, side, height_of).await
}

/// Runs the retry on a page of `page_width` by `page_height` pixels whose upright read gives the word at each
/// index the box height `height_of` returns. Returns the text of the result and of the first read.
async fn retry_on_page(page_width: u32, page_height: u32, height_of: impl Fn(usize) -> u32) -> (String, String) {
    let set_side = |document: &mut ExtractedDocument| {
        let metadata = &mut document.metadata.additional;
        metadata.insert(
            crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(),
            page_width.into(),
        );
        metadata.insert(
            crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(),
            page_height.into(),
        );
    };
    let mut read = prose();
    for (index, word) in words_of(&mut read).enumerate() {
        let (left, top, width, _) = word.geometry.to_aabb();
        word.geometry = crate::types::OcrBoundingGeometry::Rectangle {
            left,
            top,
            width,
            height: height_of(index),
        };
    }
    let mut primary = inverted_primary();
    let mut witness = turned_read(&prose_text());
    set_side(&mut read);
    set_side(&mut primary);
    set_side(&mut witness);
    let result = retry(primary.clone(), vec![witness, read]).await;
    (result.content, primary.content)
}

#[tokio::test]
async fn a_median_box_under_a_three_hundredth_of_the_page_keeps_the_first_read() {
    // On a page 3000 pixels wide the floor is 10 pixels.
    let (content, first) = retry_with_boxes(3000, 9).await;
    assert_eq!(content, first);
}

#[tokio::test]
async fn a_median_box_at_a_three_hundredth_of_the_page_is_text_sized() {
    let (content, _) = retry_with_boxes(3000, 10).await;
    assert_eq!(content, prose_text());
}

#[tokio::test]
async fn boxes_without_height_are_refused_before_the_size_of_the_text_is_judged() {
    // The word check refuses a box of height 0, whatever the size of the page.
    let (content, first) = retry_with_boxes(200, 0).await;
    assert_eq!(content, first);
}

#[tokio::test]
async fn one_pixel_boxes_are_text_sized_on_a_page_under_300_pixels() {
    let (content, _) = retry_with_boxes(200, 1).await;
    assert_eq!(content, prose_text());
}

#[tokio::test]
async fn a_quarter_of_thin_boxes_on_a_large_page_does_not_refuse_a_median_box_at_the_floor() {
    // On a page 3000 pixels wide the floor is 10 pixels. Three of the twelve boxes lie under it, so the smallest
    // box is under the floor and the median box is not.
    let (content, _) = retry_with_box_heights(3000, |index| if index < 3 { 3 } else { 12 }).await;
    assert_eq!(content, prose_text());
}

#[tokio::test]
async fn a_majority_of_thin_boxes_on_a_large_page_keeps_the_first_read() {
    // Seven of the twelve boxes lie under the floor, so the median box does too.
    let (content, first) = retry_with_box_heights(3000, |index| if index < 7 { 3 } else { 12 }).await;
    assert_eq!(content, first);
}

#[tokio::test]
async fn the_longer_side_of_a_landscape_page_sets_the_size_floor() {
    // On a page 3000 pixels wide and 200 high the floor is 10 pixels, from the width. The shorter side would give 0.
    let (content, first) = retry_on_page(3000, 200, |_| 9).await;
    assert_eq!(content, first);
    let (content, _) = retry_on_page(3000, 200, |_| 10).await;
    assert_eq!(content, prose_text());
}

#[tokio::test]
async fn the_longer_side_of_a_portrait_page_sets_the_size_floor() {
    // On a page 200 pixels wide and 3000 high the floor is 10 pixels, from the height. The shorter side would give 0.
    let (content, first) = retry_on_page(200, 3000, |_| 9).await;
    assert_eq!(content, first);
    let (content, _) = retry_on_page(200, 3000, |_| 10).await;
    assert_eq!(content, prose_text());
}

/// A read of three lines of four words whose first `lettered` words carry a letter and whose other words are digits.
fn read_with_lettered_words(lettered: usize) -> ExtractedDocument {
    let words = [
        "The", "tenant", "shall", "pay", "rent", "on", "the", "first", "day", "of", "each", "month",
    ];
    let digits = [
        "4410", "9021", "7733", "5128", "8842", "1067", "3359", "7721", "6013", "2284", "9950", "1476",
    ];
    let tokens: Vec<&str> = (0..12)
        .map(|index| if index < lettered { words[index] } else { digits[index] })
        .collect();
    let lines: Vec<String> = tokens.chunks(4).map(|line| line.join(" ")).collect();
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    prose_read(&lines, 0.95)
}

#[tokio::test]
async fn a_read_where_exactly_half_of_the_words_carry_a_letter_is_used_as_text() {
    let read = read_with_lettered_words(6);
    let text = read.content.clone();
    let result = retry(inverted_primary(), vec![turned_read(&text), read]).await;
    assert_eq!(result.content, text);
}

#[tokio::test]
async fn a_read_where_fewer_than_half_of_the_words_carry_a_letter_keeps_the_first_read() {
    let read = read_with_lettered_words(5);
    let witness = turned_read(&read.content.clone());
    let primary = inverted_primary();
    let result = retry(primary.clone(), vec![witness, read]).await;
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_read_that_is_mostly_single_letters_keeps_the_first_read() {
    // Twenty-four one-letter words: every word is short, which is fragmented noise, and the mean confidence passes.
    let letters = ["A B C D E F G H", "I J K L M N O P", "Q R S T U V W X"];
    let read = prose_read(&letters, 0.95);
    let witness = turned_read(&read.content.clone());
    let primary = inverted_primary();
    let result = retry(primary.clone(), vec![witness, read]).await;
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_prose_page_turned_but_not_down_never_reads_the_half_turn() {
    let mut sideways = turned_read(&prose_text());
    sideways
        .metadata
        .additional
        .remove(OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY);
    let primary = inverted_primary();
    let (result, rasters, _) = run_recognition_retry_with(primary.clone(), vec![sideways, prose()], None).await;
    assert_eq!(rasters.len(), 1, "only the recognition read ran");
    assert_eq!(result.content, primary.content);
}

/// The first read of an upside-down table page: its garbled words formed a table of their own.
fn garbage_table_primary() -> ExtractedDocument {
    let mut primary = inverted_primary();
    primary.tables = vec![std::sync::Arc::new(crate::types::Table {
        cells: vec![vec!["zzq".into(), "xkv".into()], vec!["qzx".into(), "vkz".into()]],
        bounding_box: Some(crate::types::BoundingBox {
            x0: 20.0,
            y0: 40.0,
            x1: 180.0,
            y1: 160.0,
        }),
        ..Default::default()
    })];
    primary
}

#[tokio::test]
async fn a_page_proven_down_whose_first_read_formed_a_garbage_table_is_replaced_by_its_upright_table() {
    let result = retry(
        garbage_table_primary(),
        vec![turned_read(TABLE_TEXT), table_candidate()],
    )
    .await;
    assert_eq!(result.tables.len(), 1);
    assert_eq!(
        result.tables[0].cells[0],
        vec!["Cash 100".to_owned(), "31,290".to_owned()]
    );
    assert_eq!(result.content, TABLE_TEXT);
}

#[tokio::test]
async fn a_page_proven_down_whose_first_read_formed_a_garbage_table_is_replaced_by_its_upright_prose() {
    let result = retry(garbage_table_primary(), vec![turned_read(&prose_text()), prose()]).await;
    assert!(result.tables.is_empty());
    assert_eq!(result.content, prose_text());
}

#[tokio::test]
async fn a_garbage_table_page_whose_upright_table_is_inexact_keeps_its_first_read() {
    let mut broken = table_candidate();
    std::sync::Arc::make_mut(&mut broken.tables[0]).cells[0][1] = "31,299".into();
    let primary = garbage_table_primary();
    let result = retry(primary.clone(), vec![turned_read(TABLE_TEXT), broken]).await;
    assert_eq!(result.tables.len(), 1);
    assert_eq!(result.tables[0].cells, primary.tables[0].cells);
    assert_eq!(result.content, primary.content);
}

#[tokio::test]
async fn a_table_page_turned_but_not_down_never_reads_the_half_turn() {
    let mut sideways = turned_read(TABLE_TEXT);
    sideways
        .metadata
        .additional
        .remove(OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY);
    let primary = garbage_table_primary();
    let (result, rasters, _) =
        run_recognition_retry_with(primary.clone(), vec![sideways, table_candidate()], None).await;
    assert_eq!(rasters.len(), 1, "only the recognition read ran");
    assert_eq!(result.tables.len(), 1);
    assert_eq!(result.tables[0].cells, primary.tables[0].cells);
}

/// `primary` with a confident first-read word `Caption` in place of its first word.
fn with_confident_caption(mut primary: ExtractedDocument) -> ExtractedDocument {
    let first = primary.ocr_elements.as_mut().unwrap().first_mut().unwrap();
    let replaced = std::mem::replace(&mut first.text, "Caption".into());
    first.confidence.recognition = 0.99;
    primary.content = if primary.content.contains(&replaced) {
        primary.content.replacen(&replaced, "Caption", 1)
    } else {
        format!("Caption {}", primary.content)
    };
    primary
}

#[tokio::test]
async fn an_upright_prose_read_without_a_confident_first_read_word_keeps_the_first_read() {
    let primary = with_confident_caption(garbled_primary(None));
    let result = retry(primary.clone(), vec![turned_read(&prose_text()), prose()]).await;
    assert_eq!(result.content, primary.content);
    assert!(result.content.starts_with("Caption"));
}

#[tokio::test]
async fn an_upright_prose_read_holding_a_confident_first_read_word_replaces_the_first_read() {
    let lines = ["Caption shall pay", LINES[1], LINES[2]];
    let text = lines.join("\n");
    let primary = with_confident_caption(garbled_primary(None));
    let result = retry(primary, vec![turned_read(&text), prose_read(&lines, 0.95)]).await;
    assert_eq!(result.content, text);
}

#[tokio::test]
async fn an_upright_table_read_without_a_confident_first_read_word_keeps_a_table_bearing_first_read() {
    let primary = with_confident_caption(garbage_table_primary());
    let result = retry(primary.clone(), vec![turned_read(TABLE_TEXT), table_candidate()]).await;
    assert_eq!(result.content, primary.content);
    assert_eq!(result.tables[0].cells, primary.tables[0].cells);
}

#[tokio::test]
async fn an_upright_prose_read_without_a_confident_first_read_word_keeps_a_table_bearing_first_read() {
    let primary = with_confident_caption(garbage_table_primary());
    let result = retry(primary.clone(), vec![turned_read(&prose_text()), prose()]).await;
    assert_eq!(result.content, primary.content);
}
