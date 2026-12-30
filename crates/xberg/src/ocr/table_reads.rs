//! What the OCR read of a page holds at each of its tables.

use super::tesseract_backend::DICTIONARY_FILTERED_LINE_COUNT_METADATA_KEY;
use crate::ocr_metadata_keys::{OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY};
use crate::types::internal::OcrWordBox;
use crate::types::{OcrExtractionResult, OcrTableBoundingBox, OcrTableRead};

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
        .map(|table| Some(read_at(table.bounding_box.as_ref()?, raster, lines)))
        .collect()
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
            #[cfg(feature = "pdf")]
            layout_words: None,
        };
        assert_eq!(of(&result()), [None, Some(expected)]);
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
