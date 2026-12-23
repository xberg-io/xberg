//! A tagged PDF table whose producer writes no `TD` for an empty cell
//! (xberg-io/xberg#4856).
//!
//! LibreOffice Calc, Chrome and Edge do this. When each row of a page leaves one of
//! two neighbouring columns empty, all rows of the page have the same cell
//! count, one short of the header on the first page. Read as a grid, the two
//! columns merge and every later column moves to the left.
//!
//! The PDFs are built here: one table row per line, one marked-content sequence
//! per filled cell, columns 64 pt wide as Calc sets them.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use std::fmt::Write as _;
use xberg::{ExtractedDocument, ExtractionConfig, OutputFormat};
use xberg_native_pdf::PdfDocument;

const HEADER: [&str; 5] = ["Code", "Item", "Received", "Shipped", "Left"];
const ROWS_PER_PAGE: usize = 40;
const COLUMN_WIDTH: f32 = 64.0;
const INDENT: f32 = 30.0;

/// A cell's text and its offset from the left of its column. An empty text is an empty cell.
type Cell = (String, f32);

/// The rows of one page and the index of the sheet they belong to.
struct Page {
    sheet: usize,
    rows: Vec<Vec<Cell>>,
}

#[derive(Clone, Copy, Debug)]
enum Producer {
    /// One `Table` per page, all pages of a sheet under one `Worksheet`.
    Calc,
    /// One `Table` over all pages of a sheet.
    Chromium,
}

fn cells(texts: &[&str]) -> Vec<Cell> {
    texts.iter().map(|text| ((*text).to_string(), 0.0)).collect()
}

/// The issue's table: each row fills `Received` or `Shipped`, never both.
fn stock_rows(numbers: std::ops::RangeInclusive<usize>) -> Vec<Vec<Cell>> {
    numbers
        .map(|i| {
            let (received, shipped) = if i % 3 == 0 {
                (String::new(), format!("S{i}"))
            } else {
                (format!("R{i}"), String::new())
            };
            cells(&[
                &format!("C{i:03}"),
                &format!("Item {i}"),
                &received,
                &shipped,
                &format!("L{i}"),
            ])
        })
        .collect()
}

fn stock_pages() -> Vec<Page> {
    let mut first = vec![cells(&HEADER)];
    first.extend(stock_rows(1..=ROWS_PER_PAGE));
    vec![
        Page { sheet: 0, rows: first },
        Page {
            sheet: 0,
            rows: stock_rows(ROWS_PER_PAGE + 1..=2 * ROWS_PER_PAGE),
        },
    ]
}

/// A table of four full columns. In the first, sub-items stand to the right of the main items.
fn parts_page(sheet: usize) -> Page {
    let mut rows = vec![cells(&["Part", "Units", "Row", "Shelf"])];
    rows.extend((1..=30).map(|i| {
        let mut row = cells(&["", &format!("U{i}"), &format!("M{i}"), &format!("H{i}")]);
        row[0] = if i % 5 == 1 {
            (format!("A{i}"), 0.0)
        } else {
            (format!("p {i}"), INDENT)
        };
        row
    }));
    Page { sheet, rows }
}

struct Objects(Vec<String>);

impl Objects {
    fn reserve(&mut self) -> usize {
        self.0.push(String::new());
        self.0.len()
    }

    fn set(&mut self, number: usize, body: String) {
        self.0[number - 1] = body;
    }

    fn set_elem(&mut self, number: usize, role: &str, parent: usize, kids: &[usize]) {
        let body = format!("<< /Type /StructElem /S /{role} /P {parent} 0 R /K {} >>", refs(kids));
        self.set(number, body);
    }
}

fn refs(numbers: &[usize]) -> String {
    let list: Vec<String> = numbers.iter().map(|number| format!("{number} 0 R")).collect();
    format!("[{}]", list.join(" "))
}

fn tagged_pdf(pages: &[Page], producer: Producer) -> Vec<u8> {
    let mut objects = Objects(Vec::new());
    let [catalog, page_tree, font, root, document] = std::array::from_fn(|_| objects.reserve());
    let mut page_numbers = Vec::new();
    // Per sheet: its index, its element (`Worksheet` or `Table`), and the element's children. ~keep
    let mut sheets: Vec<(usize, usize, Vec<usize>)> = Vec::new();
    for page in pages {
        let (number, content) = (objects.reserve(), objects.reserve());
        page_numbers.push(number);
        if sheets.last().is_none_or(|(sheet, ..)| *sheet != page.sheet) {
            sheets.push((page.sheet, objects.reserve(), Vec::new()));
        }
        let (_, sheet_elem, sheet_kids) = sheets.last_mut().unwrap();
        let table = match producer {
            Producer::Calc => objects.reserve(),
            Producer::Chromium => *sheet_elem,
        };
        let mut commands = String::new();
        let mut table_rows = Vec::new();
        let mut mcid = 0;
        for (line, row) in page.rows.iter().enumerate() {
            let row_number = objects.reserve();
            let mut row_cells = Vec::new();
            for (column, (text, offset)) in row.iter().enumerate() {
                if text.is_empty() {
                    continue;
                }
                let x = 56.8 + column as f32 * COLUMN_WIDTH + offset;
                let y = 726.0 - line as f32 * 12.8;
                writeln!(
                    commands,
                    "/TD <</MCID {mcid}>> BDC BT /F1 10 Tf 1 0 0 1 {x:.1} {y:.1} Tm ({text}) Tj ET EMC"
                )
                .unwrap();
                let cell = objects.reserve();
                objects.set(
                    cell,
                    format!("<< /Type /StructElem /S /TD /P {row_number} 0 R /Pg {number} 0 R /K {mcid} >>"),
                );
                row_cells.push(cell);
                mcid += 1;
            }
            objects.set_elem(row_number, "TR", table, &row_cells);
            table_rows.push(row_number);
        }
        objects.set(
            number,
            format!(
                "<< /Type /Page /Parent {page_tree} 0 R /MediaBox [0 0 612 792] /Contents {content} 0 R \
                 /Resources << /Font << /F1 {font} 0 R >> >> >>"
            ),
        );
        objects.set(
            content,
            format!("<< /Length {} >>\nstream\n{commands}\nendstream", commands.len()),
        );
        match producer {
            Producer::Calc => {
                objects.set_elem(table, "Table", *sheet_elem, &table_rows);
                sheet_kids.push(table);
            }
            Producer::Chromium => sheet_kids.append(&mut table_rows),
        }
    }
    let role = match producer {
        Producer::Calc => "Worksheet",
        Producer::Chromium => "Table",
    };
    for (_, sheet_elem, sheet_kids) in &sheets {
        objects.set_elem(*sheet_elem, role, document, sheet_kids);
    }
    let kids: Vec<usize> = sheets.iter().map(|(_, sheet_elem, _)| *sheet_elem).collect();
    objects.set_elem(document, "Document", root, &kids);
    objects.set(
        root,
        format!("<< /Type /StructTreeRoot /RoleMap << /Worksheet /Part >> /K [{document} 0 R] >>"),
    );
    objects.set(
        catalog,
        format!("<< /Type /Catalog /Pages {page_tree} 0 R /MarkInfo << /Marked true >> /StructTreeRoot {root} 0 R >>"),
    );
    objects.set(
        page_tree,
        format!(
            "<< /Type /Pages /Kids {} /Count {} >>",
            refs(&page_numbers),
            pages.len()
        ),
    );
    objects.set(
        font,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
    );

    let mut pdf = String::from("%PDF-1.7\n");
    let mut xref = format!("xref\n0 {}\n0000000000 65535 f \n", objects.0.len() + 1);
    for (index, body) in objects.0.iter().enumerate() {
        writeln!(xref, "{:010} 00000 n ", pdf.len()).unwrap();
        write!(pdf, "{} 0 obj\n{body}\nendobj\n", index + 1).unwrap();
    }
    let start = pdf.len();
    write!(
        pdf,
        "{xref}trailer\n<< /Size {} /Root {catalog} 0 R >>\nstartxref\n{start}\n%%EOF\n",
        objects.0.len() + 1
    )
    .unwrap();
    pdf.into_bytes()
}

fn extract(pdf: &[u8]) -> ExtractedDocument {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config).unwrap()
}

/// Asserts that each data row of the issue's table is a row of an extracted table, all five cells
/// in place.
fn assert_all_stock_rows_are_right(pdf: &[u8]) {
    let document = extract(pdf);
    let read: Vec<Vec<&str>> = document
        .tables
        .iter()
        .flat_map(|table| &table.cells)
        .map(|row| row.iter().map(|cell| cell.trim()).collect())
        .collect();
    for row in stock_rows(1..=2 * ROWS_PER_PAGE) {
        let expected: Vec<&str> = row.iter().map(|(text, _)| text.as_str()).collect();
        assert!(read.contains(&expected), "{expected:?} is not in {read:?}");
    }
}

fn tagged_tables(pdf: &[u8], page: usize) -> usize {
    let document = PdfDocument::from_bytes(pdf.to_vec()).unwrap();
    document.extract_tagged_tables(page).unwrap().len()
}

#[test]
fn a_calc_sheet_keeps_both_columns_on_its_second_page() {
    assert_all_stock_rows_are_right(&tagged_pdf(&stock_pages(), Producer::Calc));
}

#[test]
fn a_chromium_table_keeps_both_columns_on_its_second_page() {
    assert_all_stock_rows_are_right(&tagged_pdf(&stock_pages(), Producer::Chromium));
}

#[test]
fn a_shorter_table_after_a_wider_one_is_still_read_from_its_tags() {
    let mut pages = stock_pages();
    pages.push(parts_page(1));
    for producer in [Producer::Calc, Producer::Chromium] {
        let pdf = tagged_pdf(&pages, producer);
        assert_eq!(
            tagged_tables(&pdf, 2),
            1,
            "{producer:?}: the longer row is in another table"
        );
    }
}

#[test]
fn an_indented_column_alone_does_not_refuse_the_tags() {
    let pdf = tagged_pdf(&[parts_page(0)], Producer::Calc);
    assert_eq!(tagged_tables(&pdf, 0), 1);
}

/// A second page with its columns filled is right in its tags, whatever its header says.
#[test]
fn a_shorter_page_without_a_split_column_is_still_read_from_its_tags() {
    let mut pages = stock_pages();
    for row in &mut pages[1].rows {
        row[2] = (row[0].0.replace('C', "R"), 0.0);
        row.remove(3);
    }
    let pdf = tagged_pdf(&pages, Producer::Calc);
    assert_eq!(tagged_tables(&pdf, 1), 1);
}

/// A known limit. Calc tags two tables on one sheet as it tags one table over two pages, so the
/// wider first table counts as a longer row of the second. If a column of the second is split too,
/// its tags are refused although they are right. Its words must stay in the output.
#[test]
fn a_split_column_below_a_wider_table_on_one_calc_sheet_is_refused_and_keeps_its_words() {
    let mut pages = stock_pages();
    pages.truncate(1);
    pages.push(parts_page(0));
    let pdf = tagged_pdf(&pages, Producer::Calc);
    assert_eq!(tagged_tables(&pdf, 1), 0);

    let content = extract(&pdf).content;
    let words: Vec<&str> = content
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    for (text, _) in pages[1].rows.iter().flatten() {
        for word in text.split(' ') {
            assert!(words.contains(&word), "{word:?} is not in {content}");
        }
    }
}
