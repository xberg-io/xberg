//! What the OCR read of a page holds at each of its tables.

use super::tesseract_backend::DICTIONARY_FILTERED_LINE_COUNT_METADATA_KEY;
use crate::ocr_metadata_keys::{OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY};
use crate::types::internal::OcrWordBox;
use crate::types::{OcrCellWord, OcrExtractionResult, OcrTableBoundingBox, OcrTableRead};

/// The read behind each table of `result`, by index: `None` for a table with no box. There is no entry at
/// all when the lines of the read are not known, or when the dictionary filter judged one of them: a
/// record with a missing line could prove a line that the table does not print.
///
/// The boxes of the tables are pixels of the image that was read. They have to be asked before a page
/// owner moves them to its own frame. ~keep
pub(super) fn of(result: &OcrExtractionResult) -> Vec<Option<OcrTableRead>> {
    let filtered = result
        .metadata
        .contains_key(DICTIONARY_FILTERED_LINE_COUNT_METADATA_KEY);
    let text_not_of_region = result
        .metadata
        .contains_key(crate::ocr_metadata_keys::OCR_TABLE_TEXT_NOT_OF_REGION_METADATA_KEY);
    let document = result.internal_document.as_ref();
    let lines = document.map(|document| &document.ocr_word_lines);
    let raster = result
        .read_receipt
        .and_then(|receipt| receipt.processed_size)
        .filter(|&(width, height)| width > 0 && height > 0)
        .map(|(width, height)| (f64::from(width), f64::from(height)))
        .or_else(|| {
            let side = |key: &str| result.metadata.get(key)?.as_f64().filter(|pixels| *pixels > 0.0);
            side(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY).zip(side(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY))
        });
    let Some((lines, raster)) = lines.filter(|lines| !filtered && !lines.is_empty()).zip(raster) else {
        return Vec::new();
    };
    result
        .tables
        .iter()
        .map(|table| {
            let place = table.bounding_box.as_ref()?;
            let mut read = read_at(place, raster, lines);
            // A cell with a text that is not a word of its region would take the place of another
            // word of the lines with that text. The tables of such a read record no words. ~keep
            if !text_not_of_region {
                (read.cell_words, read.cell_words_complete) = cell_words(&table.cells, place, raster, lines);
            }
            Some(read)
        })
        .collect()
}

/// Note on the document of `result` whether the dictionary filter judged a line of the read. The mark in
/// the metadata does not leave the backend. ~keep
pub(super) fn mark_filtered_lines(result: &mut OcrExtractionResult) {
    let filtered = result
        .metadata
        .contains_key(DICTIONARY_FILTERED_LINE_COUNT_METADATA_KEY);
    if let Some(document) = result.internal_document.as_mut() {
        document.ocr_word_lines_filtered = filtered;
    }
}

/// Give each table of the layout model in `tables` the lines of the read at its place, so that the page
/// assembly can ask them as it asks the lines at a table of the engine. The place is the box around the
/// words of the cells. Nothing is added when the lines are not known or the dictionary filter judged one. ~keep
#[cfg(all(feature = "pdf", feature = "layout-detection"))]
pub(crate) fn add_lines_to_layout_tables(
    tables: &mut [crate::types::Table],
    document: &crate::types::internal::InternalDocument,
) {
    let lines = &document.ocr_word_lines;
    if lines.is_empty() || document.ocr_word_lines_filtered {
        return;
    }
    for table in tables {
        let Some(read) = table.ocr_read.0.as_mut().filter(|read| read.from_layout) else {
            continue;
        };
        let bounds = read.cell_words.iter().map(|word| word.bounds.map(u32::from));
        let Some([left, top, right, bottom]) =
            bounds.reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
        else {
            continue;
        };
        let place = OcrTableBoundingBox {
            left,
            top,
            right,
            bottom,
        };
        let placed = read_at(&place, (65535.0, 65535.0), lines);
        let read = std::sync::Arc::make_mut(read);
        (read.inside, read.outside, read.strays) = (placed.inside, placed.outside, placed.strays);
    }
}

/// The words of `lines` with their centre in the box `table` that `cells` print, and whether these are
/// all the words of the cells. ~keep
fn cell_words(
    cells: &[Vec<String>],
    table: &OcrTableBoundingBox,
    (width, height): (f64, f64),
    lines: &[Vec<OcrWordBox>],
) -> (Vec<OcrCellWord>, bool) {
    let [from_x, from_y, to_x, to_y] = [table.left, table.top, table.right, table.bottom].map(f64::from);
    let in_box = lines
        .iter()
        .flatten()
        .filter(|word| word.bounds != [0.0; 4])
        .filter(|word| {
            let x = (f64::from(word.bounds[0]) + f64::from(word.bounds[2])) / 2.0 * width;
            let y = (f64::from(word.bounds[1]) + f64::from(word.bounds[3])) / 2.0 * height;
            (from_x..=to_x).contains(&x) && (from_y..=to_y).contains(&y)
        })
        .map(|word| OcrCellWord::placed(&word.text, word.bounds.map(f64::from), (1.0, 1.0)));
    OcrCellWord::printed_by(cells, in_box.collect())
}

/// `lines` sorted by their place at `table`. A line with no box is not in the table. ~keep
fn read_at(table: &OcrTableBoundingBox, (width, height): (f64, f64), lines: &[Vec<OcrWordBox>]) -> OcrTableRead {
    let [from_x, from_y, to_x, to_y] = [table.left, table.top, table.right, table.bottom].map(f64::from);
    let is_centred = |[left, top, right, bottom]: [f32; 4]| {
        let x = (f64::from(left) + f64::from(right)) / 2.0 * width;
        let y = (f64::from(top) + f64::from(bottom)) / 2.0 * height;
        (from_x..=to_x).contains(&x) && (from_y..=to_y).contains(&y)
    };
    let mut read = OcrTableRead::default();
    for line in lines {
        let placed = line.iter().filter(|word| word.bounds != [0.0; 4]);
        let bounds = placed.clone().map(|word| word.bounds);
        let bounds = bounds.reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
        let text = line.iter().map(|word| &*word.text).collect::<Vec<_>>().join(" ");
        if bounds.is_some_and(is_centred) {
            read.inside.push(text);
            continue;
        }
        read.outside.push(text);
        let strays = placed.filter(|word| is_centred(word.bounds));
        read.strays.extend(strays.map(|word| word.text.to_string()));
    }
    read
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::OcrTable;

    fn line(words: &[(&str, [u32; 4])]) -> String {
        let words: String = words
            .iter()
            .map(|(text, [x0, y0, x1, y1])| {
                format!(r#"<span class="ocrx_word" title="bbox {x0} {y0} {x1} {y1}; x_wconf 90">{text}</span> "#)
            })
            .collect();
        format!(r#"<p class="ocr_par"><span class="ocr_line">{words}</span></p>"#)
    }

    /// A page of 1000 by 500 pixels with a line in the table, a line on each side of it, a line whose last
    /// word alone is in the table, a line with a box for its first word only, and a line with no box.
    fn result() -> OcrExtractionResult {
        let hocr = [
            r#"<div class="ocr_page" title="bbox 0 0 1000 500; ppageno 0">"#.to_string(),
            line(&[("Ada", [10, 10, 50, 30]), ("38", [60, 10, 90, 30])]),
            line(&[("Posted", [10, 300, 90, 320])]),
            line(&[("Margin", [300, 60, 500, 80]), ("note", [150, 60, 190, 80])]),
            line(&[("Above", [10, 0, 90, 6])]),
            line(&[("Left", [0, 40, 6, 60])]),
            line(&[("Right", [210, 40, 290, 60])]),
            line(&[("Beside", [210, 64, 290, 84]), ("boxless", [0, 0, 0, 0])]),
            line(&[("Unplaced", [0, 0, 0, 0])]),
            "</div>".to_string(),
        ]
        .concat();
        let table = |bounding_box| OcrTable {
            cells: vec![vec!["Ada".to_string(), "38".to_string()]],
            markdown: String::new(),
            page_number: 1,
            bounding_box,
        };
        let bbox = OcrTableBoundingBox {
            left: 5,
            top: 5,
            right: 200,
            bottom: 100,
        };
        OcrExtractionResult {
            tables: vec![table(None), table(Some(bbox))],
            internal_document: Some(super::super::hocr_parser::parse_hocr_to_internal_document(&hocr)),
            metadata: [
                (OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.to_string(), 1000.into()),
                (OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.to_string(), 500.into()),
            ]
            .into(),
            ..Default::default()
        }
    }

    #[test]
    fn each_line_and_each_stray_word_is_sorted_by_its_own_centre() {
        let expected = OcrTableRead {
            inside: vec!["Ada 38".to_string()],
            outside: [
                "Posted",
                "Margin note",
                "Above",
                "Left",
                "Right",
                "Beside boxless",
                "Unplaced",
            ]
            .map(String::from)
            .to_vec(),
            strays: vec!["note".to_string()],
            ..Default::default()
        };
        let reads = of(&result());
        let lines_of = |read: &OcrTableRead| OcrTableRead {
            cell_words: Vec::new(),
            cell_words_complete: false,
            ..read.clone()
        };
        assert_eq!(
            reads.iter().map(|read| read.as_ref().map(lines_of)).collect::<Vec<_>>(),
            [None, Some(expected)]
        );
    }

    fn word_box(text: &str, [left, top, right, bottom]: [u32; 4]) -> OcrWordBox {
        let bounds = [
            left as f32 / 1000.0,
            top as f32 / 500.0,
            right as f32 / 1000.0,
            bottom as f32 / 500.0,
        ];
        OcrWordBox {
            text: text.into(),
            bounds,
        }
    }

    const TABLE: OcrTableBoundingBox = OcrTableBoundingBox {
        left: 5,
        top: 5,
        right: 200,
        bottom: 100,
    };

    fn texts(words: &[OcrCellWord]) -> Vec<&str> {
        words.iter().map(|word| &*word.text).collect()
    }

    #[test]
    fn the_words_of_the_cells_are_the_words_of_the_read_in_the_box_that_the_cells_print() {
        let read = of(&result()).remove(1).expect("the table has a box");
        assert_eq!(texts(&read.cell_words), ["Ada", "38"]);
        assert!(read.cell_words_complete);
        assert!(!read.from_layout);
        let ada = OcrCellWord::placed("Ada", [10.0, 10.0, 50.0, 30.0], (1000.0, 500.0));
        assert_eq!(read.cell_words[0], ada);
    }

    #[test]
    fn a_read_whose_cells_can_hold_text_that_is_not_of_their_region_records_no_words() {
        // The cell `note` is not a word of the region of the table: it is a quantity from a second read
        // of a crop, or a cell of a grid that was built again from the whole scan. The lines of the read
        // hold another `note` in the box of the table, which no cell prints: a word of `Margin note`.
        let mut read = result();
        read.tables[1].cells = vec![vec!["Ada".to_string(), "38".to_string(), "note".to_string()]];
        let stray = OcrCellWord::placed("note", [150.0, 60.0, 190.0, 80.0], (1000.0, 500.0));

        // Without the mark, the counts agree, and the cell takes the place of the stray word.
        let unmarked = of(&read).remove(1).expect("the table has a box");
        assert!(unmarked.cell_words_complete);
        assert!(unmarked.cell_words.contains(&stray));

        // With the mark, the table records no words. It still has the lines of the read at its place.
        let key = crate::ocr_metadata_keys::OCR_TABLE_TEXT_NOT_OF_REGION_METADATA_KEY;
        read.metadata.insert(key.to_string(), true.into());
        let marked = of(&read).remove(1).expect("the table has a box");
        assert!(marked.cell_words.is_empty() && !marked.cell_words_complete);
        assert_eq!(marked.inside, unmarked.inside);
        assert_eq!(marked.strays, unmarked.strays);
    }

    #[test]
    fn a_placed_word_has_no_space_around_its_text() {
        let word = OcrCellWord::placed(" Ada ", [0.0, 0.0, 50.0, 20.0], (100.0, 100.0));
        assert_eq!(word.text, "Ada");
    }

    #[test]
    fn a_word_that_the_read_has_more_often_than_the_cells_is_not_a_word_of_the_cells() {
        let lines = [
            vec![word_box("Early", [10, 10, 50, 30]), word_box("crew", [60, 10, 90, 30])],
            vec![word_box("Ada", [10, 40, 50, 60]), word_box("crew", [60, 40, 90, 60])],
        ];
        let cells = [vec!["Ada".to_string(), "crew".to_string()]];
        let (words, complete) = cell_words(&cells, &TABLE, (1000.0, 500.0), &lines);
        assert_eq!(texts(&words), ["Ada"]);
        assert!(!complete, "the cells print one of two `crew`, and no box says which");
    }

    #[test]
    fn a_table_with_a_word_that_the_read_lacks_has_not_all_its_words() {
        let lines = [vec![word_box("Ada", [10, 10, 50, 30])]];
        let cells = [vec!["Ada".to_string(), "38".to_string()]];
        let (words, complete) = cell_words(&cells, &TABLE, (1000.0, 500.0), &lines);
        assert_eq!(texts(&words), ["Ada"]);
        assert!(!complete);
    }

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    #[test]
    fn a_layout_table_takes_the_lines_at_the_box_of_its_words() {
        let mut document = super::super::hocr_parser::parse_hocr_to_internal_document(
            &[
                r#"<div class="ocr_page" title="bbox 0 0 1000 500; ppageno 0">"#.to_string(),
                line(&[("Ada", [10, 10, 50, 30]), ("38", [60, 10, 90, 30])]),
                line(&[("Posted", [10, 300, 90, 320])]),
                "</div>".to_string(),
            ]
            .concat(),
        );
        let place = |text: &str, bounds: [f64; 4]| OcrCellWord::placed(text, bounds, (1000.0, 500.0));
        let record = |from_layout| {
            crate::types::TableOcrRead(Some(std::sync::Arc::new(OcrTableRead {
                cell_words: vec![
                    place("Ada", [10.0, 10.0, 50.0, 30.0]),
                    place("38", [60.0, 10.0, 90.0, 30.0]),
                ],
                cell_words_complete: true,
                from_layout,
                ..Default::default()
            })))
        };
        let table = |from_layout| crate::types::Table {
            ocr_read: record(from_layout),
            ..Default::default()
        };
        let mut tables = [table(true), table(false), crate::types::Table::default()];
        add_lines_to_layout_tables(&mut tables, &document);
        let read = tables[0].ocr_read.0.as_deref().expect("the record stays");
        assert_eq!(
            (&read.inside, &read.outside),
            (&vec!["Ada 38".to_string()], &vec!["Posted".to_string()])
        );
        assert_eq!(read.cell_words.len(), 2);
        assert!(
            tables[1].ocr_read.0.as_deref().unwrap().inside.is_empty(),
            "an engine table has its own read"
        );

        document.ocr_word_lines_filtered = true;
        let mut tables = [table(true)];
        add_lines_to_layout_tables(&mut tables, &document);
        assert!(
            tables[0].ocr_read.0.as_deref().unwrap().inside.is_empty(),
            "not all lines are known"
        );
    }

    #[test]
    fn a_word_with_no_box_is_not_a_word_of_a_table_at_the_corner_of_the_page() {
        let corner = OcrTableBoundingBox {
            left: 0,
            top: 0,
            right: 200,
            bottom: 100,
        };
        let cells = [vec!["Ada".to_string(), "38".to_string()]];
        let lines = [vec![word_box("Ada", [10, 10, 50, 30]), word_box("38", [0, 0, 0, 0])]];
        let (words, complete) = cell_words(&cells, &corner, (1000.0, 500.0), &lines);
        assert_eq!(words.iter().map(|word| &*word.text).collect::<Vec<_>>(), ["Ada"]);
        assert!(!complete);
    }

    #[test]
    fn the_record_of_a_table_that_prints_no_word_is_not_complete() {
        let lines = [vec![word_box("Ada", [10, 10, 50, 30])]];
        for cells in [Vec::new(), vec![vec![String::new(), " ".to_string()]]] {
            let (words, complete) = cell_words(&cells, &TABLE, (1000.0, 500.0), &lines);
            assert!(words.is_empty());
            assert!(!complete);
        }
    }

    #[test]
    fn native_frame_wins_and_unusable_receipts_keep_the_legacy_float_frame() {
        let hocr = [
            r#"<div class="ocr_page" title="bbox 0 0 1000 500; ppageno 0">"#.to_string(),
            line(&[("Right edge", [240, 40, 260, 60])]),
            line(&[("Bottom edge", [90, 120, 110, 130])]),
            "</div>".to_string(),
        ]
        .concat();
        let mut read = OcrExtractionResult {
            tables: vec![OcrTable {
                cells: Vec::new(),
                markdown: String::new(),
                page_number: 1,
                bounding_box: Some(OcrTableBoundingBox {
                    left: 5,
                    top: 5,
                    right: 250,
                    bottom: 125,
                }),
            }],
            internal_document: Some(super::super::hocr_parser::parse_hocr_to_internal_document(&hocr)),
            ..Default::default()
        };
        let width_key = OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY;
        let height_key = OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY;
        // Both words are centred exactly on an edge in the integer frame.
        read.metadata.insert(width_key.into(), 1000.25.into());
        read.metadata.insert(height_key.into(), 500.25.into());
        let outside = OcrTableRead {
            outside: vec!["Right edge".into(), "Bottom edge".into()],
            ..Default::default()
        };
        assert_eq!(of(&read), [Some(outside.clone())]);

        for processed_size in [None, Some((0, 500))] {
            read.read_receipt = Some(crate::ocr_receipt::OcrReadReceipt {
                processed_size,
                psm: None,
                ..Default::default()
            });
            assert_eq!(of(&read), [Some(outside.clone())]);
        }

        read.read_receipt = Some(crate::ocr_receipt::OcrReadReceipt {
            processed_size: Some((1000, 500)),
            psm: None,
            ..Default::default()
        });
        let inside = OcrTableRead {
            inside: vec!["Right edge".into(), "Bottom edge".into()],
            ..Default::default()
        };
        assert_eq!(of(&read), [Some(inside.clone())]);
        read.metadata.insert(width_key.into(), 1.into());
        assert_eq!(of(&read), [Some(inside.clone())]);
        read.metadata.remove(height_key);
        assert_eq!(of(&read), [Some(inside)]);
    }

    #[test]
    fn a_page_whose_lines_are_not_all_known_has_no_record() {
        let without = |change: fn(&mut OcrExtractionResult)| {
            let mut result = result();
            change(&mut result);
            of(&result)
        };
        assert_eq!(without(|_| ()).len(), 2, "the control");
        assert_eq!(without(|result| result.internal_document = None), []);
        let no_lines = without(|result| result.internal_document.as_mut().unwrap().ocr_word_lines.clear());
        assert_eq!(no_lines, []);
        let no_size = without(|result| {
            result.metadata.remove(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY);
        });
        assert_eq!(no_size, []);
        let empty_size = without(|result| {
            let key = OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.to_string();
            result.metadata.insert(key, 0.into());
        });
        assert_eq!(empty_size, []);
        let filtered = without(|result| {
            let key = DICTIONARY_FILTERED_LINE_COUNT_METADATA_KEY.to_string();
            result.metadata.insert(key, 1.into());
        });
        assert_eq!(filtered, []);
    }
}
