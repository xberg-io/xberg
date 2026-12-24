//! The record of what the read of a page holds at each of its tables.

use super::OcrTable;
use crate::types::OcrTableRead;

/// The read behind each of `tables`, by index: `None` for a table with no box, and no entry at all
/// without a read.
#[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
pub(super) fn of(hocr: Option<&str>, tables: &[OcrTable]) -> Vec<Option<OcrTableRead>> {
    let Some(hocr) = hocr.filter(|_| !tables.is_empty()) else {
        return Vec::new();
    };
    let lines = crate::ocr::hocr_parser::hocr_line_summaries(hocr, None, None);
    tables
        .iter()
        .map(|table| {
            let bbox = super::ocr_table_bbox(table)?;
            let is_centred = |[left, top, right, bottom]: [u32; 4]| {
                let x = (f64::from(left) + f64::from(right)) / 2.0;
                let y = (f64::from(top) + f64::from(bottom)) / 2.0;
                x >= bbox.x0 && x <= bbox.x1 && y >= bbox.y0 && y <= bbox.y1
            };
            let mut read = OcrTableRead::default();
            for line in &lines {
                if is_centred(line.bbox) {
                    read.inside.push(line.text.clone());
                    continue;
                }
                read.outside.push(line.text.clone());
                let strays = line.words.iter().filter(|word| is_centred(word.bbox));
                read.strays.extend(strays.map(|word| word.text.clone()));
            }
            Some(read)
        })
        .collect()
}

/// The record behind each of `tables` on a page that is merged from two reads. A line that both reads
/// have in a box prints once, so it counts once. ~keep
#[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
pub(super) fn of_both(reads: [&str; 2], tables: &[OcrTable]) -> Vec<Option<OcrTableRead>> {
    let [first, second] = reads.map(|hocr| of(Some(hocr), tables));
    first
        .into_iter()
        .zip(second)
        .map(|(first, second)| {
            let (mut read, second) = (first?, second?);
            let mut in_first = read.inside.clone();
            for line in second.inside {
                match in_first.iter().position(|text| *text == line) {
                    Some(at) => {
                        in_first.swap_remove(at);
                    }
                    None => read.inside.push(line),
                }
            }
            read.outside.extend(second.outside);
            read.strays.extend(second.strays);
            Some(read)
        })
        .collect()
}

/// Only the PDF page assembly asks for the record, and only that build can list the lines of a read.
#[cfg(not(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32"))))]
pub(super) fn of(_hocr: Option<&str>, _tables: &[OcrTable]) -> Vec<Option<OcrTableRead>> {
    Vec::new()
}

#[cfg(all(test, feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
mod tests {
    use super::super::{ImageOcrPolicy, publish_hocr_table_rows};
    use super::*;
    use crate::extractors::security::SecurityLimits;
    use crate::ocr::types::TesseractConfig;
    use crate::types::OcrTableBoundingBox;
    use crate::types::internal::InternalDocument;

    fn line(words: &[(&str, [u32; 4])]) -> String {
        let words: String = words
            .iter()
            .map(|(text, [x0, y0, x1, y1])| {
                format!(r#"<span class="ocrx_word" title="bbox {x0} {y0} {x1} {y1}; x_wconf 90">{text}</span> "#)
            })
            .collect();
        format!(r#"<p class="ocr_par"><span class="ocr_line">{words}</span></p>"#)
    }

    /// A line in the table, a line on each side of it, and a line whose last word alone is in the table.
    fn page() -> String {
        [
            r#"<div class="ocr_page" title="ppageno 0">"#.to_string(),
            line(&[("Ada", [10, 10, 50, 30]), ("38", [60, 10, 90, 30])]),
            line(&[("Posted", [10, 300, 90, 320])]),
            line(&[("Margin", [300, 60, 500, 80]), ("note", [150, 60, 190, 80])]),
            line(&[("Above", [10, 0, 90, 6])]),
            line(&[("Left", [0, 40, 6, 60])]),
            line(&[("Right", [210, 40, 290, 60])]),
            "</div>".to_string(),
        ]
        .concat()
    }

    fn table(bounding_box: Option<OcrTableBoundingBox>) -> OcrTable {
        OcrTable {
            cells: vec![vec!["Ada".to_string(), "38".to_string()]],
            markdown: String::new(),
            page_number: 1,
            bounding_box,
        }
    }

    fn tables() -> [OcrTable; 2] {
        let bbox = OcrTableBoundingBox {
            left: 5,
            top: 5,
            right: 200,
            bottom: 100,
        };
        [table(None), table(Some(bbox))]
    }

    fn expected() -> OcrTableRead {
        OcrTableRead {
            inside: vec!["Ada 38".to_string()],
            outside: ["Posted", "Margin note", "Above", "Left", "Right"]
                .map(String::from)
                .to_vec(),
            strays: vec!["note".to_string()],
        }
    }

    #[test]
    fn each_line_and_each_stray_word_is_sorted_by_its_own_centre() {
        assert_eq!(of(Some(&page()), &tables()), [None, Some(expected())]);
        assert_eq!(of(None, &tables()), []);
    }

    #[test]
    fn publishing_the_rows_of_a_page_returns_the_read_behind_its_tables() {
        let reads = publish_hocr_table_rows(
            &mut InternalDocument::default(),
            &mut tables(),
            Some(&page()),
            None,
            &TesseractConfig::default(),
            ImageOcrPolicy::Default,
            &SecurityLimits::default(),
        );
        assert_eq!(reads, [None, Some(expected())]);
    }
}
