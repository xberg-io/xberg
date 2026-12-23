use super::*;
use crate::types::AnnotationKind;
use crate::types::OcrElementLevel;
use crate::types::internal::OcrWordBox;

const IMAGE: (u32, u32) = (1000, 1000);

/// A table over `top..bottom` of the page, across its width.
fn table(top: f64, bottom: f64, rows: &[&[&str]]) -> Table {
    Table {
        cells: rows
            .iter()
            .map(|row| row.iter().map(|cell| cell.to_string()).collect())
            .collect(),
        bounding_box: Some(BoundingBox {
            x0: 0.0,
            y0: top,
            x1: 1.0,
            y1: bottom,
        }),
        ..Default::default()
    }
}

/// One paragraph that holds the whole page, as a scan often reads: line `n` stands at `0.1 * n`.
fn page(lines: &[&str]) -> InternalDocument {
    let mut doc = InternalDocument::new("pdf");
    for (number, line) in lines.iter().enumerate() {
        let top = number as f32 * 0.1;
        doc.ocr_word_lines.push(
            line.split_whitespace()
                .enumerate()
                .map(|(word, text)| OcrWordBox {
                    text: text.into(),
                    bounds: [0.05 * word as f32, top, 0.05 * word as f32 + 0.04, top + 0.05],
                })
                .collect(),
        );
    }
    let mut element = InternalElement::text(
        ElementKind::OcrText {
            level: OcrElementLevel::Block,
        },
        lines.join("\n"),
        0,
    );
    element.bbox = Some(BoundingBox {
        x0: 0.0,
        y0: 0.0,
        x1: 1000.0,
        y1: 1000.0,
    });
    doc.push_element(element);
    doc
}

fn kept(doc: &InternalDocument, tables: &[Table]) -> String {
    without_lines_held_by_tables(doc, tables, IMAGE).elements[0]
        .text
        .clone()
}

#[test]
fn only_the_lines_that_the_rows_hold_leave_a_page_paragraph() {
    let doc = page(&["Budget by year", "1967 81 377", "1968 92 410", "Source: the office"]);
    let tables = [table(0.0, 1.0, &[&["1967", "81", "377"], &["1968", "92", "410"]])];

    let filtered = without_lines_held_by_tables(&doc, &tables, IMAGE);

    assert_eq!(filtered.elements[0].text, "Budget by year\nSource: the office");
}

/// The engine took the row out of the text for its table, so only the line below the table is left.
/// The row of the same words is not the place of that line.
#[test]
fn a_line_below_a_table_keeps_its_own_place_when_a_removed_row_reads_the_same() {
    let mut doc = page(&["Total 377", "", "", "", "", "", "", "", "Total 377"]);
    doc.elements[0].text = "Total 377".to_string();
    doc.elements[0].bbox = Some(BoundingBox {
        x0: 0.0,
        y0: 800.0,
        x1: 1000.0,
        y1: 850.0,
    });
    let tables = [table(0.0, 0.5, &[&["Total", "377"]])];

    assert_eq!(kept(&doc, &tables), "Total 377");
}

/// One paragraph box covers the removed row and the equal line, as when the engine joins the lines
/// that are left around its table.
#[test]
fn a_line_stays_when_its_paragraph_box_covers_the_removed_row_that_reads_the_same() {
    let mut doc = page(&["Total 377", "", "", "", "", "", "", "", "Total 377"]);
    doc.elements[0].text = "Total 377".to_string();
    let tables = [table(0.0, 0.5, &[&["Total", "377"]])];

    assert_eq!(kept(&doc, &tables), "Total 377");
}

#[test]
fn a_line_with_one_new_word_stays_whole() {
    let doc = page(&["1967 81 377 revised"]);

    assert_eq!(
        kept(&doc, &[table(0.0, 1.0, &[&["1967", "81", "377"]])]),
        "1967 81 377 revised"
    );
}

#[test]
fn a_line_outside_the_table_box_stays() {
    let doc = page(&["377 Total", "Total 377"]);

    // The box reaches over the second line only, so the first line cannot take the words of the row.
    assert_eq!(kept(&doc, &[table(0.09, 0.3, &[&["Total", "377"]])]), "377 Total");
}

#[test]
fn each_word_of_the_table_stands_for_one_printed_word() {
    let doc = page(&["Total 377", "Total 377"]);

    assert_eq!(kept(&doc, &[table(0.0, 1.0, &[&["Total", "377"]])]), "Total 377");
    assert_eq!(
        kept(&doc, &[table(0.0, 1.0, &[&["Total", "377"], &["Total", "377"]])]),
        ""
    );
}

#[test]
fn row_lines_pay_before_a_longer_note_made_of_two_rows() {
    let doc = page(&["gamma alpha delta beta", "alpha beta", "gamma delta"]);
    let tables = [table(0.0, 1.0, &[&["alpha", "beta"], &["gamma", "delta"]])];

    assert_eq!(kept(&doc, &tables), "gamma alpha delta beta");
}

#[test]
fn a_row_that_another_line_took_keeps_the_rows_around_it_apart() {
    let doc = page(&["gamma delta", "alpha beta epsilon zeta"]);
    let tables = [table(
        0.0,
        1.0,
        &[&["alpha", "beta"], &["gamma", "delta"], &["epsilon", "zeta"]],
    )];

    assert_eq!(kept(&doc, &tables), "alpha beta epsilon zeta");
}

#[test]
fn a_line_of_two_whole_rows_leaves() {
    let doc = page(&["Year Total 1967 377"]);
    let tables = [table(0.0, 1.0, &[&["Year", "Total"], &["1967", "377"]])];

    assert_eq!(kept(&doc, &tables), "");
}

#[test]
fn the_longer_line_pays_before_a_part_of_it() {
    let doc = page(&["377", "1967 377"]);

    assert_eq!(kept(&doc, &[table(0.0, 1.0, &[&["1967", "377"]])]), "377");
}

#[test]
fn a_second_table_pays_for_the_copy_that_the_first_one_leaves() {
    let doc = page(&["Total 377", "Total 377"]);
    let tables = [
        table(0.0, 1.0, &[&["Total", "377"]]),
        table(0.0, 1.0, &[&["Total", "377"]]),
    ];

    assert_eq!(kept(&doc, &tables), "");
}

/// Two tables side by side over the top of the page.
fn side_by_side(left: &[&[&str]], right: &[&[&str]]) -> [Table; 2] {
    let half = |rows: &[&[&str]], x0: f64, x1: f64| {
        let mut table = table(0.0, 1.0, rows);
        if let Some(bbox) = table.bounding_box.as_mut() {
            (bbox.x0, bbox.x1) = (x0, x1);
        }
        table
    };
    // The words of a test line are 0.05 apart, so its third word starts at 0.1.
    [half(left, 0.0, 0.095), half(right, 0.095, 1.0)]
}

#[test]
fn a_line_through_two_tables_needs_a_row_of_each() {
    let doc = page(&["1967 81 410 92"]);

    assert_eq!(kept(&doc, &side_by_side(&[&["1967", "81"]], &[&["410", "92"]])), "");
    assert_eq!(
        kept(&doc, &side_by_side(&[&["1967", "81"]], &[&["410"], &["92"]])),
        "1967 81 410 92"
    );
}

#[test]
fn a_table_beside_the_line_does_not_hold_it() {
    let doc = page(&["410 92"]);

    // The line stands in the left table, and only the right one has its words.
    assert_eq!(
        kept(&doc, &side_by_side(&[&["1967", "81"]], &[&["410", "92"]])),
        "410 92"
    );
}

#[test]
fn a_kept_line_keeps_its_formatting() {
    let mut doc = page(&["1967 81", "See note", "below"]);
    let italic = |start, end| TextAnnotation {
        start,
        end,
        kind: AnnotationKind::Italic,
    };
    // The first one is on the line that leaves; the second one runs over the two lines that stay.
    doc.elements[0].annotations = vec![italic(0, 7), italic(12, 22)];

    let filtered = without_lines_held_by_tables(&doc, &[table(0.0, 1.0, &[&["1967", "81"]])], IMAGE);

    let element = &filtered.elements[0];
    let moved: Vec<&str> = element
        .annotations
        .iter()
        .map(|annotation| &element.text[annotation.start as usize..annotation.end as usize])
        .collect();
    assert_eq!(moved, ["note\nbelow"]);
}

#[test]
fn the_box_of_the_paragraph_shrinks_to_the_lines_that_stay() {
    let doc = page(&["1967 377", "Source: the office"]);

    let filtered = without_lines_held_by_tables(&doc, &[table(0.0, 0.09, &[&["1967", "377"]])], IMAGE);

    let bbox = filtered.elements[0].bbox.expect("the paragraph keeps a box");
    assert!(
        (bbox.y0 - 100.0).abs() < 0.5 && (bbox.y1 - 150.0).abs() < 0.5,
        "{bbox:?}"
    );
}

#[test]
fn a_quadrilateral_shrinks_to_the_lines_that_stay() {
    let mut doc = page(&["1967 377", "Source: the office"]);
    doc.elements[0].ocr_geometry = Some(OcrBoundingGeometry::Quadrilateral {
        points: [(0, 0), (1000, 0), (1000, 1000), (0, 1000)].map(Into::into).to_vec(),
    });

    let filtered = without_lines_held_by_tables(&doc, &[table(0.0, 0.09, &[&["1967", "377"]])], IMAGE);

    let geometry = &filtered.elements[0].ocr_geometry;
    assert!(
        matches!(
            geometry,
            Some(OcrBoundingGeometry::Rectangle {
                top: 100,
                height: 50,
                ..
            })
        ),
        "{geometry:?}"
    );
}

/// A region over the top `height` pixels of the image, whose text reads as `lines`.
fn region(height: f32, lines: &[&str]) -> RecognizedTablesOutcome {
    RecognizedTablesOutcome {
        unrecognized_table_text: vec![lines.join(" ")],
        unrecognized_table_regions: vec![crate::ocr::layout_assembly::UnrecognizedRegion {
            bbox: crate::layout::BBox {
                x1: 0.0,
                y1: 0.0,
                x2: 1000.0,
                y2: height,
            },
            lines: lines.iter().map(|line| line.to_string()).collect(),
        }],
        ..Default::default()
    }
}

#[test]
fn a_region_keeps_only_the_lines_that_the_page_does_not_print_there() {
    let doc = page(&["Year Total", "1967 377"]);

    let text = unprinted_region_text(&region(1000.0, &["Total Year", "1967 revised"]), &doc, IMAGE, IMAGE);

    assert_eq!(text, ["1967 revised"]);
}

#[test]
fn a_region_whose_words_the_page_prints_adds_nothing() {
    let doc = page(&["Year Total", "1967 377"]);

    let text = unprinted_region_text(&region(1000.0, &["377 1967", "Total Year"]), &doc, IMAGE, IMAGE);

    assert!(text.is_empty(), "{text:?}");
}

#[test]
fn a_region_whose_words_the_page_does_not_print_there_stays_whole() {
    let doc = page(&["Intro", "Year Total"]);

    // The same words stand on the page, below the region.
    let text = unprinted_region_text(&region(90.0, &["Year Total"]), &doc, IMAGE, IMAGE);

    assert_eq!(text, ["Year Total"]);
}

#[test]
fn a_printed_word_stands_for_one_line_of_the_region() {
    let doc = page(&["Total 377"]);

    let text = unprinted_region_text(&region(1000.0, &["Total 377", "Total 377"]), &doc, IMAGE, IMAGE);

    assert_eq!(text, ["Total 377"]);
}

#[test]
fn a_line_without_word_boxes_uses_the_box_of_its_own_element() {
    let mut doc = page(&["1967 377"]);
    doc.ocr_word_lines.clear();
    let tables = [table(0.0, 1.0, &[&["1967", "377"]])];

    assert_eq!(kept(&doc, &tables), "");

    // Without a box of its own, a line of a longer paragraph cannot be placed, so it stays.
    let mut doc = page(&["1967 377", "1968 410"]);
    doc.ocr_word_lines.clear();
    assert_eq!(kept(&doc, &tables), "1967 377\n1968 410");
}

/// An engine that returns one read page with its word boxes and one table, and runs no model.
#[cfg(feature = "tokio-runtime")]
struct ReadWithTable;

#[cfg(feature = "tokio-runtime")]
const ROUTE_ENGINE: &str = "read-with-table-4825";

#[cfg(feature = "tokio-runtime")]
impl crate::plugins::Plugin for ReadWithTable {
    fn name(&self) -> &str {
        ROUTE_ENGINE
    }
    fn version(&self) -> String {
        "1.0.0".to_string()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[cfg(feature = "tokio-runtime")]
#[async_trait::async_trait]
impl crate::plugins::OcrBackend for ReadWithTable {
    fn backend_type(&self) -> crate::plugins::OcrBackendType {
        crate::plugins::OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(
        &self,
        _: &[u8],
        config: &crate::core::config::OcrConfig,
    ) -> crate::Result<crate::ExtractedDocument> {
        let title: &[&str] = if config.language.iter().any(|code| code == NO_TITLE) {
            &[]
        } else {
            &["Budget by year"]
        };
        let lines: Vec<&str> = title.iter().copied().chain(["1967 81 377", "1968 92 410"]).collect();
        let mut read = table(0.05, 0.35, &[&["1967", "81", "377"], &["1968", "92", "410"]]);
        if let Some(bbox) = read.bounding_box.as_mut() {
            // Without a title the first row is the top line of the page. ~keep
            let top = if title.is_empty() { 0.0 } else { 50.0 };
            (bbox.x1, bbox.y0, bbox.y1) = (1000.0, top, 350.0);
        }
        read.page_number = 1;
        Ok(crate::ExtractedDocument {
            content: lines.join("\n"),
            tables: vec![read.into()],
            ocr_internal_document: Some(page(&lines)),
            ..Default::default()
        })
    }
    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            document_processing: false,
            ..Default::default()
        }
    }
}

/// The language that asks the engine for a page that the table holds in full.
#[cfg(feature = "tokio-runtime")]
const NO_TITLE: &str = "deu";

#[cfg(feature = "tokio-runtime")]
async fn route_text(language: &str) -> (String, usize) {
    crate::plugins::register_ocr_backend(std::sync::Arc::new(ReadWithTable)).unwrap();
    let images = [image::DynamicImage::new_rgb8(IMAGE.0, IMAGE.1)];
    let detections = [crate::layout::DetectionResult {
        page_width: IMAGE.0,
        page_height: IMAGE.1,
        detections: Vec::new(),
        deformation: None,
    }];
    let config = crate::core::config::ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Markdown,
        ocr: Some(crate::core::config::OcrConfig {
            backend: ROUTE_ENGINE.to_string(),
            language: vec![language.to_string()],
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = super::super::extract_with_ocr(None, Some(&images), Some(&detections), &config, None).await;
    crate::plugins::unregister_ocr_backend(ROUTE_ENGINE).unwrap();

    let (_, _, tables, _, document, ..) = result.unwrap();
    let elements = document.expect("a Markdown request assembles a document").elements;
    let text = elements
        .iter()
        .map(|element| element.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (text, tables.len())
}

// One test for both pages: they share the registered engine. ~keep
#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn the_page_route_prints_the_lines_of_a_table_only_in_the_table() {
    let (text, tables) = route_text("eng").await;
    assert!(text.contains("Budget by year"), "{text}");
    assert!(!text.contains("1967 81 377"), "{text}");
    assert_eq!(tables, 1);

    // Every line of this page is a row of the table, so no line is left for the page text.
    let (text, tables) = route_text(NO_TITLE).await;
    assert!(!text.contains("1967 81 377"), "{text}");
    assert_eq!(tables, 1);
}
