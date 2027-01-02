use super::*;
use crate::core::config::OcrConfig;
use crate::hocr_attributes::{HOCR_LINE_FONT_SIZES_ATTRIBUTE, HOCR_LINE_X_HEIGHTS_ATTRIBUTE};
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use crate::security::SecurityLimits;
use crate::types::OcrConfidence;
use crate::types::ProcessingWarning;
use crate::types::extraction::BoundingBox;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement, OcrWordBox};
use std::sync::{Arc, Mutex};

type LineSpec<'a> = (&'a str, [u32; 4], &'a [(&'a str, [u32; 4])]);
type OwnedLineSpec = (String, [u32; 4], Vec<(String, [u32; 4])>);

fn merge(primary: &mut ExtractedDocument, candidate: &ExtractedDocument, keep_first: bool) -> bool {
    super::merge(primary, candidate, None, keep_first, MergeMode::Replace)
}

fn apply_changes(primary: &mut ExtractedDocument, lines: &[TextLine], changes: &[LineChange], new_lines: &[NewLine]) {
    apply::apply_changes(primary, lines, changes, new_lines, MergeMode::Replace);
}

fn element(text: &str, bounds: [u32; 4], level: OcrElementLevel) -> OcrElement {
    let [left, top, right, bottom] = bounds;
    OcrElement {
        text: text.to_owned(),
        geometry: OcrBoundingGeometry::Rectangle {
            left,
            top,
            width: right.saturating_sub(left),
            height: bottom.saturating_sub(top),
        },
        confidence: OcrConfidence {
            detection: None,
            recognition: 0.9,
        },
        level,
        rotation: None,
        page_number: 1,
        parent_id: None,
        backend_metadata: Default::default(),
    }
}

fn word(text: &str, bounds: [u32; 4]) -> OcrElement {
    element(text, bounds, OcrElementLevel::Word)
}

fn line(text: &str, bounds: [u32; 4]) -> OcrElement {
    element(text, bounds, OcrElementLevel::Line)
}

/// One OCR line with its word boxes, as the Tesseract backend returns them.
fn document(lines: &[LineSpec]) -> ExtractedDocument {
    let owned: Vec<OwnedLineSpec> = lines
        .iter()
        .map(|(text, bounds, words)| {
            (
                (*text).to_owned(),
                *bounds,
                words
                    .iter()
                    .map(|(word, bounds)| ((*word).to_owned(), *bounds))
                    .collect(),
            )
        })
        .collect();
    document_owned(&owned)
}

fn document_owned(lines: &[OwnedLineSpec]) -> ExtractedDocument {
    let mut elements = Vec::new();
    for (text, bounds, _) in lines {
        elements.push(line(text, *bounds));
    }
    for (_, _, words) in lines {
        for (text, bounds) in words {
            elements.push(word(text, *bounds));
        }
    }
    let mut internal = InternalDocument::new("ocr");
    for (text, bounds, _) in lines {
        let mut element = InternalElement::text(
            ElementKind::OcrText {
                level: OcrElementLevel::Block,
            },
            text.clone(),
            0,
        );
        element.bbox = Some(BoundingBox {
            x0: f64::from(bounds[0]),
            y0: f64::from(bounds[1]),
            x1: f64::from(bounds[2]),
            y1: f64::from(bounds[3]),
        });
        internal.push_element(element);
    }
    let content = crate::rendering::render_plain(&internal);
    ExtractedDocument {
        content,
        ocr_elements: elements,
        ocr_internal_document: Some(internal),
        ..Default::default()
    }
}

fn words_of(document: &ExtractedDocument) -> Vec<&str> {
    document
        .ocr_elements
        .iter()
        .filter(|element| element.level == OcrElementLevel::Word)
        .map(|element| element.text.as_str())
        .collect()
}

fn with_recognition_confidence(mut document: ExtractedDocument, recognition: f64) -> ExtractedDocument {
    for element in &mut document.ocr_elements {
        if element.level == OcrElementLevel::Word {
            element.confidence.recognition = recognition;
        }
    }
    document
}

fn with_raster_frame(mut document: ExtractedDocument, width: u32, height: u32) -> ExtractedDocument {
    use crate::ocr_metadata_keys::{OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY};
    let additional = &mut document.metadata.additional;
    additional.insert(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(), width.into());
    additional.insert(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(), height.into());
    document
}

#[test]
fn merges_words_missing_from_the_default_read_without_losing_or_duplicating_words() {
    let mut primary = document(&[(
        "alpha bravo delta",
        [10, 10, 300, 40],
        &[
            ("alpha", [10, 10, 70, 40]),
            ("bravo", [80, 10, 140, 40]),
            ("delta", [230, 10, 300, 40]),
        ],
    )]);
    let candidate = document(&[(
        "alpha bravo charlie delta",
        [10, 10, 300, 40],
        &[
            ("alpha", [10, 10, 70, 40]),
            ("bravo", [80, 10, 140, 40]),
            ("charlie", [150, 10, 220, 40]),
            ("delta", [230, 10, 300, 40]),
        ],
    )]);
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "alpha bravo charlie delta");
    assert_eq!(
        words_of(&primary),
        ["alpha", "bravo", "charlie", "delta"],
        "every default word stays once and the missing word is added once"
    );
    let internal = primary.ocr_internal_document.as_ref().unwrap();
    assert_eq!(internal.elements[0].text, "alpha bravo charlie delta");
}

#[test]
fn a_second_read_at_another_raster_scale_matches_its_lines_in_place() {
    let mut primary = with_raster_frame(
        document(&[(
            "alpha bravo",
            [100, 100, 400, 140],
            &[("alpha", [100, 100, 200, 140]), ("bravo", [250, 100, 400, 140])],
        )]),
        1000,
        500,
    );
    let candidate = with_raster_frame(
        document(&[(
            "alpha bravo",
            [20, 20, 80, 28],
            &[("alpha", [20, 20, 40, 28]), ("bravo", [50, 20, 80, 28])],
        )]),
        200,
        100,
    );
    let original_content = primary.content.clone();
    let original_words: Vec<String> = words_of(&primary).into_iter().map(str::to_owned).collect();
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, original_content);
    assert_eq!(words_of(&primary), original_words);
}

#[test]
fn a_distant_framed_line_only_the_second_read_has_is_added() {
    let mut primary = with_raster_frame(
        document(&[("alpha", [100, 100, 200, 140], &[("alpha", [100, 100, 200, 140])])]),
        1000,
        500,
    );
    let candidate = with_raster_frame(
        document(&[("alpha", [20, 80, 40, 90], &[("alpha", [20, 80, 40, 90])])]),
        200,
        100,
    );
    assert!(merge(&mut primary, &candidate, false));
    let mut words = words_of(&primary);
    words.sort_unstable();
    assert_eq!(words, ["alpha", "alpha"]);
    assert_eq!(
        primary.content.lines().filter(|line| !line.trim().is_empty()).count(),
        2,
        "{}",
        primary.content
    );
}

#[test]
fn a_new_line_keeps_unique_words_that_overlap_an_existing_word_box() {
    let mut primary = document(&[("merged", [10, 10, 100, 40], &[("merged", [10, 10, 100, 40])])]);
    let candidate = document(&[(
        "unique wide",
        [10, 10, 400, 40],
        &[("unique", [10, 10, 100, 40]), ("wide", [300, 10, 400, 40])],
    )]);
    assert!(merge(&mut primary, &candidate, false));
    let mut words = words_of(&primary);
    words.sort_unstable();
    assert_eq!(words, ["merged", "unique", "wide"]);
}

fn framed_scale_reads() -> (ExtractedDocument, ExtractedDocument) {
    let primary_line: LineSpec<'_> = (
        "alpha alpha",
        [100, 100, 400, 140],
        &[("alpha", [100, 100, 200, 140]), ("alpha", [220, 100, 360, 140])],
    );
    let primary = with_word_lines(document(&[primary_line]), &[primary_line]);
    let candidate = with_raster_frame(
        document(&[(
            "alpha alpha bravo",
            [20, 20, 80, 28],
            &[
                ("alpha", [20, 20, 40, 28]),
                ("alpha", [46, 20, 72, 28]),
                ("bravo", [74, 20, 80, 28]),
            ],
        )]),
        200,
        100,
    );
    (primary, candidate)
}

#[tokio::test]
async fn a_framed_scale_fit_adds_a_missing_word_when_no_anchor_remains() {
    let (primary, candidate) = framed_scale_reads();
    let mut legacy = primary.clone();
    assert!(merge(&mut legacy, &candidate, false));
    let candidate = with_raster_frame(candidate, 1000, 500);
    let read = OcrPageRead {
        document: candidate,
        processed_size: Some((200, 100)),
        psm: None,
    };
    let typed = reread_if_eligible(None, Some(OcrConfig::default()), primary, |_| async { Ok(read) })
        .await
        .expect("typed OCR reread succeeds");
    assert_eq!(typed.content, "alpha alpha bravo");
    let geometry = |document: &ExtractedDocument| {
        document
            .ocr_elements
            .iter()
            .map(|element| element.geometry.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(geometry(&typed), geometry(&legacy));
    let bravo = typed
        .ocr_elements
        .iter()
        .find(|element| element.level == OcrElementLevel::Word && element.text == "bravo")
        .expect("the missing word is emitted");
    assert_eq!(
        bravo.geometry,
        OcrBoundingGeometry::Rectangle {
            left: 370,
            top: 100,
            width: 30,
            height: 40,
        }
    );
}

async fn check_native_frame_with_conflicting_metadata(native_primary: bool) {
    let (mut primary, mut candidate) = framed_scale_reads();
    let wrapper_size = if native_primary {
        primary = with_raster_frame(primary, 200, 100);
        primary.ocr_read_receipt = Some(OcrReadReceipt {
            processed_size: Some((1000, 500)),
            ..Default::default()
        });
        (200, 100)
    } else {
        candidate = with_raster_frame(candidate, 1000, 500);
        candidate.ocr_read_receipt = Some(OcrReadReceipt {
            processed_size: Some((200, 100)),
            ..Default::default()
        });
        (1000, 500)
    };
    let public_metadata = primary.metadata.additional.clone();
    let primary_receipt = primary.ocr_read_receipt;
    let read = OcrPageRead {
        document: candidate,
        processed_size: Some(wrapper_size),
        psm: None,
    };
    let selected = reread_if_eligible(None, Some(OcrConfig::default()), primary, |_| async { Ok(read) })
        .await
        .expect("the reread returns the selected document");

    assert_eq!(
        selected.content, "alpha alpha bravo",
        "native primary: {native_primary}"
    );
    assert_eq!(selected.metadata.additional, public_metadata);
    assert_eq!(selected.ocr_read_receipt, primary_receipt);
    let bravo = selected
        .ocr_elements
        .iter()
        .find(|element| element.level == OcrElementLevel::Word && element.text == "bravo")
        .expect("the missing word is emitted");
    assert_eq!(bravo.geometry, word("bravo", [370, 100, 400, 140]).geometry);
    let lines = word_lines_of(&selected);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].len(), 3);
    assert_eq!(lines[0][2], word_box("bravo", [370, 100, 400, 140]));
}

#[tokio::test]
async fn the_selected_native_primary_frame_wins_over_public_dimensions() {
    check_native_frame_with_conflicting_metadata(true).await;
}

#[tokio::test]
async fn the_native_reread_frame_wins_over_wrapper_and_public_dimensions() {
    check_native_frame_with_conflicting_metadata(false).await;
}

#[test]
fn a_native_read_without_a_usable_frame_does_not_inherit_public_dimensions() {
    for processed_size in [None, Some((200, 0))] {
        let mut read = with_raster_frame(ExtractedDocument::default(), 1000, 500);
        read.ocr_read_receipt = Some(OcrReadReceipt {
            processed_size,
            ..Default::default()
        });
        assert_eq!(raster_size(&read, Some((200, 100))), None);
    }
}

#[test]
fn a_garbled_reread_of_existing_words_adds_no_new_line() {
    let mut primary = with_raster_frame(
        document(&[
            ("alpha", [100, 100, 200, 140], &[("alpha", [100, 100, 200, 140])]),
            (
                "Field lights",
                [400, 100, 600, 140],
                &[("Field", [400, 100, 500, 140]), ("lights", [510, 100, 600, 140])],
            ),
        ]),
        1000,
        500,
    );
    let candidate = with_raster_frame(
        document(&[
            ("alpha", [100, 100, 200, 140], &[("alpha", [100, 100, 200, 140])]),
            (
                "Fieldilightsrertrtrrrre",
                [400, 100, 600, 140],
                &[("Fieldilightsrertrtrrrre", [400, 100, 600, 140])],
            ),
        ]),
        1000,
        500,
    );
    let original_content = primary.content.clone();
    let original_words: Vec<String> = words_of(&primary).into_iter().map(str::to_owned).collect();
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, original_content);
    assert_eq!(words_of(&primary), original_words);
}

const PROBE_ROW: LineSpec<'static> = (
    "Tree planting 97 623,093",
    [100, 100, 900, 130],
    &[
        ("Tree", [100, 100, 170, 130]),
        ("planting", [180, 100, 320, 130]),
        ("97", [620, 100, 660, 130]),
        ("623,093", [780, 100, 900, 130]),
    ],
);

#[test]
fn a_split_row_on_a_second_read_adds_no_duplicate_line() {
    let mut primary = with_raster_frame(document(&[PROBE_ROW]), 1000, 1000);
    let candidate = with_raster_frame(
        document(&[
            (
                "Tree planting",
                [100, 100, 320, 130],
                &[("Tree", [100, 100, 170, 130]), ("planting", [180, 100, 320, 130])],
            ),
            (
                "97 623,093",
                [620, 100, 900, 130],
                &[("97", [620, 100, 660, 130]), ("623,093", [780, 100, 900, 130])],
            ),
        ]),
        1000,
        1000,
    );
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "Tree planting 97 623,093");
}

#[test]
fn a_misread_label_on_a_second_read_adds_no_duplicate_line() {
    let mut primary = with_raster_frame(document(&[PROBE_ROW]), 1000, 1000);
    let candidate = with_raster_frame(
        document(&[(
            "Treeplamtirg",
            [100, 100, 320, 130],
            &[("Treeplamtirg", [100, 100, 320, 130])],
        )]),
        1000,
        1000,
    );
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "Tree planting 97 623,093");
}

#[test]
fn a_repeated_number_on_the_next_row_is_still_added() {
    let mut primary = document(&[(
        "prior row 97",
        [100, 100, 700, 130],
        &[
            ("prior", [100, 100, 200, 130]),
            ("row", [220, 100, 300, 130]),
            ("97", [600, 100, 640, 130]),
        ],
    )]);
    let candidate = document(&[
        (
            "prior row 97",
            [100, 100, 700, 130],
            &[
                ("prior", [100, 100, 200, 130]),
                ("row", [220, 100, 300, 130]),
                ("97", [600, 100, 640, 130]),
            ],
        ),
        (
            "97 623,093",
            [600, 140, 900, 170],
            &[("97", [600, 140, 640, 170]), ("623,093", [780, 140, 900, 170])],
        ),
    ]);
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "prior row 97\n\n97 623,093");
}

#[test]
fn a_better_retry_reading_replaces_a_misread_table_cell() {
    use crate::types::Table;
    use std::sync::Arc;
    let mut primary = document(&[(
        "Transfers tn",
        [362, 1128, 558, 1156],
        &[("Transfers", [362, 1128, 517, 1156]), ("tn", [532, 1128, 558, 1156])],
    )]);
    primary.content = "| Transfers tn | 3,250,000 |\n| --- | --- |\n| Total | 1 |".to_owned();
    let mut table = Table {
        cells: vec![
            vec!["Transfers tn".to_owned(), "3,250,000".to_owned()],
            vec!["Total".to_owned(), "1".to_owned()],
        ],
        page_number: 1,
        has_header: true,
        ..Default::default()
    };
    table.columns = Some(table.cells[0].clone());
    primary.tables = vec![Arc::new(table)];
    let candidate = with_recognition_confidence(
        document(&[(
            "Transfers In",
            [362, 1128, 558, 1156],
            &[("Transfers", [362, 1128, 517, 1156]), ("In", [532, 1128, 558, 1156])],
        )]),
        0.99,
    );
    for element in &mut primary.ocr_elements {
        if element.level == OcrElementLevel::Word {
            element.confidence.recognition = 0.5;
        }
    }
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(
        primary.content.matches("Transfers In").count(),
        1,
        "{}",
        primary.content
    );
    assert!(!primary.content.contains("Transfers tn"), "{}", primary.content);
    assert_eq!(primary.tables[0].cells[0][0], "Transfers In");
    assert_eq!(primary.tables[0].columns.as_ref().unwrap()[0], "Transfers In");
    assert_eq!(
        primary
            .ocr_elements
            .iter()
            .filter(|element| element.level == OcrElementLevel::Word)
            .map(|element| element.text.as_str())
            .collect::<Vec<_>>(),
        ["Transfers", "In"]
    );
}

#[test]
fn an_unmatched_second_read_better_word_does_not_replace_a_non_table_word() {
    let mut primary = with_recognition_confidence(
        document(&[("ranber", [10, 10, 70, 40], &[("ranber", [10, 10, 70, 40])])]),
        0.3,
    );
    let candidate = with_recognition_confidence(
        document(&[("number", [10, 10, 72, 40], &[("number", [10, 10, 72, 40])])]),
        0.9,
    );
    assert!(merge(&mut primary, &candidate, false));
    assert!(words_of(&primary).contains(&"ranber"), "{:?}", words_of(&primary));
    assert!(words_of(&primary).contains(&"number"), "{:?}", words_of(&primary));
}

#[test]
fn duplicate_second_read_replacements_collapse_to_the_best_word() {
    use crate::types::Table;
    use std::sync::Arc;
    let mut primary = document(&[("tn", [10, 10, 70, 40], &[("tn", [10, 10, 70, 40])])]);
    primary.content = "| tn |\n| --- |\n| Total |".to_owned();
    let mut table = Table {
        cells: vec![vec!["tn".to_owned()], vec!["Total".to_owned()]],
        page_number: 1,
        has_header: true,
        ..Default::default()
    };
    table.columns = Some(table.cells[0].clone());
    primary.tables = vec![Arc::new(table)];
    for element in &mut primary.ocr_elements {
        if element.level == OcrElementLevel::Word {
            element.confidence.recognition = 0.4;
        }
    }
    let mut candidate = document(&[
        ("In", [10, 10, 70, 40], &[("In", [10, 10, 70, 40])]),
        ("1n", [12, 10, 72, 40], &[("1n", [12, 10, 72, 40])]),
    ]);
    for element in &mut candidate.ocr_elements {
        if element.level == OcrElementLevel::Word {
            element.confidence.recognition = if element.text == "In" { 0.99 } else { 0.8 };
        }
    }
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "| In |\n| --- |\n| Total |");
    assert_eq!(primary.tables[0].cells[0][0], "In");
    assert_eq!(primary.tables[0].columns.as_ref().unwrap()[0], "In");
    assert_eq!(words_of(&primary), ["In"]);
}

#[test]
fn a_confident_misread_does_not_replace_a_table_cell_right_word() {
    use crate::types::Table;
    use std::sync::Arc;
    let mut primary = document(&[(
        "Roof inspection",
        [100, 100, 400, 140],
        &[("Roof", [100, 100, 180, 140]), ("inspection", [190, 100, 400, 140])],
    )]);
    primary.content = "| Roof inspection | 1174781693 |\n| --- | --- |".to_owned();
    let mut table = Table {
        cells: vec![vec!["Roof inspection".to_owned(), "1174781693".to_owned()]],
        page_number: 1,
        has_header: true,
        ..Default::default()
    };
    table.columns = Some(table.cells[0].clone());
    primary.tables = vec![Arc::new(table)];
    for element in &mut primary.ocr_elements {
        if element.level == OcrElementLevel::Word {
            element.confidence.recognition = 0.7009;
        }
    }
    let candidate = with_recognition_confidence(
        document(&[(
            "Raof inspection",
            [100, 100, 400, 140],
            &[("Raof", [100, 100, 180, 140]), ("inspection", [190, 100, 400, 140])],
        )]),
        0.9190,
    );
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "| Roof inspection | 1174781693 |\n| --- | --- |");
    assert_eq!(primary.tables[0].cells[0][0], "Roof inspection");
    assert_eq!(words_of(&primary), ["Roof", "inspection"]);
}

#[test]
fn a_retry_word_beats_a_low_confidence_misreading() {
    let mut primary = with_recognition_confidence(
        document(&[(
            "resewes gamma",
            [10, 10, 300, 40],
            &[("resewes", [10, 10, 100, 40]), ("gamma", [110, 10, 200, 40])],
        )]),
        0.0,
    );
    let candidate = with_recognition_confidence(
        document(&[(
            "reviewer gamma",
            [10, 10, 300, 40],
            &[("reviewer", [10, 10, 100, 40]), ("gamma", [110, 10, 200, 40])],
        )]),
        0.4,
    );
    assert!(merge(&mut primary, &candidate, false));
    assert!(words_of(&primary).contains(&"reviewer"), "{:?}", words_of(&primary));
}

#[test]
fn a_tiny_confidence_edge_over_a_low_confidence_word_keeps_the_default_word() {
    let mut primary = with_recognition_confidence(
        document(&[(
            "resewes gamma",
            [10, 10, 300, 40],
            &[("resewes", [10, 10, 100, 40]), ("gamma", [110, 10, 200, 40])],
        )]),
        0.5,
    );
    let candidate = with_recognition_confidence(
        document(&[(
            "reviewer gamma",
            [10, 10, 300, 40],
            &[("reviewer", [10, 10, 100, 40]), ("gamma", [110, 10, 200, 40])],
        )]),
        0.5001,
    );
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(words_of(&primary), ["resewes", "gamma"]);
}

#[test]
fn a_slightly_more_confident_misread_keeps_the_default_word() {
    let mut primary = with_recognition_confidence(
        document(&[(
            "Harbor lights",
            [10, 10, 300, 40],
            &[("Harbor", [10, 10, 140, 40]), ("lights", [150, 10, 300, 40])],
        )]),
        0.62,
    );
    let candidate = with_recognition_confidence(
        document(&[(
            "Harhor lights",
            [10, 10, 300, 40],
            &[("Harhor", [10, 10, 140, 40]), ("lights", [150, 10, 300, 40])],
        )]),
        0.91,
    );
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "Harbor lights");
    assert_eq!(words_of(&primary), ["Harbor", "lights"]);
}

#[test]
fn a_noise_dominated_second_read_adds_no_fragments() {
    let mut primary = document(&[(
        "Annual report of the city library",
        [50, 50, 500, 80],
        &[
            ("Annual", [50, 50, 130, 80]),
            ("report", [140, 50, 230, 80]),
            ("of", [240, 50, 280, 80]),
            ("the", [290, 50, 330, 80]),
            ("city", [340, 50, 400, 80]),
            ("library", [410, 50, 500, 80]),
        ],
    )]);
    let fragments = ["ia", "P33", "3;", "ae", "ian,", "ree", "gel", "as"];
    let lines: Vec<OwnedLineSpec> = (0..40)
        .map(|index| {
            let text = fragments[index % fragments.len()].to_owned();
            let top = 100 + index as u32 * 30;
            let word_bounds = [50, top, 90, top + 20];
            let line_text = text.clone();
            (line_text, [50, top, 90, top + 20], vec![(text, word_bounds)])
        })
        .collect();
    let candidate = with_recognition_confidence(document_owned(&lines), 0.2);
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "Annual report of the city library");
    assert_eq!(words_of(&primary), ["Annual", "report", "of", "the", "city", "library"]);
}

#[test]
fn an_expanded_fragmented_second_read_of_single_word_lines_is_noise_without_low_confidence() {
    let primary = document(&[(
        "Annual report of the city library",
        [50, 50, 500, 80],
        &[
            ("Annual", [50, 50, 130, 80]),
            ("report", [140, 50, 230, 80]),
            ("of", [240, 50, 280, 80]),
            ("the", [290, 50, 330, 80]),
            ("city", [340, 50, 400, 80]),
            ("library", [410, 50, 500, 80]),
        ],
    )]);
    let lines: Vec<OwnedLineSpec> = (0..24)
        .map(|index| {
            let text = "ab".to_owned();
            let top = 100 + index as u32 * 30;
            (
                text.clone(),
                [50, top, 90, top + 20],
                vec![(text, [50, top, 90, top + 20])],
            )
        })
        .collect();
    let candidate = with_recognition_confidence(document_owned(&lines), 0.9);
    let primary_lines = build_lines(&primary.ocr_elements, false);
    let candidate_lines = build_lines(&candidate.ocr_elements, true);
    assert!(
        candidate_read_is_noise_dominated(&primary_lines, &candidate_lines),
        "24 confident short single-word lines against 6 primary words are noise"
    );
}

#[test]
fn a_real_second_read_word_survives_beside_dropped_noise_fragments() {
    let mut primary = with_recognition_confidence(
        document(&[(
            "alpha bravo",
            [10, 10, 300, 40],
            &[("alpha", [10, 10, 70, 40]), ("bravo", [80, 10, 140, 40])],
        )]),
        0.7,
    );
    let mut candidate = document(&[
        (
            "alpha bravo charlie",
            [10, 10, 300, 40],
            &[
                ("alpha", [10, 10, 70, 40]),
                ("bravo", [80, 10, 140, 40]),
                ("charlie", [150, 10, 240, 40]),
            ],
        ),
        ("ia", [10, 200, 30, 220], &[("ia", [10, 200, 30, 220])]),
    ]);
    for element in &mut candidate.ocr_elements {
        if element.text == "ia" {
            element.confidence.recognition = 0.2;
        }
    }
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "alpha bravo charlie");
    assert_eq!(words_of(&primary), ["alpha", "bravo", "charlie"]);
}

#[test]
fn a_corroborated_retry_word_replaces_a_misread_repeated_word() {
    let mut primary = document(&[
        (
            "number alpha",
            [10, 10, 300, 40],
            &[("number", [10, 10, 100, 40]), ("alpha", [110, 10, 200, 40])],
        ),
        (
            "number beta",
            [10, 60, 300, 90],
            &[("number", [10, 60, 100, 90]), ("beta", [110, 60, 200, 90])],
        ),
        (
            "numbcr gamma",
            [10, 110, 300, 140],
            &[("numbcr", [10, 110, 100, 140]), ("gamma", [110, 110, 200, 140])],
        ),
    ]);
    for element in &mut primary.ocr_elements {
        if element.level == OcrElementLevel::Word {
            element.confidence.recognition = if element.text == "numbcr" { 0.6 } else { 0.9 };
        }
    }
    let mut candidate = document(&[
        (
            "number alpha",
            [10, 10, 300, 40],
            &[("number", [10, 10, 100, 40]), ("alpha", [110, 10, 200, 40])],
        ),
        (
            "number beta",
            [10, 60, 300, 90],
            &[("number", [10, 60, 100, 90]), ("beta", [110, 60, 200, 90])],
        ),
        (
            "number gamma",
            [10, 110, 300, 140],
            &[("number", [10, 110, 100, 140]), ("gamma", [110, 110, 200, 140])],
        ),
    ]);
    for element in &mut candidate.ocr_elements {
        if element.level == OcrElementLevel::Word && element.text == "number" {
            element.confidence.recognition = 0.75;
        }
    }
    assert!(merge(&mut primary, &candidate, false));
    assert!(!primary.content.contains("numbcr"), "{}", primary.content);
    assert_eq!(
        primary.content.lines().filter(|line| !line.trim().is_empty()).count(),
        3
    );
    assert_eq!(words_of(&primary).iter().filter(|word| **word == "number").count(), 3);
    assert_eq!(
        words_of(&primary),
        ["number", "alpha", "number", "beta", "number", "gamma"]
    );
}

#[test]
fn a_corroborated_retry_word_does_not_replace_an_unrelated_high_confidence_word() {
    let mut primary = document(&[
        (
            "number alpha",
            [10, 10, 300, 40],
            &[("number", [10, 10, 100, 40]), ("alpha", [110, 10, 200, 40])],
        ),
        (
            "number beta",
            [10, 60, 300, 90],
            &[("number", [10, 60, 100, 90]), ("beta", [110, 60, 200, 90])],
        ),
        (
            "monkey gamma",
            [10, 110, 300, 140],
            &[("monkey", [10, 110, 100, 140]), ("gamma", [110, 110, 200, 140])],
        ),
    ]);
    for element in &mut primary.ocr_elements {
        if element.level == OcrElementLevel::Word {
            element.confidence.recognition = if element.text == "monkey" { 0.95 } else { 0.9 };
        }
    }
    let mut candidate = document(&[
        (
            "number alpha",
            [10, 10, 300, 40],
            &[("number", [10, 10, 100, 40]), ("alpha", [110, 10, 200, 40])],
        ),
        (
            "number beta",
            [10, 60, 300, 90],
            &[("number", [10, 60, 100, 90]), ("beta", [110, 60, 200, 90])],
        ),
        (
            "number gamma",
            [10, 110, 300, 140],
            &[("number", [10, 110, 100, 140]), ("gamma", [110, 110, 200, 140])],
        ),
    ]);
    for element in &mut candidate.ocr_elements {
        if element.level == OcrElementLevel::Word && element.text == "number" {
            element.confidence.recognition = 0.96;
        }
    }
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(
        words_of(&primary),
        ["number", "alpha", "number", "beta", "monkey", "gamma"]
    );
}

#[test]
fn a_corroborated_retry_word_does_not_replace_a_confident_similar_word_without_a_lead() {
    let mut primary = document(&[
        (
            "number alpha",
            [10, 10, 300, 40],
            &[("number", [10, 10, 100, 40]), ("alpha", [110, 10, 200, 40])],
        ),
        (
            "number beta",
            [10, 60, 300, 90],
            &[("number", [10, 60, 100, 90]), ("beta", [110, 60, 200, 90])],
        ),
        (
            "numbcr gamma",
            [10, 110, 300, 140],
            &[("numbcr", [10, 110, 100, 140]), ("gamma", [110, 110, 200, 140])],
        ),
    ]);
    for element in &mut primary.ocr_elements {
        if element.level == OcrElementLevel::Word {
            element.confidence.recognition = if element.text == "numbcr" { 0.95 } else { 0.9 };
        }
    }
    let mut candidate = document(&[
        (
            "number alpha",
            [10, 10, 300, 40],
            &[("number", [10, 10, 100, 40]), ("alpha", [110, 10, 200, 40])],
        ),
        (
            "number beta",
            [10, 60, 300, 90],
            &[("number", [10, 60, 100, 90]), ("beta", [110, 60, 200, 90])],
        ),
        (
            "number gamma",
            [10, 110, 300, 140],
            &[("number", [10, 110, 100, 140]), ("gamma", [110, 110, 200, 140])],
        ),
    ]);
    for element in &mut candidate.ocr_elements {
        if element.level == OcrElementLevel::Word && element.text == "number" {
            element.confidence.recognition = 0.96;
        }
    }
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(
        words_of(&primary),
        ["number", "alpha", "number", "beta", "numbcr", "gamma"]
    );
}

#[test]
fn a_short_low_confidence_retry_word_is_not_added_beside_real_words() {
    let mut primary = with_recognition_confidence(
        document(&[(
            "alpha bravo",
            [10, 10, 300, 40],
            &[("alpha", [10, 10, 70, 40]), ("bravo", [80, 10, 140, 40])],
        )]),
        0.9,
    );
    let mut candidate = document(&[(
        "alpha ia bravo",
        [10, 10, 300, 40],
        &[
            ("alpha", [10, 10, 70, 40]),
            ("ia", [72, 10, 79, 40]),
            ("bravo", [80, 10, 140, 40]),
        ],
    )]);
    for element in &mut candidate.ocr_elements {
        if element.level == OcrElementLevel::Word {
            element.confidence.recognition = if element.text == "ia" { 0.2 } else { 0.9 };
        }
    }
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "alpha bravo");
    assert_eq!(words_of(&primary), ["alpha", "bravo"]);
}

fn sample_raster(mut value: impl FnMut(usize, usize) -> u8) -> Arc<crate::plugins::OcrRaster> {
    let (width, height) = (64_u32, 64_u32);
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height as usize {
        for x in 0..width as usize {
            let grey = value(x, y);
            rgb.extend_from_slice(&[grey, grey, grey]);
        }
    }
    Arc::new(crate::plugins::OcrRaster::from_rgb8(rgb, width, height).unwrap())
}

#[tokio::test]
async fn a_grainy_raster_skips_the_second_unbinarized_read() {
    let mut state = 0x1234_5678_u32;
    let grainy = sample_raster(|_, _| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (state >> 24) as u8
    });
    let calls = Arc::new(Mutex::new(Vec::new()));
    let backend: Arc<dyn OcrBackend> = Arc::new(StubBackend {
        primary: None,
        candidate: candidate_document(),
        calls: Arc::clone(&calls),
        cancel_during_read: None,
        error: None,
    });
    let result = retry(
        crate::plugins::set::default_plugin_set(),
        &backend,
        grainy,
        &scan_config(),
        None,
        primary_document(),
    )
    .await
    .unwrap();
    assert!(calls.lock().unwrap().is_empty(), "grain skips the unbinarized read");
    assert_eq!(result.content, "alpha bravo delta");

    let plain = sample_raster(|_, _| 240);
    let result = retry(
        crate::plugins::set::default_plugin_set(),
        &backend,
        plain,
        &scan_config(),
        None,
        primary_document(),
    )
    .await
    .unwrap();
    assert_eq!(calls.lock().unwrap().len(), 1, "a clean raster still takes the read");
    assert_eq!(result.content, "alpha bravo charlie delta");
}

fn table_cell_location(table_index: usize, row: usize, col: usize) -> TableCellLocation {
    TableCellLocation {
        table_index,
        table_id: None,
        page_number: 1,
        table_bounds: None,
        row,
        col,
    }
}

fn annotated_letters_table() -> crate::types::Table {
    use crate::types::{Table, TableCellAnnotation};
    Table {
        cells: vec![
            vec!["Alpha".to_owned(), "Alpha".to_owned()],
            vec!["Beta".to_owned(), "Gamma".to_owned()],
        ],
        page_number: 1,
        has_header: true,
        columns: Some(vec!["Alpha".to_owned(), "Alpha".to_owned()]),
        cell_annotations: vec![
            TableCellAnnotation {
                row: 0,
                col: 0,
                annotation: crate::types::builder::superscript(1, 2),
            },
            TableCellAnnotation {
                row: 0,
                col: 1,
                annotation: crate::types::builder::superscript(1, 2),
            },
        ],
        ..Default::default()
    }
}

#[test]
fn a_table_change_updates_only_its_cell_and_markdown_occurrence() {
    use std::sync::Arc;
    let read: [LineSpec; 1] = [("Alpha", [10, 10, 70, 40], &[("Alpha", [10, 10, 70, 40])])];
    let mut primary = document(&read);
    let first = annotated_letters_table();
    let second = annotated_letters_table();
    primary.content = format!(
        "{}\n\n{}",
        crate::table_to_markdown(&first).trim_end(),
        crate::table_to_markdown(&second).trim_end()
    );
    primary.tables = vec![Arc::new(first), Arc::new(second)];
    let lines = build_lines(&primary.ocr_elements, false);
    let change = LineChange {
        line_index: 0,
        old_text: "Alpha".into(),
        new_text: "Delta".into(),
        bounds: lines[0].bounds,
        added_words: Vec::new(),
        replaced_words: Vec::new(),
        table_cell: Some(table_cell_location(1, 0, 0)),
        words: lines[0].words.clone(),
    };
    apply_changes(&mut primary, &lines, &[change], &[]);
    assert_eq!(
        primary.tables[0].cells,
        [
            vec!["Alpha".to_owned(), "Alpha".to_owned()],
            vec!["Beta".to_owned(), "Gamma".to_owned()]
        ]
    );
    assert_eq!(
        primary.tables[1].cells,
        [
            vec!["Delta".to_owned(), "Alpha".to_owned()],
            vec!["Beta".to_owned(), "Gamma".to_owned()]
        ]
    );
    assert_eq!(
        primary.tables[0].columns.as_ref().unwrap(),
        &["Alpha".to_owned(), "Alpha".to_owned()]
    );
    assert_eq!(
        primary.tables[1].columns.as_ref().unwrap(),
        &["Delta".to_owned(), "Alpha".to_owned()]
    );
    assert_eq!(primary.tables[0].cell_annotations.len(), 2);
    assert_eq!(primary.tables[1].cell_annotations.len(), 1);
    assert_eq!(primary.tables[1].cell_annotations[0].row, 0);
    assert_eq!(primary.tables[1].cell_annotations[0].col, 1);
    assert_eq!(
        primary.content,
        format!(
            "{}\n\n{}",
            crate::table_to_markdown(&primary.tables[0]).trim_end(),
            crate::table_to_markdown(&primary.tables[1]).trim_end()
        )
    );
}

#[test]
fn a_line_change_without_table_provenance_leaves_table_cells_alone() {
    use crate::types::Table;
    use std::sync::Arc;
    let read: [LineSpec; 1] = [("Alpha", [10, 10, 70, 40], &[("Alpha", [10, 10, 70, 40])])];
    let mut primary = document(&read);
    let table = Table {
        cells: vec![vec!["Alpha".to_owned()]],
        page_number: 1,
        has_header: true,
        ..Default::default()
    };
    primary.content = crate::table_to_markdown(&table).trim_end().to_owned();
    primary.tables = vec![Arc::new(table)];
    let lines = build_lines(&primary.ocr_elements, false);
    let change = LineChange {
        line_index: 0,
        old_text: "Alpha".into(),
        new_text: "Beta".into(),
        bounds: lines[0].bounds,
        added_words: Vec::new(),
        replaced_words: Vec::new(),
        table_cell: None,
        words: lines[0].words.clone(),
    };
    apply_changes(&mut primary, &lines, &[change], &[]);
    assert_eq!(primary.tables[0].cells, vec![vec!["Alpha".to_owned()]]);
    assert_eq!(primary.content, crate::table_to_markdown(&primary.tables[0]).trim_end());
}

#[test]
fn a_table_change_ignores_a_location_with_another_table_identity() {
    use crate::types::Table;
    use std::sync::Arc;
    let read: [LineSpec; 1] = [("Alpha", [10, 10, 70, 40], &[("Alpha", [10, 10, 70, 40])])];
    let mut primary = document(&read);
    let table = Table {
        cells: vec![vec!["Alpha".to_owned()]],
        page_number: 2,
        table_id: Some("table-1".to_owned()),
        has_header: true,
        ..Default::default()
    };
    primary.content = crate::table_to_markdown(&table).trim_end().to_owned();
    primary.tables = vec![Arc::new(table)];
    let lines = build_lines(&primary.ocr_elements, false);
    let change = LineChange {
        line_index: 0,
        old_text: "Alpha".into(),
        new_text: "Beta".into(),
        bounds: lines[0].bounds,
        added_words: Vec::new(),
        replaced_words: Vec::new(),
        table_cell: Some(table_cell_location(0, 0, 0)),
        words: lines[0].words.clone(),
    };
    apply_changes(&mut primary, &lines, &[change], &[]);
    assert_eq!(primary.tables[0].cells, vec![vec!["Alpha".to_owned()]]);
}

#[test]
fn adds_a_line_only_the_second_read_has_in_reading_order() {
    let mut primary = document(&[
        (
            "alpha bravo",
            [10, 10, 200, 40],
            &[("alpha", [10, 10, 70, 40]), ("bravo", [80, 10, 140, 40])],
        ),
        (
            "echo foxtrot",
            [10, 100, 200, 130],
            &[("echo", [10, 100, 70, 130]), ("foxtrot", [80, 100, 160, 130])],
        ),
    ]);
    let candidate = document(&[
        (
            "alpha bravo",
            [10, 10, 200, 40],
            &[("alpha", [10, 10, 70, 40]), ("bravo", [80, 10, 140, 40])],
        ),
        (
            "charlie delta",
            [10, 55, 200, 85],
            &[("charlie", [10, 55, 80, 85]), ("delta", [90, 55, 150, 85])],
        ),
        (
            "echo foxtrot",
            [10, 100, 200, 130],
            &[("echo", [10, 100, 70, 130]), ("foxtrot", [80, 100, 160, 130])],
        ),
    ]);
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(
        primary.content, "alpha bravo\n\ncharlie delta\n\necho foxtrot",
        "the second-only line sits between its neighbours"
    );
    assert_eq!(
        words_of(&primary),
        ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot"]
    );
}

#[test]
fn leaves_the_default_read_unchanged_when_the_second_read_has_no_new_words() {
    let lines: &[LineSpec] = &[(
        "alpha bravo",
        [10, 10, 200, 40],
        &[("alpha", [10, 10, 70, 40]), ("bravo", [80, 10, 140, 40])],
    )];
    let mut primary = document(lines);
    let original_content = primary.content.clone();
    let original_elements = primary.ocr_elements.clone();
    let candidate = document(lines);
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, original_content);
    assert_eq!(primary.ocr_elements.len(), original_elements.len());
}

#[test]
fn aligns_shifted_boxes_so_duplicates_are_not_added_and_a_gap_word_is() {
    let mut primary = document(&[(
        "alpha delta",
        [10, 10, 300, 40],
        &[("alpha", [10, 10, 70, 40]), ("delta", [230, 10, 300, 40])],
    )]);
    let candidate = document(&[(
        "alpha charlie delta",
        [20, 10, 310, 40],
        &[
            ("alpha", [20, 10, 80, 40]),
            ("charlie", [160, 10, 230, 40]),
            ("delta", [240, 10, 310, 40]),
        ],
    )]);
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "alpha charlie delta");
    assert_eq!(words_of(&primary), ["alpha", "charlie", "delta"]);
}

#[test]
fn repeated_words_keep_the_default_occurrence_and_add_only_the_missing_one() {
    let mut primary = document(&[(
        "time person",
        [10, 10, 300, 40],
        &[("time", [80, 10, 140, 40]), ("person", [150, 10, 230, 40])],
    )]);
    let candidate = document(&[(
        "time time person",
        [10, 10, 300, 40],
        &[
            ("time", [10, 10, 70, 40]),
            ("time", [80, 10, 140, 40]),
            ("person", [150, 10, 230, 40]),
        ],
    )]);
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "time time person");
    let words = words_of(&primary);
    assert_eq!(words.iter().filter(|word| **word == "time").count(), 2);
    assert_eq!(words.iter().filter(|word| **word == "person").count(), 1);
}

const REPEATED_PROSE: [&str; 4] = [
    "The committee reviewed the quarterly figures and agreed to publish the summary tables",
    "in the appendix. Each table lists the account, the period and the amount reported.",
    "Members asked for a short note on each change since the last report was released,",
    "and the treasurer said the notes would be ready before the next regular meeting.",
];

/// Repeated paragraphs like a page of repeated minutes, optionally missing one word from
/// `primary` to model a word only the unbinarized read recovered, or missing one whole line to
/// model a line only that read holds.
fn repeated_prose_lines(
    repeats: usize,
    missing_word: Option<(usize, usize)>,
    missing_line: Option<usize>,
) -> Vec<OwnedLineSpec> {
    let mut lines = Vec::new();
    let mut top = 40u32;
    for repeat in 0..repeats {
        for (line_in_paragraph, text) in REPEATED_PROSE.iter().enumerate() {
            let line_index = repeat * REPEATED_PROSE.len() + line_in_paragraph;
            let line_top = top;
            top += 50;
            if missing_line == Some(line_index) {
                continue;
            }
            let all_words: Vec<&str> = text.split_whitespace().collect();
            let weights: Vec<u32> = all_words.iter().map(|word| word.len() as u32 + 1).collect();
            let words: Vec<(String, [u32; 4])> = all_words
                .iter()
                .enumerate()
                .filter(|(word_index, _)| missing_word != Some((line_index, *word_index)))
                .map(|(word_index, word)| {
                    let left = 40 + weights[..word_index].iter().sum::<u32>() * 8;
                    let right = left + weights[word_index] * 8;
                    ((*word).to_owned(), [left, line_top, right, line_top + 28])
                })
                .collect();
            let line_text = words
                .iter()
                .map(|(word, _)| word.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let width: u32 = weights.iter().sum::<u32>() * 8;
            lines.push((line_text, [40, line_top, 40 + width, line_top + 28], words));
        }
        top += 30;
    }
    lines
}

fn repeated_prose_document(
    repeats: usize,
    missing_word: Option<(usize, usize)>,
    missing_line: Option<usize>,
) -> ExtractedDocument {
    document_owned(&repeated_prose_lines(repeats, missing_word, missing_line))
}

fn repeated_prose_paragraph_document(repeats: usize, missing_line: Option<usize>) -> ExtractedDocument {
    let specs = repeated_prose_lines(repeats, None, missing_line);
    let mut spec_iter = specs.into_iter();
    let mut elements = Vec::new();
    let mut internal = InternalDocument::new("ocr");
    for repeat in 0..repeats {
        let mut paragraph_lines = Vec::new();
        let mut font_sizes = Vec::new();
        let mut x_heights = Vec::new();
        let mut paragraph_bounds: Option<BoundingBox> = None;
        for line_in_paragraph in 0..REPEATED_PROSE.len() {
            let line_index = repeat * REPEATED_PROSE.len() + line_in_paragraph;
            if missing_line == Some(line_index) {
                continue;
            }
            let (text, bounds, words) = spec_iter.next().expect("one spec per retained line");
            elements.push(line(&text, bounds));
            for (word_text, word_bounds) in &words {
                elements.push(word(word_text, *word_bounds));
            }
            paragraph_lines.push(text);
            font_sizes.push(format!("{}", 10 + line_in_paragraph));
            x_heights.push(format!("{}", 20 + line_in_paragraph));
            let line_bbox = BoundingBox {
                x0: f64::from(bounds[0]),
                y0: f64::from(bounds[1]),
                x1: f64::from(bounds[2]),
                y1: f64::from(bounds[3]),
            };
            paragraph_bounds = Some(match paragraph_bounds {
                Some(existing) => BoundingBox {
                    x0: existing.x0.min(line_bbox.x0),
                    y0: existing.y0.min(line_bbox.y0),
                    x1: existing.x1.max(line_bbox.x1),
                    y1: existing.y1.max(line_bbox.y1),
                },
                None => line_bbox,
            });
        }
        let mut element = InternalElement::text(
            ElementKind::OcrText {
                level: OcrElementLevel::Block,
            },
            paragraph_lines.join("\n"),
            0,
        );
        let mut attributes = ahash::AHashMap::new();
        attributes.insert(HOCR_LINE_FONT_SIZES_ATTRIBUTE.to_owned(), font_sizes.join(","));
        attributes.insert(HOCR_LINE_X_HEIGHTS_ATTRIBUTE.to_owned(), x_heights.join(","));
        element.attributes = Some(attributes);
        element.bbox = paragraph_bounds;
        element.ocr_geometry = paragraph_bounds.map(|bbox| OcrBoundingGeometry::Rectangle {
            left: bbox.x0 as u32,
            top: bbox.y0 as u32,
            width: (bbox.x1 - bbox.x0).max(0.0) as u32,
            height: (bbox.y1 - bbox.y0).max(0.0) as u32,
        });
        internal.push_element(element);
    }
    let content = crate::rendering::render_plain(&internal);
    ExtractedDocument {
        content,
        ocr_elements: elements,
        ocr_internal_document: Some(internal),
        ..Default::default()
    }
}

#[test]
fn coordinate_fit_ignores_a_mismatched_anchor() {
    let mut anchors: Vec<(f64, f64)> = (0..10)
        .map(|value| (f64::from(value) * 20.0, f64::from(value) * 20.0))
        .collect();
    anchors.push((180.0, 900.0));
    let fit = fit_axis(&anchors, AxisFit::IDENTITY);
    assert!((fit.scale - 1.0).abs() < 1e-9, "{fit:?}");
    assert!(fit.offset.abs() < 1e-9, "{fit:?}");
}

#[test]
fn identical_reads_of_repeated_paragraphs_add_no_words() {
    let mut primary = repeated_prose_document(6, None, None);
    let candidate = repeated_prose_document(6, None, None);
    let original_content = primary.content.clone();
    let original_words: Vec<String> = words_of(&primary).into_iter().map(str::to_owned).collect();
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, original_content);
    assert_eq!(words_of(&primary), original_words);
}

#[test]
fn repeated_paragraphs_add_a_word_only_the_second_read_holds_once() {
    let mut primary = repeated_prose_document(6, Some((9, 1)), None);
    let candidate = repeated_prose_document(6, None, None);
    let expected_content = candidate.content.clone();
    let expected_words: Vec<String> = words_of(&candidate).into_iter().map(str::to_owned).collect();
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, expected_content);
    assert_eq!(words_of(&primary), expected_words);
}

#[test]
fn repeated_paragraphs_add_a_middle_line_only_the_second_read_holds_at_its_own_paragraph() {
    let missing_line = 3 * REPEATED_PROSE.len() + 1;
    let mut primary = repeated_prose_document(6, None, Some(missing_line));
    let candidate = repeated_prose_document(6, None, None);
    let expected_content = candidate.content.clone();
    let expected_words: Vec<String> = words_of(&candidate).into_iter().map(str::to_owned).collect();
    let expected_elements: Vec<String> = candidate
        .ocr_internal_document
        .as_ref()
        .unwrap()
        .elements
        .iter()
        .map(|element| element.text.clone())
        .collect();
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, expected_content, "the line lands in its own paragraph");
    assert_eq!(words_of(&primary), expected_words);
    let elements: Vec<String> = primary
        .ocr_internal_document
        .as_ref()
        .unwrap()
        .elements
        .iter()
        .map(|element| element.text.clone())
        .collect();
    assert_eq!(
        elements, expected_elements,
        "the structured content agrees with the text"
    );
}

#[test]
fn repeated_multi_line_paragraphs_add_a_middle_line_inside_its_own_paragraph() {
    let missing_line = REPEATED_PROSE.len() + 1;
    let mut primary = repeated_prose_paragraph_document(3, Some(missing_line));
    let candidate = repeated_prose_paragraph_document(3, None);
    let expected_content = candidate.content.clone();
    let expected_elements: Vec<String> = candidate
        .ocr_internal_document
        .as_ref()
        .unwrap()
        .elements
        .iter()
        .map(|element| element.text.clone())
        .collect();
    let expected_words: Vec<String> = words_of(&candidate).into_iter().map(str::to_owned).collect();
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(
        primary.content, expected_content,
        "the recovered middle line stays between its own paragraph lines"
    );
    assert_eq!(words_of(&primary), expected_words);
    let internal = primary.ocr_internal_document.as_ref().unwrap();
    let elements: Vec<String> = internal.elements.iter().map(|element| element.text.clone()).collect();
    assert_eq!(
        elements, expected_elements,
        "each repeated paragraph keeps its lines in one structured element"
    );
    assert_eq!(elements.len(), 3, "no extra top-level element is inserted");
    let target_lines: Vec<&str> = internal.elements[1].text.split('\n').collect();
    assert_eq!(target_lines, REPEATED_PROSE);
    let attributes = internal.elements[1]
        .attributes
        .as_ref()
        .expect("paragraph carries hOCR line attributes");
    let font_sizes = &attributes[HOCR_LINE_FONT_SIZES_ATTRIBUTE];
    let x_heights = &attributes[HOCR_LINE_X_HEIGHTS_ATTRIBUTE];
    assert_eq!(font_sizes.split(',').count(), target_lines.len());
    assert_eq!(x_heights.split(',').count(), target_lines.len());
    assert_eq!(
        font_sizes, "10,,12,13",
        "the placeholder sits at the inserted line offset"
    );
    assert_eq!(
        x_heights, "20,,22,23",
        "the placeholder sits at the inserted line offset"
    );
    assert!(
        primary.content.contains(&format!(
            "{}\n{}\n{}",
            REPEATED_PROSE[0], REPEATED_PROSE[1], REPEATED_PROSE[2]
        )),
        "the rendered middle paragraph keeps the recovered line in place"
    );
}

#[test]
fn repeated_multi_line_paragraphs_add_a_first_or_last_line_against_a_neighbor_and_grow_bounds() {
    let cases = [
        (REPEATED_PROSE.len(), ",11,12,13", ",21,22,23", 0usize),
        (2 * REPEATED_PROSE.len() - 1, "10,11,12,", "20,21,22,", 3usize),
    ];
    for (missing_line, expected_fonts, expected_x_heights, expected_offset) in cases {
        let mut primary = repeated_prose_paragraph_document(3, Some(missing_line));
        let candidate = repeated_prose_paragraph_document(3, None);
        let before_bbox = primary.ocr_internal_document.as_ref().unwrap().elements[1]
            .bbox
            .expect("paragraph has a bbox");
        let before_geometry = primary.ocr_internal_document.as_ref().unwrap().elements[1]
            .ocr_geometry
            .clone()
            .expect("paragraph has OCR geometry");
        let expected_element = &candidate.ocr_internal_document.as_ref().unwrap().elements[1];
        assert!(merge(&mut primary, &candidate, false));
        assert_eq!(primary.content, candidate.content);
        let internal = primary.ocr_internal_document.as_ref().unwrap();
        let element = &internal.elements[1];
        assert_eq!(element.text.split('\n').collect::<Vec<_>>(), REPEATED_PROSE);
        let attributes = element
            .attributes
            .as_ref()
            .expect("paragraph carries hOCR line attributes");
        let font_sizes = &attributes[HOCR_LINE_FONT_SIZES_ATTRIBUTE];
        let x_heights = &attributes[HOCR_LINE_X_HEIGHTS_ATTRIBUTE];
        assert_eq!(font_sizes.split(',').count(), REPEATED_PROSE.len());
        assert_eq!(x_heights.split(',').count(), REPEATED_PROSE.len());
        assert_eq!(font_sizes, expected_fonts);
        assert_eq!(x_heights, expected_x_heights);
        assert_eq!(
            font_sizes.split(',').position(str::is_empty),
            Some(expected_offset),
            "the placeholder lands where the recovered line was inserted"
        );
        let after_bbox = element.bbox.expect("paragraph keeps a bbox");
        assert_eq!(element.bbox, expected_element.bbox, "bbox includes the recovered line");
        assert_eq!(
            element.ocr_geometry, expected_element.ocr_geometry,
            "OCR geometry includes the recovered line"
        );
        if expected_offset == 0 {
            assert!(after_bbox.y0 < before_bbox.y0, "the recovered first line grows the top");
            assert!(element.ocr_geometry.as_ref().unwrap() != &before_geometry);
        } else {
            assert!(
                after_bbox.y1 > before_bbox.y1,
                "the recovered last line grows the bottom"
            );
            assert!(element.ocr_geometry.as_ref().unwrap() != &before_geometry);
        }
    }
}

#[test]
fn repeated_paragraphs_content_fallback_inserts_a_middle_line_in_its_own_paragraph() {
    let missing_line = 3 * REPEATED_PROSE.len() + 1;
    let mut primary = repeated_prose_document(6, None, Some(missing_line));
    let compact: Vec<String> = primary
        .content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .collect();
    primary.content = compact.join("\n");
    let candidate = repeated_prose_document(6, None, None);
    let expected: Vec<String> = candidate
        .content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .collect();
    assert!(merge(&mut primary, &candidate, false));
    let lines: Vec<String> = primary.content.lines().map(str::to_owned).collect();
    assert_eq!(
        lines, expected,
        "the plain text fallback inserts the line in its own paragraph"
    );
}

#[test]
fn a_repeated_line_only_the_second_read_has_is_added_at_its_own_position() {
    let mut primary = document(&[
        (
            "alpha bravo",
            [10, 10, 200, 40],
            &[("alpha", [10, 10, 70, 40]), ("bravo", [80, 10, 140, 40])],
        ),
        (
            "echo foxtrot",
            [10, 100, 200, 130],
            &[("echo", [10, 100, 70, 130]), ("foxtrot", [80, 100, 160, 130])],
        ),
    ]);
    let candidate = document(&[
        (
            "alpha bravo",
            [10, 10, 200, 40],
            &[("alpha", [10, 10, 70, 40]), ("bravo", [80, 10, 140, 40])],
        ),
        (
            "echo foxtrot",
            [10, 100, 200, 130],
            &[("echo", [10, 100, 70, 130]), ("foxtrot", [80, 100, 160, 130])],
        ),
        (
            "alpha bravo",
            [10, 300, 200, 330],
            &[("alpha", [10, 300, 70, 330]), ("bravo", [80, 300, 140, 330])],
        ),
    ]);
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "alpha bravo\n\necho foxtrot\n\nalpha bravo");
    assert_eq!(
        words_of(&primary),
        ["alpha", "bravo", "echo", "foxtrot", "alpha", "bravo"]
    );
}

fn scan_config() -> OcrConfig {
    OcrConfig {
        backend: "tesseract".to_owned(),
        call_context: crate::core::config::OcrCallContext {
            known_full_page_scan: true,
            ..Default::default()
        },
        ..OcrConfig::default()
    }
}

struct StubBackend {
    primary: Option<ExtractedDocument>,
    candidate: ExtractedDocument,
    calls: Arc<Mutex<Vec<OcrConfig>>>,
    cancel_during_read: Option<CancellationToken>,
    error: Option<&'static str>,
}

impl Plugin for StubBackend {
    fn name(&self) -> &str {
        "stub-unbinarized"
    }
    fn version(&self) -> String {
        "1".to_owned()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for StubBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities::default()
    }
    async fn process_image(&self, bytes: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
        self.process_image_owned(bytes::Bytes::copy_from_slice(bytes), config)
            .await
    }
    async fn process_image_owned(&self, _: bytes::Bytes, config: &OcrConfig) -> crate::Result<ExtractedDocument> {
        let call_index = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(config.clone());
            calls.len() - 1
        };
        if let Some(token) = &self.cancel_during_read {
            token.cancel();
        }
        if let Some(message) = self.error {
            return Err(crate::XbergError::Other(message.to_owned()));
        }
        if call_index == 0
            && let Some(primary) = &self.primary
        {
            return Ok(primary.clone());
        }
        Ok(self.candidate.clone())
    }
}

fn primary_document() -> ExtractedDocument {
    document(&[(
        "alpha bravo delta",
        [10, 10, 300, 40],
        &[
            ("alpha", [10, 10, 70, 40]),
            ("bravo", [80, 10, 140, 40]),
            ("delta", [230, 10, 300, 40]),
        ],
    )])
}

fn candidate_document() -> ExtractedDocument {
    document(&[(
        "alpha bravo charlie delta",
        [10, 10, 300, 40],
        &[
            ("alpha", [10, 10, 70, 40]),
            ("bravo", [80, 10, 140, 40]),
            ("charlie", [150, 10, 220, 40]),
            ("delta", [230, 10, 300, 40]),
        ],
    )])
}

async fn run_retry(
    config: &OcrConfig,
    primary: ExtractedDocument,
    candidate: ExtractedDocument,
    cancel: Option<&CancellationToken>,
) -> (crate::Result<ExtractedDocument>, Vec<OcrConfig>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let backend = Arc::new(StubBackend {
        primary: None,
        candidate,
        calls: Arc::clone(&calls),
        cancel_during_read: None,
        error: None,
    });
    let result = retry(
        crate::plugins::set::default_plugin_set(),
        &(backend as Arc<dyn OcrBackend>),
        bytes::Bytes::from_static(&[1, 2, 3]),
        config,
        cancel,
        primary,
    )
    .await;
    let calls = calls.lock().unwrap().clone();
    (result, calls)
}

#[tokio::test]
async fn a_known_scan_gets_a_second_unbinarized_contrast_read_merged_additively() {
    let effective = OcrConfig {
        security_limits: Some(SecurityLimits {
            max_content_size: 12_345_678,
            ..Default::default()
        }),
        ..scan_config()
    };
    let before = effective.clone();
    let (result, calls) = run_retry(&effective, primary_document(), candidate_document(), None).await;
    let result = result.unwrap();
    assert_eq!(calls.len(), 1, "exactly one second read");
    let preprocessing = calls[0]
        .preprocessing
        .as_ref()
        .expect("the second read carries explicit preprocessing");
    assert_eq!(preprocessing.binarization_method, "none");
    assert!(preprocessing.contrast_enhance);
    assert!(!preprocessing.deskew);
    assert_eq!(
        calls[0].security_limits.as_ref().map(|limits| limits.max_content_size),
        Some(12_345_678),
        "the caller's limits reach the second read"
    );
    assert_eq!(result.content, "alpha bravo charlie delta");
    assert_eq!(words_of(&result), ["alpha", "bravo", "charlie", "delta"]);
    assert_eq!(
        effective.backend_options, before.backend_options,
        "the caller's configuration is not mutated"
    );
    assert!(effective.preprocessing.is_none());
}

#[tokio::test]
async fn the_gate_prevents_the_second_read_when_it_does_not_apply() {
    let cases: Vec<(&str, OcrConfig, ExtractedDocument)> = vec![
        (
            "not a known scan",
            OcrConfig {
                backend: "tesseract".to_owned(),
                ..OcrConfig::default()
            },
            primary_document(),
        ),
        (
            "explicit preprocessing",
            OcrConfig {
                tesseract_config: Some(crate::types::TesseractConfig::default()),
                preprocessing: Some(ImagePreprocessingConfig {
                    deskew: false,
                    ..Default::default()
                }),
                ..scan_config()
            },
            primary_document(),
        ),
        (
            "best model already reads unbinarized contrast",
            OcrConfig {
                tessdata_model: Some(crate::core::config::ocr::TessdataModel::Best),
                ..scan_config()
            },
            primary_document(),
        ),
        (
            "another backend",
            OcrConfig {
                backend: "paddle-ocr".to_owned(),
                ..scan_config()
            },
            primary_document(),
        ),
        (
            "hocr output",
            OcrConfig {
                tesseract_config: Some(crate::types::TesseractConfig {
                    output_format: crate::types::TesseractOutputFormat::Hocr,
                    ..Default::default()
                }),
                ..scan_config()
            },
            primary_document(),
        ),
        (
            "no word boxes",
            scan_config(),
            ExtractedDocument {
                content: "alpha bravo delta".to_owned(),
                ..Default::default()
            },
        ),
    ];
    for (name, config, primary) in cases {
        let (result, calls) = run_retry(&config, primary, candidate_document(), None).await;
        let result = result.unwrap();
        assert!(calls.is_empty(), "{name}: no second Tesseract read");
        assert_eq!(result.content, "alpha bravo delta", "{name}: primary text kept");
    }
}

#[tokio::test]
async fn cancellation_before_during_or_after_the_read_returns_cancelled() {
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let (result, calls) = run_retry(
        &scan_config(),
        primary_document(),
        candidate_document(),
        Some(&cancelled),
    )
    .await;
    assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    assert!(calls.is_empty(), "a cancelled extraction starts no second read");

    let during = CancellationToken::new();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let backend = Arc::new(StubBackend {
        primary: None,
        candidate: candidate_document(),
        calls: Arc::clone(&calls),
        cancel_during_read: Some(during.clone()),
        error: None,
    });
    let result = retry(
        crate::plugins::set::default_plugin_set(),
        &(backend as Arc<dyn OcrBackend>),
        bytes::Bytes::from_static(&[1, 2, 3]),
        &scan_config(),
        Some(&during),
        primary_document(),
    )
    .await;
    assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_failed_second_read_keeps_the_default_read_and_its_warnings() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let backend = Arc::new(StubBackend {
        primary: None,
        candidate: candidate_document(),
        calls,
        cancel_during_read: None,
        error: Some("second read failed"),
    });
    let mut primary = primary_document();
    primary.processing_warnings.push(ProcessingWarning {
        source: "primary".into(),
        message: "kept".into(),
    });
    let result = retry(
        crate::plugins::set::default_plugin_set(),
        &(backend as Arc<dyn OcrBackend>),
        bytes::Bytes::from_static(&[1, 2, 3]),
        &scan_config(),
        None,
        primary,
    )
    .await
    .unwrap();
    assert_eq!(result.content, "alpha bravo delta");
    let warnings: Vec<(&str, &str)> = result
        .processing_warnings
        .iter()
        .map(|warning| (warning.source.as_ref(), warning.message.as_ref()))
        .collect();
    assert_eq!(
        warnings,
        [
            ("primary", "kept"),
            (
                "ocr",
                "Optional OCR retry (unbinarized) failed (other); kept the first read."
            ),
        ]
    );
}

#[tokio::test]
async fn merged_reads_carry_both_reads_warnings_without_duplicates() {
    let mut primary = primary_document();
    let warning = ProcessingWarning {
        source: "shared".into(),
        message: "warning".into(),
    };
    primary.processing_warnings.push(warning.clone());
    let mut candidate = candidate_document();
    candidate.processing_warnings.push(warning);
    candidate.processing_warnings.push(ProcessingWarning {
        source: "second".into(),
        message: "from the second read".into(),
    });
    let (result, _) = run_retry(&scan_config(), primary, candidate, None).await;
    let result = result.unwrap();
    let codes: Vec<&str> = result
        .processing_warnings
        .iter()
        .map(|warning| warning.source.as_ref())
        .collect();
    assert_eq!(codes, ["shared", "second"]);
}

#[tokio::test]
async fn the_whole_image_route_adds_the_second_read_for_a_known_scan_and_not_otherwise() {
    for known_scan in [true, false] {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let backend: Arc<dyn OcrBackend> = Arc::new(StubBackend {
            primary: Some(primary_document()),
            candidate: candidate_document(),
            calls: Arc::clone(&calls),
            cancel_during_read: None,
            error: None,
        });
        let config = if known_scan {
            scan_config()
        } else {
            OcrConfig {
                backend: "tesseract".to_owned(),
                ..OcrConfig::default()
            }
        };
        let mut effective = config.clone();
        effective.tesseract_config.get_or_insert_default().psm = Some(11);
        let result = crate::extractors::image::process_whole_image_ocr_with_sparse_retry(
            crate::plugins::set::default_plugin_set(),
            &backend,
            Arc::new(vec![1, 2, 3]),
            &config,
            &effective,
            crate::extractors::image::SparseRetryPolicy {
                whole_page_raster: true,
                allow_standard_retry: false,
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(calls.lock().unwrap().len(), if known_scan { 2 } else { 1 });
        if known_scan {
            assert_eq!(result.content, "alpha bravo charlie delta");
        } else {
            assert_eq!(result.content, "alpha bravo delta");
        }
    }
}

#[tokio::test]
async fn a_merged_read_that_no_check_of_a_turned_page_follows_holds_no_copy_of_its_first_read() {
    // An image file, a scanned PDF page, and a PDF page that is not one full-page image. ~keep
    for (whole_page_raster, allow_standard_retry) in [(true, true), (true, false), (false, false)] {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let backend: Arc<dyn OcrBackend> = Arc::new(StubBackend {
            primary: Some(primary_document()),
            candidate: candidate_document(),
            calls: Arc::clone(&calls),
            cancel_during_read: None,
            error: None,
        });
        let mut config = scan_config();
        config.tesseract_config.get_or_insert_default().psm = Some(11);
        let result = crate::extractors::image::process_whole_image_ocr_with_sparse_retry(
            crate::plugins::set::default_plugin_set(),
            &backend,
            Arc::new(vec![1, 2, 3]),
            &config,
            &config,
            crate::extractors::image::SparseRetryPolicy {
                whole_page_raster,
                allow_standard_retry,
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(calls.lock().unwrap().len(), 2);
        assert_eq!(result.content, "alpha bravo charlie delta", "the second read is merged");
        assert!(
            result.ocr_first_read.is_none(),
            "whole page: {whole_page_raster}, standard retry: {allow_standard_retry}"
        );
    }
}

#[test]
fn colliding_different_words_keep_one_reading_and_preserve_unique_words() {
    let mut primary = document(&[(
        "moming company delta",
        [10, 10, 350, 40],
        &[
            ("moming", [10, 10, 80, 40]),
            ("company", [90, 10, 190, 40]),
            ("delta", [200, 10, 260, 40]),
        ],
    )]);
    let candidate = document(&[(
        "morning company delta recovered",
        [10, 10, 350, 40],
        &[
            ("morning", [10, 10, 80, 40]),
            ("company", [90, 10, 190, 40]),
            ("delta", [200, 10, 260, 40]),
            ("recovered", [270, 10, 350, 40]),
        ],
    )]);
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "moming company delta recovered");
    assert_eq!(words_of(&primary), ["moming", "company", "delta", "recovered"]);
    assert_eq!(
        primary.ocr_internal_document.as_ref().unwrap().elements[0].text,
        "moming company delta recovered"
    );
}

#[test]
fn colliding_different_words_on_a_second_only_line_keep_one_reading_and_preserve_unique_words() {
    let mut primary = document(&[(
        "alpha delta",
        [10, 10, 300, 40],
        &[("alpha", [10, 10, 70, 40]), ("delta", [230, 10, 300, 40])],
    )]);
    let candidate = document(&[(
        "echo foxtrot",
        [10, 10, 180, 40],
        &[("echo", [10, 10, 70, 40]), ("foxtrot", [100, 10, 180, 40])],
    )]);
    assert!(merge(&mut primary, &candidate, false));
    assert!(!primary.content.contains("echo"), "{:?}", primary.content);
    assert_eq!(primary.content.matches("foxtrot").count(), 1, "{:?}", primary.content);
    let mut words = words_of(&primary);
    words.sort_unstable();
    assert_eq!(words, ["alpha", "delta", "foxtrot"]);
}

#[test]
fn a_fragmented_default_word_does_not_hide_the_complete_retry_word() {
    let mut primary = document(&[(
        "fabr garden",
        [10, 10, 300, 40],
        &[("fabr", [10, 10, 70, 40]), ("garden", [200, 10, 290, 40])],
    )]);
    let candidate = document(&[(
        "fabric garden",
        [10, 10, 300, 40],
        &[("fabric", [10, 10, 110, 40]), ("garden", [200, 10, 290, 40])],
    )]);
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "fabr fabric garden");
    assert!(words_of(&primary).contains(&"fabric"), "{:?}", words_of(&primary));
}

#[test]
fn an_equally_confident_unrelated_longer_retry_word_keeps_the_default_reading() {
    let mut primary = document(&[(
        "cat delta",
        [10, 10, 300, 40],
        &[("cat", [10, 10, 60, 40]), ("delta", [80, 10, 140, 40])],
    )]);
    let candidate = document(&[(
        "doggy delta",
        [10, 10, 300, 40],
        &[("doggy", [10, 10, 90, 40]), ("delta", [80, 10, 140, 40])],
    )]);
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "cat delta");
    assert_eq!(words_of(&primary), ["cat", "delta"]);
}

#[test]
fn a_more_confident_retry_word_is_kept_beside_a_colliding_default_word() {
    let mut primary = with_recognition_confidence(
        document(&[(
            "ranber delta echo",
            [10, 10, 300, 40],
            &[
                ("ranber", [10, 10, 70, 40]),
                ("delta", [80, 10, 140, 40]),
                ("echo", [150, 10, 210, 40]),
            ],
        )]),
        0.3,
    );
    let candidate = with_recognition_confidence(
        document(&[(
            "number delta echo",
            [10, 10, 300, 40],
            &[
                ("number", [10, 10, 72, 40]),
                ("delta", [80, 10, 140, 40]),
                ("echo", [150, 10, 210, 40]),
            ],
        )]),
        0.9,
    );
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "ranber number delta echo");
    assert_eq!(words_of(&primary), ["ranber", "number", "delta", "echo"]);
}

#[test]
fn a_unique_candidate_word_that_only_clips_a_small_default_box_is_preserved() {
    let mut primary = document(&[(
        "hi header",
        [10, 10, 300, 40],
        &[("hi", [10, 28, 30, 40]), ("header", [200, 10, 300, 40])],
    )]);
    let candidate = document(&[(
        "headline header",
        [10, 10, 300, 40],
        &[("headline", [10, 10, 110, 40]), ("header", [200, 10, 300, 40])],
    )]);
    assert!(merge(&mut primary, &candidate, false));
    assert!(words_of(&primary).contains(&"headline"), "{:?}", words_of(&primary));
}

#[test]
fn a_unique_word_on_a_token_disjoint_new_line_that_only_clips_a_small_default_box_is_preserved() {
    let mut primary = document(&[(
        "hi header",
        [10, 10, 300, 40],
        &[("hi", [10, 28, 30, 40]), ("header", [200, 10, 300, 40])],
    )]);
    let candidate = document(&[(
        "headline page",
        [10, 10, 300, 40],
        &[("headline", [10, 10, 110, 40]), ("page", [120, 10, 180, 40])],
    )]);
    assert!(merge(&mut primary, &candidate, false));
    let words = words_of(&primary);
    assert!(words.contains(&"headline"), "{words:?}");
    assert!(words.contains(&"page"), "{words:?}");
}

#[test]
fn a_partial_second_read_line_with_a_new_word_keeps_its_repeated_words() {
    let mut primary = with_recognition_confidence(
        document(&[(
            "alpha beta",
            [10, 10, 600, 40],
            &[("alpha", [10, 10, 70, 40]), ("beta", [80, 10, 140, 40])],
        )]),
        0.3,
    );
    let candidate = with_recognition_confidence(
        document(&[(
            "alpha one two",
            [10, 10, 220, 40],
            &[
                ("alpha", [10, 10, 70, 40]),
                ("one", [80, 10, 140, 40]),
                ("two", [150, 10, 220, 40]),
            ],
        )]),
        0.9,
    );
    assert!(merge(&mut primary, &candidate, false));
    assert!(
        primary.content.lines().any(|line| line.trim() == "alpha one two"),
        "the repeated word stays with the words the second read adds: {:?}",
        primary.content
    );
    let mut words = words_of(&primary);
    words.sort_unstable();
    assert_eq!(words, ["alpha", "alpha", "beta", "one", "two"]);
}

#[test]
fn a_full_line_duplicate_with_a_better_word_does_not_repeat_its_matching_words() {
    let mut primary = with_recognition_confidence(
        document(&[(
            "reviewer alpha",
            [10, 10, 300, 40],
            &[("reviewer", [10, 10, 110, 40]), ("alpha", [120, 10, 200, 40])],
        )]),
        0.3,
    );
    let candidate = with_recognition_confidence(
        document(&[(
            "reviewer bravo",
            [10, 10, 300, 40],
            &[("reviewer", [10, 10, 110, 40]), ("bravo", [120, 10, 210, 40])],
        )]),
        0.9,
    );
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(
        words_of(&primary).iter().filter(|word| **word == "reviewer").count(),
        1,
        "{:?}",
        primary.content
    );
    assert!(words_of(&primary).contains(&"bravo"), "{:?}", primary.content);
}

#[test]
fn an_unmatched_full_row_candidate_does_not_repeat_a_default_word_in_its_new_line() {
    let mut primary = with_recognition_confidence(
        document(&[(
            "reviewer alpha",
            [10, 10, 300, 40],
            &[("reviewer", [10, 10, 110, 40]), ("alpha", [120, 10, 200, 40])],
        )]),
        0.3,
    );
    let candidate = with_recognition_confidence(
        document(&[(
            "reviewer bravo charlie",
            [10, 10, 300, 40],
            &[
                ("reviewer", [10, 10, 110, 40]),
                ("bravo", [120, 10, 210, 40]),
                ("charlie", [220, 10, 300, 40]),
            ],
        )]),
        0.9,
    );
    assert!(merge(&mut primary, &candidate, false));
    let new_line = primary
        .content
        .lines()
        .find(|line| line.contains("bravo"))
        .expect("the unmatched candidate words become a new line");
    assert_eq!(new_line.trim(), "bravo charlie", "{:?}", primary.content);
    assert!(!new_line.contains("reviewer"), "{new_line:?}");
    assert_eq!(
        words_of(&primary).iter().filter(|word| **word == "reviewer").count(),
        1,
        "{:?}",
        primary.content
    );
}

#[test]
fn horizontal_fragments_of_one_second_only_row_keep_a_space_between_them() {
    let mut primary = document(&[(
        "unrelated heading",
        [10, 10, 300, 40],
        &[("unrelated", [10, 10, 140, 40]), ("heading", [150, 10, 300, 40])],
    )]);
    let candidate = document(&[
        (
            "left half",
            [10, 200, 120, 230],
            &[("left", [10, 200, 60, 230]), ("half", [70, 200, 120, 230])],
        ),
        (
            "right half",
            [130, 202, 250, 232],
            &[("right", [130, 202, 190, 232]), ("half", [200, 202, 250, 232])],
        ),
    ]);
    assert!(merge(&mut primary, &candidate, false));
    assert!(
        primary
            .content
            .lines()
            .any(|line| line.trim() == "left half right half"),
        "{:?}",
        primary.content
    );
    assert!(!primary.content.contains("lefthalf"), "{:?}", primary.content);
    let merged_line = primary
        .ocr_elements
        .iter()
        .find(|element| element.level == OcrElementLevel::Line && element.text == "left half right half")
        .expect("the joined row is a line element");
    let OcrBoundingGeometry::Rectangle {
        left,
        top,
        width,
        height,
    } = merged_line.geometry
    else {
        panic!("the joined row has rectangular bounds");
    };
    assert_eq!(
        [left, top, left + width, top + height],
        [10, 200, 250, 232],
        "the joined line box covers every word of both fragments"
    );
}

#[test]
fn horizontal_fragments_whose_right_top_sits_above_the_left_still_join() {
    let mut primary = document(&[(
        "unrelated heading",
        [10, 10, 300, 40],
        &[("unrelated", [10, 10, 140, 40]), ("heading", [150, 10, 300, 40])],
    )]);
    let candidate = document(&[
        (
            "right half",
            [130, 200, 250, 230],
            &[("right", [130, 200, 190, 230]), ("half", [200, 200, 250, 230])],
        ),
        (
            "left half",
            [10, 201, 120, 231],
            &[("left", [10, 201, 60, 231]), ("half", [70, 201, 120, 231])],
        ),
    ]);
    assert!(merge(&mut primary, &candidate, false));
    assert!(
        primary
            .content
            .lines()
            .any(|line| line.trim() == "left half right half"),
        "{:?}",
        primary.content
    );
    let merged_line = primary
        .ocr_elements
        .iter()
        .find(|element| element.level == OcrElementLevel::Line && element.text == "left half right half")
        .expect("the joined row is a line element");
    let OcrBoundingGeometry::Rectangle {
        left,
        top,
        width,
        height,
    } = merged_line.geometry
    else {
        panic!("the joined row has rectangular bounds");
    };
    assert_eq!(
        [left, top, left + width, top + height],
        [10, 200, 250, 231],
        "the joined line box covers every word of both fragments"
    );
}

/// The word boxes that the hOCR parser keeps for `lines`, on a raster of 1000 by 500 pixels.
fn with_word_lines(mut document: ExtractedDocument, lines: &[LineSpec]) -> ExtractedDocument {
    use crate::ocr_metadata_keys::{OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY};
    let additional = &mut document.metadata.additional;
    additional.insert(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(), 1000.into());
    additional.insert(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(), 500.into());
    document.ocr_internal_document.as_mut().unwrap().ocr_word_lines = lines
        .iter()
        .map(|(_, _, words)| words.iter().map(|(text, bounds)| word_box(text, *bounds)).collect())
        .collect();
    document
}

fn word_box(text: &str, [left, top, right, bottom]: [u32; 4]) -> OcrWordBox {
    OcrWordBox {
        text: text.into(),
        bounds: [
            left as f32 / 1000.0,
            top as f32 / 500.0,
            right as f32 / 1000.0,
            bottom as f32 / 500.0,
        ],
    }
}

fn word_lines_of(document: &ExtractedDocument) -> &[Vec<OcrWordBox>] {
    &document.ocr_internal_document.as_ref().unwrap().ocr_word_lines
}

const TWO_ALIKE: [LineSpec; 2] = [
    (
        "alpha delta",
        [10, 10, 300, 40],
        &[("alpha", [10, 10, 70, 40]), ("delta", [230, 10, 300, 40])],
    ),
    (
        "alpha delta",
        [10, 110, 300, 140],
        &[("alpha", [10, 110, 70, 140]), ("delta", [230, 110, 300, 140])],
    ),
];

#[test]
fn a_changed_row_holds_the_boxes_of_the_words_it_prints() {
    let read: [LineSpec; 1] = [(
        "FRR Notice",
        [10, 10, 200, 40],
        &[("FRR", [10, 10, 80, 40]), ("Notice", [90, 10, 190, 40])],
    )];
    let mut primary = with_word_lines(document(&read), &read);
    let candidate = document(&[(
        "HHA Notice",
        [10, 10, 200, 40],
        &[("HHA", [12, 10, 80, 40]), ("Notice", [90, 10, 190, 40])],
    )]);
    assert!(!merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "FRR Notice");
    let row = &word_lines_of(&primary)[0];
    assert_eq!(word_lines_of(&primary).len(), 1);
    assert_eq!(
        row.iter().map(|word| &*word.text).collect::<Vec<_>>(),
        ["FRR", "Notice"]
    );
    assert_eq!(row[0], word_box("FRR", [10, 10, 80, 40]));
}

#[test]
fn of_two_rows_alike_only_the_changed_one_takes_new_word_boxes() {
    let mut primary = with_word_lines(document(&TWO_ALIKE), &TWO_ALIKE);
    let lines = build_lines(&primary.ocr_elements, false);
    let mut words = lines[1].words.clone();
    words.insert(
        1,
        Word {
            text: "bravo".into(),
            key: "bravo".into(),
            corroborated: false,
            ..words[0].clone()
        },
    );
    let change = LineChange {
        line_index: 1,
        old_text: "alpha delta".into(),
        new_text: "alpha bravo delta".into(),
        bounds: lines[1].bounds,
        added_words: Vec::new(),
        replaced_words: Vec::new(),
        table_cell: None,
        words,
    };
    apply_changes(&mut primary, &lines, &[change], &[]);
    let sizes: Vec<usize> = word_lines_of(&primary).iter().map(Vec::len).collect();
    assert_eq!(sizes, [2, 3], "{:?}", word_lines_of(&primary));
}

/// A reader drops a row when every row of its text passes a test, so a row with no boxes would not count.
#[test]
fn a_row_only_the_second_read_has_holds_word_boxes_too() {
    let read = [TWO_ALIKE[0]];
    let mut primary = with_word_lines(document(&read), &read);
    let candidate = document(&[
        TWO_ALIKE[0],
        (
            "echo foxtrot",
            [10, 210, 300, 240],
            &[("echo", [10, 210, 70, 240]), ("foxtrot", [230, 210, 300, 240])],
        ),
    ]);
    assert!(merge(&mut primary, &candidate, false));
    assert!(primary.content.contains("echo foxtrot"));
    assert_eq!(
        word_lines_of(&primary)[1],
        [
            word_box("echo", [10, 210, 70, 240]),
            word_box("foxtrot", [230, 210, 300, 240])
        ]
    );
}

#[test]
fn a_changed_read_of_unknown_size_keeps_no_word_boxes() {
    let mut primary = primary_document();
    primary.ocr_internal_document.as_mut().unwrap().ocr_word_lines = vec![vec![word_box("alpha", [10, 10, 70, 40])]];
    assert!(merge(&mut primary, &candidate_document(), false));
    assert!(word_lines_of(&primary).is_empty(), "{:?}", word_lines_of(&primary));
}

/// The first row of `TWO_ALIKE` with a word in its gap.
const ALPHA_BRAVO_DELTA: LineSpec = (
    "alpha bravo delta",
    [10, 10, 300, 40],
    &[
        ("alpha", [10, 10, 70, 40]),
        ("bravo", [100, 10, 200, 40]),
        ("delta", [230, 10, 300, 40]),
    ],
);

fn boxes_of((_, _, words): LineSpec) -> Vec<OcrWordBox> {
    words.iter().map(|(text, bounds)| word_box(text, *bounds)).collect()
}

/// The word boxes of a read after its row `alpha delta` became `alpha bravo delta`, when the read held the
/// boxes of the row `kept` alone before.
fn word_lines_after_the_change(kept: LineSpec) -> Vec<Vec<OcrWordBox>> {
    let mut primary = with_word_lines(document(&TWO_ALIKE[..1]), &[kept]);
    assert!(merge(&mut primary, &document(&[ALPHA_BRAVO_DELTA]), false));
    assert_eq!(primary.content, "alpha bravo delta");
    word_lines_of(&primary).to_vec()
}

/// A row of fewer words is not the row that changed, though each word of it is the same.
#[test]
fn a_row_of_fewer_words_at_the_place_of_a_changed_one_keeps_its_boxes() {
    let kept: LineSpec = ("alpha", [10, 10, 70, 40], &[("alpha", [10, 10, 70, 40])]);
    assert_eq!(
        word_lines_after_the_change(kept),
        [boxes_of(kept), boxes_of(ALPHA_BRAVO_DELTA)]
    );
}

/// A row with another word is not the row that changed, though each word of it has the same box.
#[test]
fn a_row_with_another_word_at_the_place_of_a_changed_one_keeps_its_boxes() {
    let kept: LineSpec = (
        "alpha gamma",
        [10, 10, 300, 40],
        &[("alpha", [10, 10, 70, 40]), ("gamma", [230, 10, 300, 40])],
    );
    assert_eq!(
        word_lines_after_the_change(kept),
        [boxes_of(kept), boxes_of(ALPHA_BRAVO_DELTA)]
    );
}

/// The second read changes the rows of both documents of a read, so the word boxes of both change too.
#[test]
fn both_documents_of_a_changed_read_hold_the_boxes_of_the_words_they_print() {
    let mut primary = with_word_lines(document(&TWO_ALIKE[..1]), &TWO_ALIKE[..1]);
    primary.internal_document = primary.ocr_internal_document.clone();
    assert!(merge(&mut primary, &document(&[ALPHA_BRAVO_DELTA]), false));
    for document in [&primary.ocr_internal_document, &primary.internal_document] {
        let document = document.as_ref().unwrap();
        assert_eq!(document.elements[0].text, "alpha bravo delta");
        assert_eq!(document.ocr_word_lines, [boxes_of(ALPHA_BRAVO_DELTA)]);
    }
}

/// A raster with a side of no pixels cannot place a box: the read keeps none, and no fraction is infinite or
/// not a number.
#[test]
fn a_changed_read_with_a_side_of_no_pixels_keeps_no_word_boxes() {
    use crate::ocr_metadata_keys::{OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY};
    for side in [
        OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
        OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY,
    ] {
        let mut primary = with_word_lines(document(&TWO_ALIKE[..1]), &TWO_ALIKE[..1]);
        primary.metadata.additional.insert(side.into(), 0.into());
        assert!(merge(&mut primary, &document(&[ALPHA_BRAVO_DELTA]), false));
        let kept = word_lines_of(&primary);
        assert!(kept.is_empty(), "{side}: {kept:?}");
    }
}

/// A read that keeps no word boxes (it was turned or cut up) gets none from the second read.
#[test]
fn a_changed_read_with_no_word_boxes_stays_without() {
    let mut primary = with_word_lines(primary_document(), &[]);
    assert!(merge(&mut primary, &candidate_document(), false));
    assert!(word_lines_of(&primary).is_empty(), "{:?}", word_lines_of(&primary));
}

#[tokio::test]
async fn a_second_read_on_a_smaller_raster_is_moved_to_the_first_raster_one_time() {
    let primary = document(&[
        (
            "alpha bravo delta",
            [10, 10, 300, 40],
            &[
                ("alpha", [10, 10, 70, 40]),
                ("bravo", [80, 10, 140, 40]),
                ("delta", [230, 10, 300, 40]),
            ],
        ),
        (
            "echo golf",
            [10, 130, 300, 160],
            &[("echo", [10, 130, 70, 160]), ("golf", [230, 130, 300, 160])],
        ),
    ]);
    // The same page at half the size, with one more word in each line. ~keep
    let smaller = document(&[
        (
            "alpha bravo charlie delta",
            [5, 5, 150, 20],
            &[
                ("alpha", [5, 5, 35, 20]),
                ("bravo", [40, 5, 70, 20]),
                ("charlie", [75, 5, 110, 20]),
                ("delta", [115, 5, 150, 20]),
            ],
        ),
        (
            "echo foxtrot golf",
            [5, 65, 150, 80],
            &[
                ("echo", [5, 65, 35, 80]),
                ("foxtrot", [50, 65, 100, 80]),
                ("golf", [115, 65, 150, 80]),
            ],
        ),
    ]);

    let (result, _) = run_retry(
        &scan_config(),
        with_raster_frame(primary, 400, 200),
        with_raster_frame(smaller, 200, 100),
        None,
    )
    .await;

    let content = result.unwrap().content;
    assert_eq!(
        content.split_whitespace().collect::<Vec<_>>(),
        ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf"]
    );
}

const SHOWN_LINE: LineSpec = (
    "echo golf",
    [10, 130, 300, 160],
    &[("echo", [10, 130, 70, 160]), ("golf", [230, 130, 300, 160])],
);

/// A first read whose noise filter took the upper line out of the text and left its elements. ~keep
fn read_with_a_filtered_line() -> ExtractedDocument {
    let mut read = document(&[
        (
            "alpha bravo delta",
            [10, 10, 300, 40],
            &[
                ("alpha", [10, 10, 70, 40]),
                ("bravo", [80, 10, 140, 40]),
                ("delta", [230, 10, 300, 40]),
            ],
        ),
        SHOWN_LINE,
    ]);
    let shown = document(&[SHOWN_LINE]);
    read.content = shown.content;
    read.ocr_internal_document = shown.ocr_internal_document;
    read
}

#[test]
fn a_changed_line_that_only_the_elements_hold_still_prints_once() {
    let mut primary = read_with_a_filtered_line();
    assert!(merge(&mut primary, &candidate_document(), false));
    assert_eq!(primary.content, "alpha bravo charlie delta\n\necho golf");
}

#[test]
fn a_changed_line_that_only_the_elements_hold_goes_into_text_without_a_document() {
    let mut primary = read_with_a_filtered_line();
    primary.ocr_internal_document = None;
    assert!(merge(&mut primary, &candidate_document(), false));
    assert_eq!(primary.content, "alpha bravo charlie delta\necho golf");
}

#[test]
fn a_changed_line_that_the_text_holds_in_another_shape_is_not_added() {
    let mut primary = primary_document();
    primary.content = "**alpha bravo delta**".to_owned();
    primary.ocr_internal_document = None;
    assert!(merge(&mut primary, &candidate_document(), false));
    assert_eq!(primary.content, "**alpha bravo delta**");
}

#[test]
fn a_changed_line_inside_a_table_of_the_read_is_not_added() {
    // The second copy, outside the table, leaves the words missing: only the place of the line keeps it out. ~keep
    let row = |top: u32| {
        (
            "alpha bravo delta",
            [10, top, 300, top + 30],
            [
                ("alpha", [10, top, 70, top + 30]),
                ("bravo", [80, top, 140, top + 30]),
                ("delta", [230, top, 300, top + 30]),
            ],
        )
    };
    let (in_table, outside) = (row(10), row(200));
    let mut primary = document(&[
        (in_table.0, in_table.1, &in_table.2),
        SHOWN_LINE,
        (outside.0, outside.1, &outside.2),
    ]);
    let shown = document(&[SHOWN_LINE]);
    primary.content = shown.content;
    primary.ocr_internal_document = shown.ocr_internal_document;
    primary.tables = vec![Arc::new(crate::types::Table {
        bounding_box: Some(BoundingBox {
            x0: 0.0,
            y0: 0.0,
            x1: 400.0,
            y1: 80.0,
        }),
        ..Default::default()
    })];
    assert!(merge(&mut primary, &candidate_document(), false));
    assert_eq!(primary.content, "echo golf");
}

/// The page assembly drops a line that a table prints. A line that only the second read has must not count as one. ~keep
#[test]
fn every_table_of_the_read_notes_the_lines_that_the_second_read_adds() {
    let noted = crate::types::Table {
        ocr_read: crate::types::TableOcrRead(Some(Arc::default())),
        ..Default::default()
    };
    let outside = |table: &crate::types::Table| table.ocr_read.0.as_ref().map(|read| read.outside.clone());
    let mut candidate = candidate_document();
    let below = document(&[(
        "echo golf",
        [10, 200, 200, 230],
        &[("echo", [10, 200, 70, 230]), ("golf", [80, 200, 140, 230])],
    )]);
    candidate.ocr_elements.extend(below.ocr_elements);
    let mut primary = primary_document();
    primary.internal_document = primary.ocr_internal_document.clone();
    primary.tables = vec![Arc::new(noted.clone()), Arc::default()];
    for doc in [&mut primary.ocr_internal_document, &mut primary.internal_document] {
        doc.as_mut().unwrap().tables = vec![noted.clone()];
    }
    assert!(merge(&mut primary, &candidate, false));
    let added = Some(vec!["alpha bravo charlie delta".to_owned(), "echo golf".to_owned()]);
    assert_eq!(outside(&primary.tables[0]), added);
    assert_eq!(outside(&primary.tables[1]), None);
    for doc in [&primary.ocr_internal_document, &primary.internal_document] {
        assert_eq!(outside(&doc.as_ref().unwrap().tables[0]), added);
    }
}

/// The line stands above the table and overlaps it, and the noise filter took it out of the text. The match gave
/// it to a cell of the table, which does not print it. ~keep
#[test]
fn a_changed_line_outside_a_table_is_added_even_when_it_is_matched_to_a_cell() {
    let mut table = annotated_letters_table();
    table.cells = vec![vec!["Alpha".to_owned()]];
    table.columns = Some(vec!["Alpha".to_owned()]);
    table.cell_annotations.truncate(1);
    table.bounding_box = Some(BoundingBox {
        x0: 0.0,
        y0: 100.0,
        x1: 300.0,
        y1: 200.0,
    });
    let mut primary = document(&[("Alpha", [10, 70, 70, 110], &[("Alpha", [10, 70, 70, 110])])]);
    primary.content = crate::table_to_markdown(&table).trim_end().to_owned();
    primary.ocr_internal_document = None;
    let location = TableCellLocation {
        table_bounds: table_bounds(&table),
        ..table_cell_location(0, 0, 0)
    };
    primary.tables = vec![Arc::new(table)];
    let lines = build_lines(&primary.ocr_elements, false);
    let change = LineChange {
        line_index: 0,
        old_text: "Alpha".into(),
        new_text: "Delta".into(),
        bounds: lines[0].bounds,
        added_words: Vec::new(),
        replaced_words: Vec::new(),
        table_cell: Some(location),
        words: lines[0].words.clone(),
    };
    apply_changes(&mut primary, &lines, &[change], &[]);
    assert_eq!(
        primary.content.lines().filter(|line| *line == "Delta").count(),
        1,
        "{}",
        primary.content
    );
}

#[test]
fn a_line_only_the_second_read_has_stays_out_of_the_rows_of_a_table() {
    let table = annotated_letters_table();
    let markdown = crate::table_to_markdown(&table).trim_end().to_owned();
    let mut primary = document(&[("intro", [10, 10, 70, 30], &[("intro", [10, 10, 70, 30])])]);
    primary.content = format!("intro\n{markdown}");
    primary.ocr_internal_document = None;
    primary.tables = vec![Arc::new(table)];
    let lines = build_lines(&primary.ocr_elements, false);
    let new_line = |text: &str, after_line| NewLine {
        candidate_index: 0,
        text: text.to_owned(),
        bounds: lines[0].bounds,
        words: Vec::new(),
        after_line,
        before_line: None,
        in_gap: false,
    };
    let new_lines = [
        new_line("above", Some(0)),
        new_line("below one", None),
        new_line("below two", None),
    ];
    apply_changes(&mut primary, &lines, &[], &new_lines);
    assert_eq!(
        primary.content,
        format!("intro\nabove\n\n{markdown}\n\nbelow one\nbelow two")
    );
}

#[test]
fn a_changed_line_matched_to_a_table_cell_without_a_box_goes_into_the_cell_only() {
    let mut primary = read_with_a_filtered_line();
    primary.tables = vec![Arc::new(crate::types::Table {
        cells: vec![vec!["alpha bravo delta".to_owned()]],
        ..Default::default()
    })];
    assert!(merge(&mut primary, &candidate_document(), false));
    assert_eq!(primary.content, "echo golf");
    assert_eq!(primary.tables[0].cells[0][0], "alpha bravo charlie delta");
}

/// The backend joins a word that wraps across two lines, so neither line stands in the text as the elements
/// hold it. ~keep
#[test]
fn a_changed_line_that_the_text_holds_with_a_joined_word_is_not_added() {
    let mut primary = document(&[
        (
            "alpha bravo del-",
            [10, 10, 300, 40],
            &[
                ("alpha", [10, 10, 70, 40]),
                ("bravo", [80, 10, 140, 40]),
                ("del-", [230, 10, 300, 40]),
            ],
        ),
        (
            "ta echo",
            [10, 50, 300, 80],
            &[("ta", [10, 50, 40, 80]), ("echo", [50, 50, 110, 80])],
        ),
    ]);
    primary.content = "alpha bravo delta\necho".to_owned();
    primary.ocr_internal_document = None;
    let candidate = document(&[(
        "alpha bravo charlie del-",
        [10, 10, 300, 40],
        &[
            ("alpha", [10, 10, 70, 40]),
            ("bravo", [80, 10, 140, 40]),
            ("charlie", [150, 10, 220, 40]),
            ("del-", [230, 10, 300, 40]),
        ],
    )]);
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "alpha bravo delta\necho");
}

/// The text after a second read added `charlie` to the line `words` of the elements, when the text of the
/// first read is `text`.
fn text_after_a_change(words: &[&str], text: &str) -> String {
    let read = |words: &[&str]| {
        let boxed: Vec<(String, [u32; 4])> = (0u32..)
            .zip(words)
            .map(|(place, word)| ((*word).to_owned(), [10 + place * 70, 10, 70 + place * 70, 40]))
            .collect();
        let width = boxed.last().unwrap().1[2];
        document_owned(&[(words.join(" "), [10, 10, width, 40], boxed)])
    };
    let mut primary = read(words);
    primary.content = text.to_owned();
    primary.ocr_internal_document = None;
    let mut longer = words.to_vec();
    longer.push("charlie");
    assert!(merge(&mut primary, &read(&longer), false));
    primary.content
}

#[test]
fn a_line_is_added_only_when_most_of_its_words_are_missing() {
    let cases: [(&[&str], &str, bool); 7] = [
        (&["alpha", "bravo", "delta", "echo"], "alpha bravo", false),
        (&["alpha", "bravo", "delta", "echo"], "alpha", true),
        (&["alpha", "bravo"], "golf", true),
        (&["alpha", "bravo"], "alpha", false),
        (&["alpha"], "golf", true),
        (&["alpha", "bravo", "delta", "97"], "alpha bravo delta", false),
        (&["alpha", "bravo", "delta", "97"], "alpha bravo 97", false),
    ];
    for (words, text, added) in cases {
        let expected = if added {
            format!("{text}\n{} charlie", words.join(" "))
        } else {
            text.to_owned()
        };
        assert_eq!(text_after_a_change(words, text), expected, "{words:?} in {text:?}");
    }
}

/// A read of one line for each text and top edge, with one box for each word.
fn read_of_lines(lines: &[(&str, u32)]) -> ExtractedDocument {
    let lines: Vec<_> = lines
        .iter()
        .map(|(text, top)| {
            let boxed: Vec<(String, [u32; 4])> = (0u32..)
                .zip(text.split(' '))
                .map(|(place, word)| (word.to_owned(), [10 + place * 70, *top, 70 + place * 70, top + 30]))
                .collect();
            let width = boxed.last().unwrap().1[2];
            ((*text).to_owned(), [10, *top, width, top + 30], boxed)
        })
        .collect();
    document_owned(&lines)
}

/// The text after a second read added a word to `changed`, the first line of `first`, when the text of the
/// first read is `text` and a table covers the page from 190 down. The text must stay as it is.
fn assert_the_line_prints_once(first: &[(&str, u32)], text: &str) {
    let mut primary = read_of_lines(first);
    primary.content = text.to_owned();
    primary.ocr_internal_document = None;
    primary.tables = vec![Arc::new(crate::types::Table {
        bounding_box: Some(BoundingBox {
            x0: 0.0,
            y0: 190.0,
            x1: 600.0,
            y1: 300.0,
        }),
        ..Default::default()
    })];
    let (changed, top) = first[0];
    let longer = format!("{changed} window");
    assert!(merge(&mut primary, &read_of_lines(&[(&longer, top)]), false));
    assert_eq!(primary.content, text);
}

#[test]
fn a_line_with_a_mark_on_an_amount_that_a_table_also_holds_prints_once() {
    assert_the_line_prints_once(
        &[
            ("harbor 1,250_ council garden", 10),
            ("echo golf", 60),
            ("garden 1,250", 200),
            ("market 2024", 250),
        ],
        "harbor 1,250 council garden\necho golf",
    );
}

#[test]
fn a_line_that_the_text_holds_without_a_mark_does_not_take_the_words_of_a_removed_line() {
    assert_the_line_prints_once(
        &[("alpha bravo_", 10), ("lima mike", 60), ("alpha bravo", 110)],
        "lima mike\nalpha bravo",
    );
}

#[test]
fn a_line_does_not_count_the_words_of_a_table_row_as_missing() {
    assert_the_line_prints_once(&[("alpha 12 delta", 10), ("alpha 12", 200)], "alpha 12 deta");
}

/// A first read of one table row whose label and number are separate lines, each a cell of its own.
fn ledger_row(number: &str, confidence: f64) -> ExtractedDocument {
    let read = document(&[
        (
            "Bridge repair",
            [100, 100, 400, 140],
            &[("Bridge", [100, 100, 220, 140]), ("repair", [230, 100, 400, 140])],
        ),
        (number, [600, 100, 800, 140], &[(number, [600, 100, 800, 140])]),
    ]);
    let mut read = with_recognition_confidence(read, confidence);
    let table = crate::types::Table {
        cells: vec![vec!["Bridge repair".to_owned(), number.to_owned()]],
        page_number: 1,
        ..Default::default()
    };
    read.content = crate::table_to_markdown(&table).trim_end().to_owned();
    read.tables = vec![Arc::new(table)];
    read
}

#[test]
fn a_more_confident_second_number_does_not_overwrite_a_table_cell() {
    let mut primary = ledger_row("8681326716", 0.4);
    let candidate = with_recognition_confidence(ledger_row("6681326716", 0.9), 0.9);
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.tables[0].cells, [["Bridge repair", "8681326716 6681326716"]]);
    assert_eq!(primary.content, crate::table_to_markdown(&primary.tables[0]).trim_end());
    assert_eq!(words_of(&primary), ["Bridge", "repair", "8681326716", "6681326716"]);
}

#[test]
fn a_less_confident_second_number_is_kept_beside_the_first_one() {
    let read = |number: &str| {
        let text = format!("Roof inspection {number}");
        document(&[(
            text.as_str(),
            [100, 100, 800, 140],
            &[
                ("Roof", [100, 100, 180, 140]),
                ("inspection", [190, 100, 400, 140]),
                (number, [600, 100, 800, 140]),
            ],
        )])
    };
    let mut primary = read("1385202731");
    let candidate = with_recognition_confidence(read("1388202731"), 0.5);
    assert!(merge(&mut primary, &candidate, false));
    assert_eq!(primary.content, "Roof inspection 1385202731 1388202731");
    assert_eq!(words_of(&primary), ["Roof", "inspection", "1385202731", "1388202731"]);
}

/// On a turned page the second read still adds the words the first one lacks.
#[test]
fn a_second_number_of_a_turned_page_is_left_out() {
    let mut primary = document(&[(
        "Roof 77,078",
        [100, 100, 800, 140],
        &[("Roof", [100, 100, 180, 140]), ("77,078", [600, 100, 800, 140])],
    )]);
    primary.metadata.additional.insert(
        crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY.into(),
        true.into(),
    );
    let candidate = document(&[(
        "Roof inspection 17,078",
        [100, 100, 800, 140],
        &[
            ("Roof", [100, 100, 180, 140]),
            ("inspection", [190, 100, 400, 140]),
            ("17,078", [600, 100, 800, 140]),
        ],
    )]);
    assert!(merge(&mut primary, &candidate, false));
    // A word that the first read lacks prints in a paragraph of its own here.
    assert_eq!(primary.content, "Roof 77,078\n\ninspection");
}

#[test]
fn a_second_number_of_a_table_row_line_prints_below_the_table() {
    let read = |number: &str| {
        let text = format!("Playground sand {number}");
        document(&[(
            text.as_str(),
            [100, 200, 800, 240],
            &[
                ("Playground", [100, 200, 300, 240]),
                ("sand", [310, 200, 400, 240]),
                (number, [600, 200, 800, 240]),
            ],
        )])
    };
    let mut primary = read("454226");
    let table = crate::types::Table {
        cells: vec![vec!["Playground sand".to_owned(), "454226".to_owned()]],
        page_number: 1,
        bounding_box: Some(BoundingBox {
            x0: 0.0,
            y0: 190.0,
            x1: 900.0,
            y1: 300.0,
        }),
        ..Default::default()
    };
    let markdown = crate::table_to_markdown(&table).trim_end().to_owned();
    primary.content = markdown.clone();
    primary.ocr_internal_document = None;
    primary.tables = vec![Arc::new(table)];
    assert!(merge(&mut primary, &read("484226"), false));
    assert_eq!(primary.content, format!("{markdown}\n\n484226"));
    assert_eq!(primary.tables[0].cells, [["Playground sand", "454226"]]);
}

#[tokio::test]
async fn optional_retry_failure_of_the_unbinarized_read_is_reported() {
    let primary = ExtractedDocument {
        content: "alpha bravo".into(),
        ..Default::default()
    };

    let selected = reread_if_eligible(None, Some(OcrConfig::default()), primary, |_| async {
        Err(crate::XbergError::ocr("engine stopped at /private/model"))
    })
    .await
    .unwrap();

    assert_eq!(selected.content, "alpha bravo");
    assert_eq!(selected.processing_warnings.len(), 1);
    assert_eq!(
        selected.processing_warnings[0].message,
        "Optional OCR retry (unbinarized) failed (ocr); kept the first read."
    );
}

#[tokio::test]
async fn an_auto_rotate_request_still_takes_the_second_read() {
    let config = OcrConfig {
        auto_rotate: Some(true),
        ..scan_config()
    };
    let (result, calls) = run_retry(&config, primary_document(), candidate_document(), None).await;
    assert_eq!(result.unwrap().content, "alpha bravo charlie delta");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].auto_rotate, Some(true));
}

#[tokio::test]
async fn a_second_read_turned_another_way_is_not_merged() {
    let mut candidate = candidate_document();
    candidate.metadata.additional.insert(
        crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY.into(),
        true.into(),
    );
    let (result, calls) = run_retry(&scan_config(), primary_document(), candidate, None).await;
    assert_eq!(calls.len(), 1);
    assert_eq!(result.unwrap().content, "alpha bravo delta");
}

#[test]
#[cfg(all(auto_rotate, feature = "pdf", feature = "ocr"))]
fn a_merged_read_keeps_the_page_as_the_first_read_left_it_when_the_caller_asks() {
    let first = document(&[("alpha", [10, 10, 70, 40], &[("alpha", [10, 10, 70, 40])])]);
    let second = document(&[(
        "alpha bravo",
        [10, 10, 140, 40],
        &[("alpha", [10, 10, 70, 40]), ("bravo", [80, 10, 140, 40])],
    )]);
    let mut merged = first.clone();
    assert!(merge(&mut merged, &second, true));
    assert_eq!(merged.content.trim(), "alpha bravo");
    let kept = merged.ocr_first_read.as_deref().expect("the first read is kept");
    assert_eq!(
        serde_json::to_string(kept).unwrap(),
        serde_json::to_string(&first).unwrap()
    );
    let mut unchanged = first.clone();
    assert!(!merge(&mut unchanged, &first, true));
    assert!(
        unchanged.ocr_first_read.is_none(),
        "a second read that adds nothing keeps no copy"
    );
}

const NUMBER_ROWS: [[&str; 5]; 4] = [
    ["3.01", "2489", "3481", "3481", "1631"],
    ["3.02", "2452", "3466", "2903", "1618"],
    ["3.03", "2416", "3452", "2914", "1604"],
    ["3.04", "2380", "3437", "2926", "1591"],
];

/// A read of [`NUMBER_ROWS`] without the word at `(row, column)` of `missing`, its boxes turned by
/// `turn` pixels of height per pixel of width, as an undeskewed raster holds them.
fn number_table_read(turn: f64, missing: Option<(usize, usize)>) -> ExtractedDocument {
    let lines: Vec<OwnedLineSpec> = NUMBER_ROWS
        .iter()
        .enumerate()
        .map(|(row, cells)| {
            let words: Vec<(String, [u32; 4])> = cells
                .iter()
                .enumerate()
                .filter(|(column, _)| missing != Some((row, *column)))
                .map(|(column, cell)| {
                    let (x, y) = (100 + 500 * column as u32, 200 + 100 * row as u32);
                    let left = x + (turn * f64::from(y)).round() as u32;
                    let top = y - (turn * f64::from(x)).round() as u32;
                    ((*cell).to_owned(), [left, top, left + 90, top + 30])
                })
                .collect();
            let bounds = words.iter().fold([u32::MAX, u32::MAX, 0, 0], |line, (_, word)| {
                [
                    line[0].min(word[0]),
                    line[1].min(word[1]),
                    line[2].max(word[2]),
                    line[3].max(word[3]),
                ]
            });
            let text = words
                .iter()
                .map(|(word, _)| word.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            (text, bounds, words)
        })
        .collect();
    document_owned(&lines)
}

fn printed_lines(document: &ExtractedDocument) -> Vec<&str> {
    document.content.lines().filter(|line| !line.is_empty()).collect()
}

#[test]
fn a_turned_second_read_of_the_same_numbers_adds_none_of_them_again() {
    let mut primary = number_table_read(0.0, None);
    let content = primary.content.clone();
    assert!(!merge(&mut primary, &number_table_read(0.04, None), false));
    assert_eq!(primary.content, content);
    assert_eq!(
        printed_lines(&primary),
        [
            "3.01 2489 3481 3481 1631",
            "3.02 2452 3466 2903 1618",
            "3.03 2416 3452 2914 1604",
            "3.04 2380 3437 2926 1591",
        ]
    );
    assert_eq!(words_of(&primary), NUMBER_ROWS.concat());
}

/// At this turn a line's box reaches over the next row, so the words of one second-read line come from two rows.
#[test]
fn a_turned_second_read_whose_lines_mix_two_rows_adds_no_number_again() {
    let mut primary = number_table_read(0.0, None);
    let content = primary.content.clone();
    let second = number_table_read(0.07, None);
    let rows: Vec<Vec<String>> = build_lines(&second.ocr_elements, true)
        .iter()
        .map(|line| line.words.iter().map(|word| word.text.clone()).collect())
        .collect();
    assert!(
        rows.iter().zip(&NUMBER_ROWS).any(|(read, row)| read != row),
        "the lines mix two rows: {rows:?}"
    );
    merge(&mut primary, &second, false);
    assert_eq!(primary.content, content);
    assert_eq!(words_of(&primary), NUMBER_ROWS.concat());
}

#[test]
fn a_turned_second_read_adds_the_missing_one_of_two_equal_neighbouring_numbers() {
    for turn in [0.04, 0.07] {
        let mut primary = number_table_read(0.0, Some((0, 3)));
        assert!(merge(&mut primary, &number_table_read(turn, None), false));
        assert_eq!(
            printed_lines(&primary),
            [
                "3.01 2489 3481 3481 1631",
                "3.02 2452 3466 2903 1618",
                "3.03 2416 3452 2914 1604",
                "3.04 2380 3437 2926 1591",
            ],
            "turn {turn}"
        );
        assert_eq!(words_of(&primary).iter().filter(|word| **word == "3481").count(), 2);
        assert_eq!(words_of(&primary).len(), 20);
    }
}

/// The rows are 24 pixels apart, and boxes 32 pixels tall reach into the next row, so the second read holds
/// both rows in one line.
#[test]
fn a_second_read_line_over_two_close_rows_adds_no_number_of_the_other_row() {
    let first = document(&[
        (
            "4717 10.76 911",
            [100, 100, 500, 118],
            &[
                ("4717", [100, 100, 148, 118]),
                ("10.76", [220, 100, 270, 118]),
                ("911", [360, 100, 396, 118]),
            ],
        ),
        (
            "4712 10.83 920",
            [100, 124, 500, 156],
            &[
                ("4712", [100, 124, 148, 142]),
                ("10.83", [220, 124, 270, 156]),
                ("920", [360, 124, 396, 142]),
            ],
        ),
    ]);
    for adjacent_row_read in ["10.76", "10.16"] {
        let second = document(&[(
            &format!("4712 {adjacent_row_read} 10.83 920"),
            [100, 100, 500, 156],
            &[
                ("4712", [100, 124, 148, 142]),
                (adjacent_row_read, [220, 100, 270, 118]),
                ("10.83", [220, 124, 270, 156]),
                ("920", [360, 124, 396, 142]),
            ],
        )]);
        let mut merged = first.clone();
        assert!(!merge(&mut merged, &second, false), "{adjacent_row_read}");
        assert_eq!(merged.content, first.content);
    }
}

#[test]
fn a_piece_of_a_number_the_first_read_prints_whole_is_not_added() {
    let first = document(&[(
        "4.483 88,302,100",
        [100, 100, 400, 118],
        &[("4.483", [100, 100, 150, 118]), ("88,302,100", [300, 100, 400, 118])],
    )]);
    let second = document(&[(
        "4. 483 8,302,100",
        [100, 100, 400, 118],
        &[
            ("4.", [100, 100, 115, 118]),
            ("483", [120, 100, 150, 118]),
            ("8,302,100", [310, 100, 400, 118]),
        ],
    )]);
    let mut merged = first.clone();
    assert!(!merge(&mut merged, &second, false));
    assert_eq!(merged.content, first.content);
}

#[test]
fn a_shorter_number_that_fills_the_place_of_a_longer_one_is_printed_beside_it() {
    let read = |number: &str| {
        document(&[(
            &format!("Total Revenues {number}"),
            [100, 100, 400, 118],
            &[
                ("Total", [100, 100, 150, 118]),
                ("Revenues", [160, 100, 250, 118]),
                (number, [300, 100, 400, 118]),
            ],
        )])
    };
    let mut merged = read("188,302,100");
    assert!(merge(&mut merged, &read("88,302,100"), false));
    assert_eq!(printed_lines(&merged), ["Total Revenues 188,302,100 88,302,100"]);
}

#[test]
fn directional_numeric_confusions_are_suppressed_only_at_the_same_place() {
    let read = |number: &str, number_bounds: [u32; 4]| {
        document(&[(
            &format!("Total Revenues {number}"),
            [100, 100, 600, 118],
            &[
                ("Total", [100, 100, 150, 118]),
                ("Revenues", [160, 100, 250, 118]),
                (number, number_bounds),
            ],
        )])
    };
    let merged = |first: &str, second: &str, bounds: [u32; 4]| {
        let mut primary = read(first, [300, 100, 420, 118]);
        merge(&mut primary, &read(second, bounds), false);
        printed_lines(&primary).join("|")
    };
    let same = [300, 100, 420, 118];
    assert_eq!(merged("77,350", "71,350", same), "Total Revenues 77,350");
    assert_eq!(merged("85,782,800", "89,782,800", same), "Total Revenues 85,782,800");
    assert_eq!(merged("17,350", "77,350", same), "Total Revenues 17,350 77,350");
    assert_eq!(
        merged("89,782,800", "85,782,800", same),
        "Total Revenues 89,782,800 85,782,800"
    );
    assert_eq!(
        merged("75", "19", same),
        "Total Revenues 75 19",
        "two differences remain distinct"
    );
    assert_eq!(merged("77,350", "78,350", same), "Total Revenues 77,350 78,350");
    assert_eq!(merged("-75", "+15", same), "Total Revenues -75 +15");
    assert_eq!(merged("7.5", "15", same), "Total Revenues 7.5 15");
    assert_eq!(
        merged("77,350", "71,350", [450, 100, 570, 118]),
        "Total Revenues 77,350 71,350",
        "a different location remains a separate number"
    );
}

/// The row `Snow removal 21` of a tinted scan: the first read is sure of `21`, the second reads `2` and is not.
#[test]
fn an_unsure_second_number_that_lost_a_digit_is_not_added() {
    let read = |number: &str, confidence: f64| {
        let mut read = document(&[(
            &format!("Snow removal {number}"),
            [100, 100, 342, 118],
            &[
                ("Snow", [100, 100, 150, 118]),
                ("removal", [160, 100, 250, 118]),
                (number, [300, 100, 342, 118]),
            ],
        )]);
        for word in &mut read.ocr_elements {
            if word.text == number {
                word.confidence.recognition = confidence;
            }
        }
        read
    };
    let merged = |first: (&str, f64), second: (&str, f64)| {
        let mut merged = read(first.0, first.1);
        merge(&mut merged, &read(second.0, second.1), false);
        printed_lines(&merged).join("|")
    };
    assert_eq!(merged(("21", 0.97), ("2", 0.56)), "Snow removal 21");
    assert_eq!(
        merged(("21", 0.97), ("2", 0.8)),
        "Snow removal 21 2",
        "a surer reading counts"
    );
    assert_eq!(
        merged(("21", 0.7), ("2", 0.56)),
        "Snow removal 21 2",
        "the first read is unsure too"
    );
    assert_eq!(
        merged(("21", 0.97), ("27", 0.56)),
        "Snow removal 21 27",
        "another digit is another number"
    );
}

/// Where the first read is surer, a second number without the first digits is a cut copy (#4963).
#[test]
fn a_less_sure_second_number_without_the_first_digits_is_not_added() {
    let read = |number: &str, confidence: f64| {
        let mut read = document(&[(
            &format!("Total Revenues {number}"),
            [100, 100, 560, 118],
            &[
                ("Total", [100, 100, 150, 118]),
                ("Revenues", [160, 100, 260, 118]),
                (number, [440, 100, 560, 118]),
            ],
        )]);
        for word in &mut read.ocr_elements {
            if word.text == number {
                word.confidence.recognition = confidence;
            }
        }
        read
    };
    let merged = |first: (&str, f64), second: (&str, f64)| {
        let mut merged = read(first.0, first.1);
        merge(&mut merged, &read(second.0, second.1), false);
        printed_lines(&merged).join("|")
    };
    assert_eq!(
        merged(("90,772,900", 0.91), ("772,900", 0.9)),
        "Total Revenues 90,772,900"
    );
    assert_eq!(
        merged(("90,772,900", 0.9), ("772,900", 0.91)),
        "Total Revenues 90,772,900 772,900",
        "the second read is surer"
    );
    assert_eq!(
        merged(("90,772,900", 0.91), ("90,772", 0.9)),
        "Total Revenues 90,772,900 90,772",
        "a number without the last digits was often the right one"
    );
    assert_eq!(
        merged(("90,772,900", 0.91), ("0,712,900", 0.9)),
        "Total Revenues 90,772,900 0,712,900",
        "another digit is another number"
    );
}

#[test]
fn words_of_one_column_keep_the_known_scale_of_the_frame() {
    let known = AxisFit {
        scale: 0.5,
        offset: 0.0,
    };
    for anchors in [vec![(300.0, 150.0); 2], vec![(300.0, 150.0); 5]] {
        let fit = fit_axis(&anchors, known);
        assert_eq!((fit.map(1000.0), fit.map(1200.0)), (500.0, 600.0));
    }
}

/// The first read orders this line from right to left, so `2` stands left of `1`.
#[test]
fn an_added_word_leaves_the_reading_order_of_the_first_read_as_it_is() {
    let word = |text: &str, left: f64, element_index| Word {
        key: word_key(text),
        text: text.to_owned(),
        bounds: BoxBounds {
            left,
            top: 0.0,
            right: left + 50.0,
            bottom: 20.0,
        },
        confidence: 0.9,
        corroborated: false,
        element_index,
        original: None,
    };
    let words = vec![word("2", 0.0, Some(3)), word("1", 300.0, Some(2))];
    let line = TextLine {
        bounds: union_word_bounds(&words),
        words,
        line_element_index: Some(1),
        page_number: None,
        original_text: "1 2".to_owned(),
    };
    let added = word("new", 100.0, None);
    let added = AddedWord {
        key: added.key,
        text: added.text,
        bounds: added.bounds,
        confidence: added.confidence,
        original: OcrElement::default(),
    };
    let text = |mode| {
        join_words(&assemble_line_words(
            &line,
            std::slice::from_ref(&added),
            &BTreeMap::new(),
            mode,
        ))
    };
    assert_eq!(text(MergeMode::AddOnly), "1 2 new");
    assert_eq!(
        text(MergeMode::Replace),
        "2 new 1",
        "scanned pages are ordered as before"
    );
}

/// The second reading is narrower than the word it re-reads, so its middle lies before that word's.
#[test]
fn added_words_stand_at_the_same_place_in_the_text_and_in_the_elements() {
    let total = [100, 10, 300, 40];
    let (change, due) = (("CHANGE", [400, 10, 600, 40]), ("DUE", [700, 10, 800, 40]));
    let mut primary = document(&[("rOTAL CHANGE DUE", [100, 10, 800, 40], &[("rOTAL", total), change, due])]);
    for element in &mut primary.ocr_elements {
        if element.text == "rOTAL" {
            element.confidence.recognition = 0.4;
        }
    }
    let candidate = document(&[(
        "TOTAL CHANGE DUE",
        [100, 10, 800, 40],
        &[("TOTAL", [100, 10, 250, 40]), change, due],
    )]);
    assert!(super::merge(&mut primary, &candidate, None, false, MergeMode::AddOnly));
    assert_eq!(primary.content.trim_end(), "rOTAL TOTAL CHANGE DUE");
    assert_eq!(words_of(&primary), ["rOTAL", "TOTAL", "CHANGE", "DUE"]);
}

/// The second read holds a new line and any of the three lines of the first read, so the new line has a
/// shared line before it, behind it, or both, and not always the one next to it.
#[test]
fn an_added_line_stands_at_the_same_place_in_the_text_and_in_the_elements() {
    let row = |top: u32| [100, top, 300, top + 30];
    let rows = [("alpha", row(100)), ("bravo", row(300)), ("charlie", row(400))];
    let page = |rows: &[(&str, [u32; 4])]| {
        let lines: Vec<OwnedLineSpec> = rows
            .iter()
            .map(|(text, bounds)| ((*text).to_owned(), *bounds, vec![((*text).to_owned(), *bounds)]))
            .collect();
        document_owned(&lines)
    };
    let texts = |document: &ExtractedDocument, level| -> Vec<String> {
        let elements = document.ocr_elements.iter().filter(|element| element.level == level);
        elements.map(|element| element.text.clone()).collect()
    };
    for (top, shared, with_internal) in [50, 200, 350, 500]
        .into_iter()
        .flat_map(|top| (1..8_u8).flat_map(move |shared| [(top, shared, true), (top, shared, false)]))
    {
        let case = format!("new line at {top}, shared lines {shared:03b}, internal document {with_internal}");
        let mut primary = page(&rows);
        if !with_internal {
            primary.ocr_internal_document = None;
        }
        let mut candidate: Vec<_> = (0..3)
            .filter(|index| shared >> index & 1 == 1)
            .map(|index| rows[index])
            .collect();
        candidate.push(("NEW", row(top)));
        candidate.sort_by_key(|(_, bounds)| bounds[1]);
        assert!(
            super::merge(&mut primary, &page(&candidate), None, false, MergeMode::AddOnly),
            "{case}"
        );
        let text: Vec<_> = primary.content.split_whitespace().collect();
        assert_eq!(text.len(), 4, "{case}: {text:?}");
        assert_eq!(texts(&primary, OcrElementLevel::Line), text, "{case}");
        assert_eq!(texts(&primary, OcrElementLevel::Word), text, "{case}");
        if shared == 0b111 || [(350, 0b101), (200, 0b110)].contains(&(top, shared)) {
            let above = rows.iter().filter(|(_, bounds)| bounds[1] < top).count();
            assert_eq!(text[above], "NEW", "{case}: {text:?}");
        }
    }
}

/// Two new lines between the same two lines, each nearer to another one of them, keep the order of the
/// second read in every view.
#[test]
fn two_lines_added_in_one_gap_keep_their_order_in_every_view() {
    let rows = [
        ("alpha", [0, 100, 100, 130]),
        ("first", [1000, 150, 1100, 180]),
        ("second", [0, 250, 100, 280]),
        ("charlie", [1000, 300, 1100, 330]),
    ];
    let page = |rows: &[(&str, [u32; 4])]| {
        let lines: Vec<OwnedLineSpec> = rows
            .iter()
            .map(|(text, bounds)| ((*text).to_owned(), *bounds, vec![((*text).to_owned(), *bounds)]))
            .collect();
        document_owned(&lines)
    };
    for (separator, with_internal) in [("\n", true), ("\n", false), ("\n\n", false)] {
        let mut primary = page(&[rows[0], rows[3]]);
        if !with_internal {
            primary.ocr_internal_document = None;
            primary.content = ["alpha", "charlie"].join(separator);
        }
        assert!(super::merge(
            &mut primary,
            &page(&rows),
            None,
            false,
            MergeMode::AddOnly
        ));
        let expected = ["alpha", "first", "second", "charlie"];
        let text: Vec<_> = primary.content.split_whitespace().collect();
        assert_eq!(text, expected, "{separator:?}, internal document {with_internal}");
        for level in [OcrElementLevel::Line, OcrElementLevel::Word] {
            let elements = primary.ocr_elements.iter().filter(|element| element.level == level);
            let texts: Vec<_> = elements.map(|element| element.text.as_str()).collect();
            assert_eq!(texts, expected, "{separator:?}, internal document {with_internal}");
        }
    }
}

/// Too few words are shared for the two lines to match, so the second line counts as new, but the word it
/// shares is printed already, on a line longer or shorter than the second one.
#[test]
fn a_line_added_to_a_photo_does_not_repeat_a_word_of_the_first_read() {
    let alpha = ("alpha", [100, 10, 200, 40]);
    let long = [alpha, ("bravo", [500, 10, 600, 40]), ("charlie", [800, 10, 900, 40])];
    let candidate = document(&[(
        "alpha NEW EXTRA",
        [100, 10, 400, 40],
        &[alpha, ("NEW", [210, 10, 290, 40]), ("EXTRA", [300, 10, 400, 40])],
    )]);
    let candidate = with_recognition_confidence(candidate, 0.9);
    for (first, expected) in [
        (
            ("alpha bravo charlie", [100, 10, 900, 40], &long[..]),
            vec!["EXTRA", "NEW", "alpha", "bravo", "charlie"],
        ),
        (("alpha", alpha.1, &long[..1]), vec!["EXTRA", "NEW", "alpha"]),
    ] {
        let mut primary = with_recognition_confidence(document(&[first]), 0.4);
        assert!(super::merge(&mut primary, &candidate, None, false, MergeMode::AddOnly));
        let mut words = words_of(&primary);
        words.sort_unstable();
        assert_eq!(words, expected);
        let mut text: Vec<_> = primary.content.split_whitespace().collect();
        text.sort_unstable();
        assert_eq!(text, expected);
    }
}

/// The first read has one `1`, the second read has two beside each other. Only the one that the first read has
/// is left out, in whichever order the two stand.
#[test]
fn a_line_added_to_a_photo_keeps_the_second_print_of_a_repeated_word() {
    for (known, other) in [
        ([100, 10, 110, 40], [120, 10, 130, 40]),
        ([120, 10, 130, 40], [100, 10, 110, 40]),
    ] {
        let mut primary = with_recognition_confidence(document(&[("1", known, &[("1", known)])]), 0.4);
        let candidate = document(&[(
            "1 1 ITEM TOTAL",
            [100, 10, 400, 40],
            &[
                ("1", known.min(other)),
                ("1", known.max(other)),
                ("ITEM", [150, 10, 250, 40]),
                ("TOTAL", [270, 10, 400, 40]),
            ],
        )]);
        let candidate = with_recognition_confidence(candidate, 0.9);
        assert!(super::merge(&mut primary, &candidate, None, false, MergeMode::AddOnly));
        let expected = ["1", "1", "ITEM", "TOTAL"];
        let mut words = words_of(&primary);
        words.sort_unstable();
        assert_eq!(words, expected);
        let mut text: Vec<_> = primary.content.split_whitespace().collect();
        text.sort_unstable();
        assert_eq!(text, expected);
    }
}

/// Both reads have two `1`. The second of the second read is nearest to the first of the first read, but pairing
/// those two would leave the other one without a partner.
#[test]
fn a_line_added_to_a_photo_does_not_repeat_either_of_two_near_copies_of_a_word() {
    let (left, right) = ([100, 10, 110, 40], [140, 10, 150, 40]);
    let primary = document(&[("1", left, &[("1", left)]), ("1", right, &[("1", right)])]);
    let mut primary = with_recognition_confidence(primary, 0.4);
    let candidate = document(&[(
        "1 1 ITEM TOTAL",
        [80, 10, 400, 40],
        &[
            ("1", [80, 10, 90, 40]),
            ("1", [110, 10, 120, 40]),
            ("ITEM", [170, 10, 250, 40]),
            ("TOTAL", [270, 10, 400, 40]),
        ],
    )]);
    let candidate = with_recognition_confidence(candidate, 0.9);
    assert!(super::merge(&mut primary, &candidate, None, false, MergeMode::AddOnly));
    let mut words = words_of(&primary);
    words.sort_unstable();
    assert_eq!(words, ["1", "1", "ITEM", "TOTAL"]);
}

/// The cells of Mach 3.31 and 3.32 of a tilted table. The second read holds `55.` of the upper row in the line
/// of the lower one, where the first read has `53.` in the upper row.
#[test]
fn another_reading_of_a_number_in_the_row_above_prints_beside_that_number() {
    let first = document(&[
        (
            "2.02074 53. 393",
            [1264, 1258, 1475, 1276],
            &[
                ("2.02074", [1264, 1258, 1322, 1276]),
                ("53.", [1405, 1258, 1428, 1276]),
                ("393", [1441, 1258, 1475, 1276]),
            ],
        ),
        (
            "2.03165 55. 564",
            [1263, 1281, 1475, 1301],
            &[
                ("2.03165", [1263, 1281, 1324, 1301]),
                ("55.", [1405, 1282, 1428, 1300]),
                ("564", [1441, 1282, 1475, 1301]),
            ],
        ),
    ]);
    let second = document(&[(
        "2.03165 55. 55. 564",
        [1263, 1258, 1475, 1301],
        &[
            ("2.03165", [1263, 1281, 1324, 1301]),
            ("55.", [1405, 1258, 1428, 1276]),
            ("55.", [1405, 1282, 1428, 1300]),
            ("564", [1441, 1282, 1475, 1301]),
        ],
    )]);
    let mut merged = first;
    merge(&mut merged, &second, false);
    assert_eq!(printed_lines(&merged), ["2.02074 53. 55. 393", "2.03165 55. 564"]);
}

/// A page that is not a known scan, whose first read reports that its threshold took pale text away.
fn read_without_pale_strokes() -> ExtractedDocument {
    let mut read = document(&[("black", [10, 10, 70, 40], &[("black", [10, 10, 70, 40])])]);
    read.ocr_read_receipt = Some(OcrReadReceipt {
        pale_strokes_lost: true,
        ..Default::default()
    });
    read
}

#[test]
fn a_picture_that_lost_pale_text_takes_the_second_read_without_being_a_scan() {
    let plugins = crate::plugins::set::default_plugin_set();
    let config = OcrConfig::default();
    let pale = read_without_pale_strokes();
    assert!(applies(plugins, &config, &pale));

    let mut plain = pale.clone();
    plain.ocr_read_receipt = Some(OcrReadReceipt::default());
    assert!(!applies(plugins, &config, &plain), "no pale text was lost");

    let chosen = OcrConfig {
        preprocessing: Some(ImagePreprocessingConfig::default()),
        ..OcrConfig::default()
    };
    assert!(!applies(plugins, &chosen, &pale), "the caller chose the preprocessing");
}

#[test]
fn the_second_read_of_pale_text_sets_a_threshold_for_each_tile() {
    let read = |config: &OcrConfig, pale_strokes| {
        let config = unbinarized_config(config, pale_strokes);
        let preprocessing = config.preprocessing.expect("preprocessing");
        assert_eq!(preprocessing.binarization_method, "none");
        (
            config.tesseract_config.expect("Tesseract config").thresholding_method,
            preprocessing.contrast_enhance,
        )
    };
    let default = OcrConfig::default();
    assert_eq!(read(&default, true), (TILED_OTSU, false));
    assert_eq!(read(&default, false), (GLOBAL_OTSU, true), "a scan keeps its read");

    let sauvola = OcrConfig {
        tesseract_config: Some(crate::types::TesseractConfig {
            thresholding_method: 2,
            ..Default::default()
        }),
        ..OcrConfig::default()
    };
    assert_eq!(read(&sauvola, true), (2, false), "the caller's method stays");
}

#[test]
fn the_second_read_of_a_scan_keeps_its_configuration_when_no_tesseract_settings_are_given() {
    let mut scan = OcrConfig::default();
    scan.call_context.known_full_page_scan = true;
    assert!(scan.tesseract_config.is_none());
    // Every field that the read of scans replaced before pale text took this read too. ~keep
    let mut expected = scan.clone();
    expected.tesseract_config = Some(crate::types::TesseractConfig::default());
    expected.preprocessing = Some(ImagePreprocessingConfig {
        binarization_method: "none".to_owned(),
        deskew: false,
        contrast_enhance: true,
        ..Default::default()
    });
    expected.element_config = Some(crate::types::OcrElementConfig {
        include_elements: true,
        min_level: OcrElementLevel::Word,
        ..Default::default()
    });
    expected.call_context.automatic_segmentation_retry = false;

    for primary in [ExtractedDocument::default(), read_without_pale_strokes()] {
        let config = unbinarized_config(&scan, reads_pale_strokes(&scan, &primary));
        assert_eq!(format!("{config:?}"), format!("{expected:?}"));
    }
    assert!(scan.tesseract_config.is_none(), "the caller's configuration stays");
    assert!(reads_pale_strokes(&OcrConfig::default(), &read_without_pale_strokes()));
}
