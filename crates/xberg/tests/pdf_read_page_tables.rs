//! A scanned table page keeps its tables in Markdown when OCR replaces its old hidden text.
#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng",
    not(target_arch = "wasm32")
))]

mod helpers;

use std::fmt::Write as _;
use std::io::Read as _;

use flate2::read::GzDecoder;
use xberg::{
    ElementType, ExtractInput, ExtractedDocument, ExtractionConfig, OcrConfig, OcrMode, OutputFormat, ResultFormat,
};

/// NACA Report 1135, page 31 (public domain): two flow tables with a poor hidden text layer. The gate
/// sends the page to OCR, which finds no table on it.
const PAGE: &[u8] = include_bytes!("fixtures/pdf_read_page_tables/nasa-naca-report-1135-p31.pdf.gz");

/// Page 40 of the same report, a scanned table page with a poor hidden text layer, alone and beside a page
/// of clean text that keeps its own words.
const PAGE_40: &[u8] = include_bytes!("fixtures/pdf_read_page_tables/nasa-naca-report-1135-p40.pdf.gz");
const TEXT_THEN_PAGE_40: &[u8] =
    include_bytes!("fixtures/pdf_read_page_tables/text-then-nasa-naca-report-1135-p40.pdf.gz");
const PAGE_40_THEN_TEXT: &[u8] =
    include_bytes!("fixtures/pdf_read_page_tables/nasa-naca-report-1135-p40-then-text.pdf.gz");

/// Page 25 of the same report, whose hidden text layer is junk.
const PAGE_25: &[u8] = include_bytes!("fixtures/pdf_read_page_tables/nasa-naca-report-1135-p25.pdf.gz");

/// The Markdown of the gzipped PDF `page`, and whether OCR was used.
fn markdown(page: &[u8], ocr_mode: OcrMode) -> (String, bool) {
    let mut pdf = Vec::new();
    GzDecoder::new(page).read_to_end(&mut pdf).unwrap();
    let result = extract(&pdf, ocr_mode, OutputFormat::Markdown, ResultFormat::Unified);
    (result.content, result.metadata.ocr_used)
}

fn extract(
    pdf: &[u8],
    ocr_mode: OcrMode,
    output_format: OutputFormat,
    result_format: ResultFormat,
) -> ExtractedDocument {
    let models = tempfile::tempdir().unwrap();
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    let config = extraction_config(models.path(), ocr_mode, output_format, result_format);
    helpers::extract_bytes_document_blocking(pdf, "application/pdf", &config).unwrap()
}

fn extraction_config(
    models: &std::path::Path,
    ocr_mode: OcrMode,
    output_format: OutputFormat,
    result_format: ResultFormat,
) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        ocr_mode,
        output_format,
        result_format,
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(models.to_path_buf()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[cfg(all(
    feature = "quality",
    feature = "layout-detection",
    feature = "api",
    not(any(feature = "paddle-ocr-ort", feature = "paddle-ocr-tract"))
))]
#[test]
#[ignore = "count-only proof of the no-Paddle NASA p25 read"]
#[expect(clippy::print_stdout, reason = "The opt-in proof emits only scalar receipts")]
fn nasa_p25_no_paddle_table_loose_value_receipt() {
    use pulldown_cmark::{Event, Options, Parser, Tag};
    use sha2::{Digest, Sha256};
    use xberg::types::document_structure::NodeContent;

    const PDF_SHA256: &str = "1696465613177c9059fea2edd8a109c753c649fdfb80cf33712d9d890f0a3ed0";
    const ENG_SHA256: &str = "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2";
    const TRACKED: [&str; 7] = ["3044", "5615", "5615S615", "7226", "8032", "7149", "7982"];

    let mut pdf = Vec::new();
    GzDecoder::new(PAGE_25)
        .read_to_end(&mut pdf)
        .expect("decompress vendored p25");
    assert_eq!(hex::encode(Sha256::digest(&pdf)), PDF_SHA256);
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    assert_eq!(hex::encode(Sha256::digest(english)), ENG_SHA256);
    let models = tempfile::tempdir().expect("temporary tessdata directory");
    std::fs::write(models.path().join("eng.traineddata"), english).expect("write pinned English model");
    println!("proof5987 fixture={PDF_SHA256} model={ENG_SHA256} backend=tesseract lang=eng paddle=false cache=false");

    let modes = [
        ("auto-markdown", OcrMode::Auto, OutputFormat::Markdown),
        ("force-markdown", OcrMode::Force, OutputFormat::Markdown),
        ("force-plain", OcrMode::Force, OutputFormat::Plain),
        (
            "scanned-pages-plain",
            OcrMode::ScannedPages {
                min_confidence: xberg::core::config::DEFAULT_SCANNED_MIN_CONFIDENCE,
            },
            OutputFormat::Plain,
        ),
    ];
    let count_tokens = |text: &str| {
        TRACKED.map(|value| {
            text.split(|character: char| !character.is_ascii_alphanumeric())
                .filter(|token| *token == value)
                .count()
        })
    };
    let mut qualified = 0;
    let mut structured_qualified = 0;
    for (mode, ocr_mode, format) in modes {
        let markdown = format == OutputFormat::Markdown;
        let config = extraction_config(models.path(), ocr_mode, format, ResultFormat::Unified);
        let Ok(result) = helpers::extract_bytes_document_blocking(&pdf, "application/pdf", &config) else {
            println!("proof5987 mode={mode} extracted=false");
            continue;
        };
        let content = result.content.as_str();
        let counts = count_tokens(content);
        let standalone = TRACKED.map(|value| content.lines().filter(|line| line.trim() == value).count());
        let numeric_lines = content
            .lines()
            .filter(|line| {
                let line = line.trim();
                !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit())
            })
            .count();
        let mut cell_counts = [0; TRACKED.len()];
        let mut grids = Vec::new();
        for table in &result.tables {
            let shape = table.cells.iter().map(Vec::len).max().unwrap_or_default();
            let ordered = serde_json::to_vec(&table.cells).expect("encode ordered table grid");
            let sha = hex::encode(Sha256::digest(ordered));
            grids.push((
                table.page_number,
                table.cells.len(),
                shape,
                table.bounding_box.is_some(),
                sha,
            ));
            for cell in table.cells.iter().flatten() {
                for (sum, count) in cell_counts.iter_mut().zip(count_tokens(cell)) {
                    *sum += count;
                }
            }
        }
        let table_ranges = if markdown {
            Some(
                Parser::new_ext(content, Options::ENABLE_TABLES)
                    .into_offset_iter()
                    .filter_map(|(event, range)| matches!(event, Event::Start(Tag::Table(_))).then_some(range))
                    .collect::<Vec<_>>(),
            )
        } else {
            let mut ranges = Vec::new();
            for table in &result.tables {
                let rendered = table
                    .cells
                    .iter()
                    .map(|row| row.join(" "))
                    .collect::<Vec<_>>()
                    .join("\n");
                let rendered = rendered.trim();
                if rendered.is_empty() || table.cells.len() < 2 {
                    continue;
                }
                let mut matches = std::iter::once(0)
                    .chain(content.match_indices('\n').map(|(index, _)| index + 1))
                    .filter_map(|start| {
                        let tail = content[start..].strip_prefix(rendered)?;
                        (tail.is_empty() || tail.starts_with('\n')).then_some(start..start + rendered.len())
                    });
                if let Some(range) = matches.next()
                    && matches.next().is_none()
                    && ranges
                        .iter()
                        .all(|other: &std::ops::Range<usize>| other.end <= range.start || range.end <= other.start)
                {
                    ranges.push(range);
                }
            }
            // Plain has no table syntax. A DTO counts as printed only when its whole grid has a unique, disjoint span. ~keep
            (ranges.len() == result.tables.len()).then_some(ranges)
        };
        let rendered_table_counts = table_ranges.as_ref().map(|ranges| {
            let mut totals = [0; TRACKED.len()];
            for range in ranges {
                for (total, count) in totals.iter_mut().zip(count_tokens(&content[range.clone()])) {
                    *total += count;
                }
            }
            totals
        });
        let outside_counts: Option<[usize; TRACKED.len()]> =
            rendered_table_counts.map(|inside| std::array::from_fn(|index| counts[index] - inside[index]));
        // #5991 identifies this joined decimal fingerprint in the native layer. Count it before the first rendered table too. ~keep
        let native_fingerprint_hits = |text: &str| {
            let compact: String = text.chars().filter(|character| !character.is_whitespace()).collect();
            compact.matches("3.393.403.343.353.363.373.383.253263.273.283.").count()
        };
        let inherited_pattern_hits = native_fingerprint_hits(content);
        let inherited_pattern_before_table = table_ranges
            .as_ref()
            .and_then(|ranges| ranges.iter().map(|range| range.start).min())
            .map(|start| native_fingerprint_hits(&content[..start]));
        let ocr_warnings = result
            .processing_warnings
            .iter()
            .filter(|warning| warning.source.starts_with("ocr"))
            .count();
        let method = result.extraction_method.map(|method| method.as_str());
        let has_table = result
            .tables
            .iter()
            .any(|table| table.page_number == 1 && table.cells.iter().flatten().any(|cell| !cell.trim().is_empty()));
        let active = result.metadata.ocr_used && result.extraction_method.is_some_and(|method| method.used_ocr());
        qualified += usize::from(result.counts.pages == 1 && active && !content.trim().is_empty() && has_table);
        println!(
            "proof5987 mode={mode} pages={} method={method:?} ocr_used={} words={} numeric_lines={numeric_lines} ocr_warnings={ocr_warnings} native_fingerprint_hits={inherited_pattern_hits} native_fingerprint_before_table={inherited_pattern_before_table:?} table_dtos={} grids={grids:?}",
            result.counts.pages,
            result.metadata.ocr_used,
            content.split_whitespace().count(),
            result.tables.len()
        );
        println!(
            "proof5987 mode={mode} output={counts:?} dto_cells={cell_counts:?} rendered_inside={rendered_table_counts:?} rendered_outside={outside_counts:?} standalone={standalone:?}"
        );

        if markdown {
            // Deriving the public tree is a separate read. Count it only if the ordinary output is identical. ~keep
            let config = ExtractionConfig {
                include_document_structure: true,
                ..config
            };
            let Ok(with_structure) = helpers::extract_bytes_document_blocking(&pdf, "application/pdf", &config) else {
                println!("proof5987_structure mode={mode} extracted=false");
                continue;
            };
            let Some(document) = &with_structure.document else {
                println!("proof5987_structure mode={mode} document=false");
                continue;
            };
            let parity = with_structure.content == result.content
                && with_structure.tables == result.tables
                && with_structure.extraction_method == result.extraction_method
                && with_structure.metadata.ocr_used == result.metadata.ocr_used;
            let mut table_nodes = 0;
            let mut body_nodes = 0;
            let mut body_counts = [0; TRACKED.len()];
            let mut raw_block_counts = [0; TRACKED.len()];
            for node in &document.nodes {
                match &node.content {
                    NodeContent::Table { .. } => table_nodes += 1,
                    NodeContent::RawBlock { content, .. } => {
                        for (total, count) in raw_block_counts.iter_mut().zip(count_tokens(content)) {
                            *total += count;
                        }
                    }
                    content => {
                        if let Some(text) = content.text() {
                            body_nodes += 1;
                            for (total, count) in body_counts.iter_mut().zip(count_tokens(text)) {
                                *total += count;
                            }
                        }
                    }
                }
            }
            structured_qualified += usize::from(parity && table_nodes > 0 && body_nodes > 0);
            println!(
                "proof5987_structure mode={mode} parity={parity} table_nodes={table_nodes} body_nodes={body_nodes} body={body_counts:?} raw_blocks={raw_block_counts:?}"
            );
        }
    }
    assert_eq!(
        qualified, 4,
        "each mode must produce an active OCR page, content and a real table inventory"
    );
    assert_eq!(
        structured_qualified, 2,
        "both Markdown control trees must preserve the ordinary output and contain table and text nodes"
    );
}

fn rows(content: &str) -> Vec<&str> {
    content.lines().filter(|line| line.starts_with('|')).collect()
}

fn alnum(text: &str) -> String {
    text.chars().filter(|character| character.is_alphanumeric()).collect()
}

fn has_non_table_line_content(content: &str, expected: &str) -> bool {
    let needle = alnum(expected);
    content
        .lines()
        .any(|line| !line.trim_start().starts_with('|') && alnum(line).contains(&needle))
}

fn table_lines(page: &[u8], ocr_mode: OcrMode) -> usize {
    let (content, ocr_used) = markdown(page, ocr_mode);
    assert!(ocr_used, "OCR reads the page");
    rows(&content).len()
}

/// The rows of values in the two tables of page 31.
const PAGE_ROWS: usize = 90;

#[test]
fn an_automatic_read_prints_as_many_table_rows_as_a_forced_one() {
    let [automatic, forced] = [OcrMode::Auto, OcrMode::Force].map(|ocr_mode| {
        let (content, ocr_used) = markdown(PAGE, ocr_mode);
        assert!(ocr_used, "OCR reads the page");
        let printed = rows(&content);
        assert!(
            printed.len() >= PAGE_ROWS,
            "{} table lines of {PAGE_ROWS} rows:\n{content}",
            printed.len()
        );
        assert!(
            printed.iter().any(|row| row.contains("2.368348")),
            "a value that only the table holds is printed:\n{content}"
        );
        printed.len()
    });
    assert_eq!(automatic, forced);
}

fn plain(page: &[u8], ocr_mode: OcrMode) -> String {
    let mut pdf = Vec::new();
    GzDecoder::new(page).read_to_end(&mut pdf).unwrap();
    extract(&pdf, ocr_mode, OutputFormat::Plain, ResultFormat::Unified).content
}

#[test]
fn plain_output_keeps_the_values_of_a_read_table() {
    for ocr_mode in [OcrMode::Auto, OcrMode::Force] {
        let content = plain(PAGE, ocr_mode.clone());
        for value in ["2.368166", "2.368348"] {
            assert!(
                alnum(&content).contains(&alnum(value)),
                "{ocr_mode:?}: missing {value} in Plain output:\n{content}"
            );
        }
    }
}

#[test]
fn a_right_number_stays_beside_a_table_that_misreads_it() {
    let (content, ocr_used) = markdown(PAGE, OcrMode::Auto);
    assert!(ocr_used, "OCR reads the page");
    // OCR spelling varies across platforms. The deterministic read_page_tables
    // tests cover preserving a right number when the table misreads it.
    // These independent values must survive outside the printed table rows.
    for line in ["491 3397", "8. 904 2742", "2, 381616 100, 282 6.173 3891"] {
        assert!(
            has_non_table_line_content(&content, line),
            "missing right line {line:?}:\n{content}"
        );
    }
}

#[test]
fn a_replaced_page_keeps_its_table_rows_beside_a_page_that_keeps_its_text() {
    let (_, auto_ocr_used) = markdown(PAGE_40, OcrMode::Auto);
    assert!(!auto_ocr_used, "the automatic gate keeps the text layer of page 40");

    let alone = table_lines(PAGE_40, OcrMode::ForcePages { pages: vec![1] });
    assert!(alone > 0, "the table of the page is printed");
    for (document, page) in [(TEXT_THEN_PAGE_40, 2), (PAGE_40_THEN_TEXT, 1)] {
        let (content, ocr_used) = markdown(document, OcrMode::ForcePages { pages: vec![page] });
        assert!(ocr_used, "OCR reads the scanned page");
        assert!(content.contains("ordinary running text that keeps its own words"));
        assert_eq!(rows(&content).len(), alone);
    }
}

#[tokio::test]
async fn an_automatic_read_prints_no_table_of_a_rejected_text_layer() {
    if helpers::skip_if_missing("pdf/non_ascii_text.pdf") {
        return;
    }
    let path = helpers::get_test_documents_dir().join("pdf/non_ascii_text.pdf");
    let pdf = std::fs::read(&path).expect("non_ascii_text fixture");
    let models = tempfile::tempdir().unwrap();
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(models.path().to_path_buf()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut input = ExtractInput::from_bytes(pdf, "application/pdf", None);
    input.pdf_page_limit = Some(2);
    let output = xberg::extract(input, &config).await.unwrap();
    assert!(output.errors.is_empty());
    let [document] = <[_; 1]>::try_from(output.results).unwrap();
    assert!(document.metadata.ocr_used);
    for unreadable in ["HPHLQGH", "XQG VWHOOW"] {
        assert!(
            !document.content.contains(unreadable),
            "rejected layer table leaked {unreadable:?}:\n{}",
            document.content
        );
    }
}

#[test]
fn an_automatic_read_prints_no_table_of_a_junk_text_layer() {
    let (layer, _) = markdown(PAGE_25, OcrMode::Disabled);
    assert!(
        !rows(&layer).iter().any(|row| row.chars().any(char::is_alphanumeric)),
        "the junk text layer gives no table row",
    );

    // The hidden text on this page misreads the printed value as `L349` and
    // the heading as `COMMI2rEE`. These cannot be valid OCR table values.
    let has_junk = |row: &str| {
        let normalized = alnum(row).to_ascii_lowercase();
        ["l349", "commi2ree"].iter().any(|junk| normalized.contains(*junk))
    };
    assert!(has_junk("| 3 48 | L349 | 4_16 |"));

    let (content, ocr_used) = markdown(PAGE_25, OcrMode::Auto);

    assert!(ocr_used, "OCR reads the page");
    assert!(!alnum(&content).is_empty(), "OCR recovers visible words from the page");
    let printed: Vec<&str> = rows(&content).into_iter().filter(|row| has_junk(row)).collect();
    assert!(
        printed.is_empty(),
        "junk table rows leaked into OCR output: {printed:?}\n{content}"
    );
}

#[test]
fn an_ocr_read_of_a_number_table_prints_its_numbers_only_in_the_table() {
    let check = |content: &str, mode: &str| {
        let standalone = content
            .lines()
            .filter(|line| {
                let line = line.trim();
                !line.is_empty() && line.chars().all(|character| character.is_ascii_digit())
            })
            .count();
        assert!(
            standalone < 80,
            "{mode}: {standalone} standalone number lines:\n{content}"
        );
        let count_3044 = content
            .split(|character: char| !character.is_ascii_alphanumeric())
            .filter(|word| *word == "3044")
            .count();
        assert_eq!(count_3044, 1, "{mode}: 3044 must print once:\n{content}");
        for repeated in ["7226", "8032", "7149", "7982"] {
            assert!(
                !content.lines().any(|line| line.trim() == repeated),
                "{mode}: {repeated} printed below the table:\n{content}"
            );
        }
    };
    for ocr_mode in [OcrMode::Auto, OcrMode::Force] {
        let (content, ocr_used) = markdown(PAGE_25, ocr_mode.clone());
        assert!(ocr_used, "{ocr_mode:?}: OCR reads the page");
        check(&content, &format!("{ocr_mode:?} Markdown"));
    }
    check(&plain(PAGE_25, OcrMode::Force), "Force Plain");
}

/// One US letter page with two ruled tables and a correct text layer, none of whose words is a common
/// small word, so automatic OCR reads the page.
fn two_ruled_tables() -> Vec<u8> {
    let mut content = String::from("0.5 w\n");
    let mut y = 740.0;
    let codes = ["F3 0F 10 /r", "VEX.LIG.F3.0F.WIG 11 /r", "EVEX.LLIG.F3.0F.W0 11 /r"];
    let columns = [45.0, 200.0, 240.0, 290.0, 360.0];
    let header: [&[&str]; 5] = [
        &["Code/", "Unit"],
        &["Op / En"],
        &["64/32 bit", "Mode"],
        &["CPU Unit", "Feature Flag"],
        &["Description"],
    ];
    ruled_row(&mut content, &mut y, &columns, &header);
    for i in 0..12 {
        let name = format!("rmm{}", i % 4 + 1);
        let operands = format!("WINCHSS {name}, m32");
        let action = format!(
            "{} scalar single-precision floating-point value from",
            ["Move", "Merge", "Load"][i % 3]
        );
        let target = format!("m32 to {name} register.");
        let cells: [&[&str]; 5] = [
            &[codes[i % 3], &operands],
            &[["A", "B", "C", "D", "E", "F", "G"][i % 7]],
            &["V/V"],
            &[["SSE", "AVX", "AVX512F"][i % 3]],
            &[&action, &target],
        ];
        ruled_row(&mut content, &mut y, &columns, &cells);
    }
    y -= 16.0;
    text(&mut content, 270.0, y, "Code Operand Encoding");
    y -= 16.0;
    let columns = [45.0, 105.0, 200.0, 330.0, 455.0];
    let header: [&[&str]; 5] = [
        &["Op/En"],
        &["Tuple Type"],
        &["Operand 1"],
        &["Operand 2"],
        &["Operand 3"],
    ];
    ruled_row(&mut content, &mut y, &columns, &header);
    for i in 0..7 {
        let cells: [&[&str]; 5] = [
            &[["A", "B", "C", "D", "E", "F", "G"][i]],
            &[["NA", "Tuple1 Scalar"][i % 2]],
            &["ModRM:reg (r, w)"],
            &["ModRM:r/m (r)"],
            &["NA"],
        ];
        ruled_row(&mut content, &mut y, &columns, &cells);
    }
    one_page_pdf(&content)
}

fn text(content: &mut String, x: f64, y: f64, line: &str) {
    writeln!(content, "BT /F1 7 Tf {x} {y} Td ({line}) Tj ET").unwrap();
}

fn rule(content: &mut String, from: (f64, f64), to: (f64, f64)) {
    writeln!(content, "{} {} m {} {} l S", from.0, from.1, to.0, to.1).unwrap();
}

/// Draws one row of a ruled table at `y` and moves `y` to the next row.
fn ruled_row(content: &mut String, y: &mut f64, columns: &[f64], cells: &[&[&str]]) {
    let top = *y + 7.0;
    for (x, cell) in columns.iter().zip(cells) {
        for (index, line) in cell.iter().enumerate() {
            text(content, *x, *y - 8.5 * index as f64, line);
        }
    }
    let lines = cells.iter().map(|cell| cell.len()).max().unwrap_or(1);
    *y -= 8.5 * lines as f64 + 3.0;
    let bottom = *y + 7.0;
    rule(content, (42.0, top), (560.0, top));
    rule(content, (42.0, bottom), (560.0, bottom));
    for x in columns.iter().map(|column| column - 3.0).chain([560.0]) {
        rule(content, (x, top), (x, bottom));
    }
}

fn one_page_pdf(content: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> \
         /Contents 4 0 R >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        write!(pdf, "{} 0 obj\n{object}\nendobj\n", index + 1).unwrap();
    }
    let xref = pdf.len();
    write!(pdf, "xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).unwrap();
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    write!(pdf, "trailer\n<< /Size {} /Root 1 0 R >>\n", objects.len() + 1).unwrap();
    write!(pdf, "startxref\n{xref}\n%%EOF\n").unwrap();
    pdf.into_bytes()
}

/// The number of tables in the Markdown: runs of lines that start with a pipe.
fn markdown_tables(content: &str) -> usize {
    let lines: Vec<bool> = content.lines().map(|line| line.starts_with('|')).collect();
    let after_other = std::iter::once(false).chain(lines.iter().copied());
    lines
        .iter()
        .zip(after_other)
        .filter(|(row, previous)| **row && !previous)
        .count()
}

fn covered_table_pdf() -> Vec<u8> {
    let mut content = String::from("0.5 w\n");
    let mut y = 740.0;
    let columns = [45.0, 150.0, 260.0, 350.0, 460.0];
    for (index, row) in [
        ["Item", "Shelf", "Team", "Owner", "Amount"],
        ["valves", "B10", "Harbour", "Falcon", "30.51"],
        ["bearings", "B11", "Granite", "Willow", "41.55"],
        ["filters", "B12", "Juniper", "Copper", "52.59"],
    ]
    .iter()
    .enumerate()
    {
        let cells: [&[&str]; 5] = row.each_ref().map(std::slice::from_ref);
        ruled_row(&mut content, &mut y, &columns, &cells);
        let _ = index;
    }
    // Opaque white paint over the table, then the visible page prose.
    writeln!(content, "1 g 0 0 612 792 re f 0 g").unwrap();
    text(
        &mut content,
        60.0,
        300.0,
        "The committee met on Tuesday to review plans for our bus routes.",
    );
    text(
        &mut content,
        60.0,
        282.0,
        "Members asked about schedules, budgets and parking for drivers.",
    );
    one_page_pdf(&content)
}

#[test]
fn a_ruled_table_under_opaque_paint_is_not_printed() {
    let pdf = covered_table_pdf();
    for ocr_mode in [OcrMode::Auto, OcrMode::Force] {
        let result = extract(&pdf, ocr_mode.clone(), OutputFormat::Plain, ResultFormat::Unified);
        assert!(
            result.content.contains("The committee met on Tuesday"),
            "{ocr_mode:?}: {}",
            result.content
        );
        for covered in ["Item", "valves", "B10", "Harbour", "30.51", "Juniper"] {
            assert!(
                !result.content.contains(covered),
                "{ocr_mode:?}: covered table word {covered:?} printed: {}",
                result.content
            );
        }
    }
}

fn assert_two_ruled_tables_are_printed(ocr_mode: OcrMode) {
    let pdf = two_ruled_tables();

    let elements = extract(&pdf, ocr_mode.clone(), OutputFormat::Plain, ResultFormat::ElementBased);
    let markdown = extract(&pdf, ocr_mode, OutputFormat::Markdown, ResultFormat::Unified);

    assert!(elements.metadata.ocr_used, "OCR reads the page");
    assert_eq!(elements.tables.len(), 2);
    let table_elements = elements
        .elements
        .iter()
        .filter(|element| element.element_type == ElementType::Table)
        .count();
    assert_eq!(table_elements, 2);
    assert_eq!(markdown_tables(&markdown.content), 2, "{}", markdown.content);
}

#[test]
fn an_automatic_read_of_a_correct_text_layer_prints_both_ruled_tables() {
    assert_two_ruled_tables_are_printed(OcrMode::Auto);
}

#[test]
fn a_forced_read_prints_both_ruled_tables() {
    assert_two_ruled_tables_are_printed(OcrMode::Force);
}
