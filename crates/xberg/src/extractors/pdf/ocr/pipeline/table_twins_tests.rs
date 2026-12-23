use super::*;
use crate::types::internal::OcrWordBox;

const IMAGE: (u32, u32) = (1000, 1000);

fn table(rows: &[&[&str]]) -> Table {
    Table {
        cells: rows
            .iter()
            .map(|row| row.iter().map(|cell| cell.to_string()).collect())
            .collect(),
        bounding_box: Some(BoundingBox {
            x0: 0.0,
            y0: 0.0,
            x1: 1.0,
            y1: 0.5,
        }),
        page_number: 3,
        ..Default::default()
    }
}

/// A read whose line `n` stands at `0.1 * n`; `text` holds the lines that the engine left in the text.
fn read(lines: &[&str], text: &[&str]) -> InternalDocument {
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
    for line in text {
        let mut element = InternalElement::text(
            ElementKind::OcrText {
                level: OcrElementLevel::Block,
            },
            *line,
            0,
        );
        // The last read line with these words: the engine took the earlier ones for its table.
        let number = lines.iter().rposition(|read| read == line).unwrap_or(lines.len());
        element.bbox = Some(BoundingBox {
            x0: 0.0,
            y0: number as f64 * 100.0,
            x1: 1000.0,
            y1: number as f64 * 100.0 + 50.0,
        });
        doc.push_element(element);
    }
    doc
}

#[test]
fn one_of_two_tables_with_the_same_words_goes() {
    let doc = read(&["Year Total", "1967 377"], &[]);
    let areas = [
        table(&[&["Year", "Total"], &["1967", "377"]]),
        table(&[&["Year", "Total"], &["1967", "377"]]),
    ];

    let dropped = repeated_tables(&areas, 1, &doc);

    assert_eq!(dropped.iter().filter(|&&dropped| dropped).count(), 1, "{dropped:?}");
}

#[test]
fn the_table_with_more_read_words_stays_over_the_table_with_more_cells() {
    let doc = read(&["Year Total", "1967 377", "1968 410"], &[]);
    let read_words = table(&[&["Year", "Total"], &["1967", "377"], &["1968", "410"]]);
    let more_cells = table(&[
        &["Year", "Total", "x", "y"],
        &["1967", "377", "noise", "noise"],
        &["more", "noise", "noise", "noise"],
    ]);

    assert_eq!(
        repeated_tables(&[read_words.clone(), more_cells.clone()], 1, &doc),
        [false, true]
    );
    assert_eq!(repeated_tables(&[more_cells, read_words], 1, &doc), [true, false]);
}

#[test]
fn tables_that_do_not_overlap_both_stay() {
    let doc = read(&["Year Total"], &[]);
    let mut below = table(&[&["Year", "Total"]]);
    below.bounding_box = Some(BoundingBox {
        x0: 0.0,
        y0: 0.6,
        x1: 1.0,
        y1: 0.9,
    });

    assert_eq!(
        repeated_tables(&[table(&[&["Year", "Total"]]), below], 1, &doc),
        [false, false]
    );
}

#[test]
fn a_word_that_only_the_dropped_engine_table_holds_goes_back_to_the_text() {
    // The engine took both of its lines out of the text for its own table.
    let doc = read(&["Year Total", "1967 377 revised", "Notes below"], &["Notes below"]);
    let areas = [
        table(&[&["1967", "377", "revised"]]),
        table(&[&["Year", "Total"], &["1967", "377"]]),
    ];
    let dropped = repeated_tables(&areas, 1, &doc);
    assert_eq!(dropped, [true, false]);

    let restored = with_lines_of_dropped_tables(&doc, &areas, 1, &dropped, IMAGE);

    let text: Vec<&str> = restored.elements.iter().map(|element| element.text.as_str()).collect();
    assert_eq!(text, ["Year Total\n1967 377 revised", "Notes below"]);
}

/// The text holds the line below the table area, so the row of the same words in the area is missing.
#[test]
fn a_row_of_a_dropped_table_comes_back_when_a_line_outside_it_reads_the_same() {
    let doc = read(&["Total 377", "", "", "", "", "", "", "", "Total 377"], &["Total 377"]);
    let areas = [table(&[&["Total", "377"]])];

    let restored = with_lines_of_dropped_tables(&doc, &areas, 1, &[true], IMAGE);

    let lines: Vec<&str> = restored.elements.iter().map(|element| element.text.as_str()).collect();
    assert_eq!(lines, ["Total 377", "Total 377"]);
}

#[test]
fn a_row_of_a_dropped_table_comes_back_when_one_box_covers_it_and_an_equal_line() {
    let mut doc = read(&["Total 377", "", "", "", "", "", "", "", "Total 377"], &["Total 377"]);
    doc.elements[0].bbox = Some(BoundingBox {
        x0: 0.0,
        y0: 0.0,
        x1: 1000.0,
        y1: 1000.0,
    });
    let areas = [table(&[&["Total", "377"]])];

    let restored = with_lines_of_dropped_tables(&doc, &areas, 1, &[true], IMAGE);

    assert_eq!(restored.elements.len(), 2);
}

#[test]
fn a_dropped_table_leaves_both_lists_and_the_ids_stay_in_step() {
    let named = |id: &str, cell: &str| {
        let mut table = table(&[&[cell]]);
        table.table_id = Some(id.to_string());
        table
    };
    let grid = |table: &Table| crate::types::internal::table_grid::TableGridSidecar {
        table: table.clone(),
        grid: Default::default(),
    };
    let mut tables = vec![named("table-1", "a"), named("table-2", "b"), named("table-3", "c")];
    let mut grids: Vec<_> = tables.iter().map(grid).collect();

    remove_tables(&[1, 2], &[true, false], &mut tables, &mut grids);

    let ids = |tables: Vec<&Table>| tables.iter().map(|table| table.table_id.clone()).collect::<Vec<_>>();
    let expected = [Some("table-1".to_string()), Some("table-2".to_string())];
    assert_eq!(ids(tables.iter().collect()), expected);
    assert_eq!(ids(grids.iter().map(|grid| &grid.table).collect()), expected);
}

#[test]
fn a_read_without_word_boxes_keeps_the_engine_table() {
    let mut doc = read(&["Year Total"], &[]);
    doc.ocr_word_lines.clear();
    // With no read words to count, the function of the native route takes the table with more cells.
    let areas = [
        table(&[&["Year", "Total"]]),
        table(&[&["Year", "Total", "Change"], &["1967", "377", "12"]]),
    ];

    let dropped = repeated_tables(&areas, 1, &doc);

    assert!(!dropped[0], "{dropped:?}");
}
