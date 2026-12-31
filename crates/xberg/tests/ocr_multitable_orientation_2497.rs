#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    any(feature = "auto-rotate", feature = "auto-rotate-tract")
))]

mod helpers;

use std::{env, fs, process::Command};

use sha2::{Digest, Sha256};
use xberg::{BoundingBox, ExtractInput, ExtractedDocument, ExtractionConfig, OcrConfig};

const CASE: &str = "implicit_rotation_recovers_two_tables_when_primary_iterator_words_cover_its_output";
const CHILD: &str = "XBERG_MULTITABLE_2497_CHILD";
const MODEL_CACHE_PATH: &str = concat!(
    "models--xberg-io--paddleocr-onnx-models/snapshots/bc5ec866cf0e798e667808dfa51b0ba8ad0dafc8/",
    "v2/classifiers/PP-LCNet_x1_0_doc_ori.onnx"
);
const MODEL_HASH: &str = "6b742aebce6f0f7f71f747931ac7becfc7c96c51641e14943b291eeb334e7947";

/// Names the output format of a child run: `plain`, or `default` for the format of a caller that asks for none.
const FORMAT: &str = "XBERG_TABLES_2497_FORMAT";

fn output_format() -> xberg::OutputFormat {
    match env::var(FORMAT).as_deref() {
        Ok("plain") => xberg::OutputFormat::Plain,
        _ => ExtractionConfig::default().output_format,
    }
}

/// The words of the page text, without the marks that Markdown sets around headings and cells.
fn page_words(document: &xberg::ExtractedDocument) -> Vec<&str> {
    let markdown = output_format() != xberg::OutputFormat::Plain;
    let mark = |word: &str| {
        word == "|"
            || word.chars().all(|sign| sign == '#')
            || (word.contains("---") && word.chars().all(|sign| "|-:".contains(sign)))
    };
    let words = document.content.split_whitespace();
    words.filter(|word| !(markdown && mark(word))).collect()
}

fn in_pinned_child(case: &str) -> bool {
    if env::var(CHILD).as_deref() == Ok(case) {
        return true;
    }
    let Some(model) = env::var_os("XBERG_ORIENTATION_TEST_MODEL") else {
        return helpers::require_or_skip(
            "XBERG_REQUIRE_MODELS",
            "the PP-LCNet document-orientation model (XBERG_ORIENTATION_TEST_MODEL)",
        );
    };
    let temp = tempfile::tempdir().unwrap();
    let hub = temp.path().join("hub");
    let model_path = hub.join(MODEL_CACHE_PATH);
    fs::create_dir_all(model_path.parent().unwrap()).unwrap();
    let bytes = fs::read(model).unwrap();
    assert_eq!(hex::encode(Sha256::digest(&bytes)), MODEL_HASH);
    fs::write(model_path, bytes).unwrap();
    let tessdata = temp.path().join("tessdata");
    fs::create_dir(&tessdata).unwrap();
    let english = xberg_tesseract::bundled_eng_traineddata().expect("enable bundle-tessdata-eng");
    assert_eq!(
        hex::encode(Sha256::digest(english)),
        "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"
    );
    fs::write(tessdata.join("eng.traineddata"), english).unwrap();
    for format in ["plain", "default"] {
        let output = Command::new(env::current_exe().unwrap())
            .args(["--exact", case, "--include-ignored", "--nocapture"])
            .env(FORMAT, format)
            .env(CHILD, case)
            .env("HF_HOME", temp.path())
            .env("HF_HUB_CACHE", &hub)
            .env("HF_HUB_OFFLINE", "1")
            .env("TESSDATA_PREFIX", &tessdata)
            .env("XBERG_CACHE_DIR", temp.path().join("xberg"))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"),
            "{format}: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr),
        );
    }
    false
}

async fn extract(pdf: &[u8], ocr: Option<OcrConfig>) -> ExtractedDocument {
    extract_with_structure(pdf, ocr, false).await
}

async fn extract_with_structure(
    pdf: &[u8],
    ocr: Option<OcrConfig>,
    include_document_structure: bool,
) -> ExtractedDocument {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Force,
        use_cache: false,
        output_format: output_format(),
        include_document_structure,
        ocr,
        pages: Some(xberg::core::config::PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let output = xberg::extract(ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None), &config)
        .await
        .expect("real OCR extraction");
    assert!(output.errors.is_empty());
    let [document] = <[_; 1]>::try_from(output.results).unwrap();
    assert!(document.metadata.ocr_used);
    document
}

/// The printed cells of the two strict tables. A page that is `read_twice` has one number on which the
/// two reads differ, and its cell holds both, the first read's number first (#4963). ~keep
fn strict_cells(read_twice: bool) -> Vec<Vec<Vec<String>>> {
    let mut tables: Vec<Vec<Vec<String>>> = serde_json::from_str(include_str!(
        "fixtures/ocr/multitable_orientation_2497/strict-cells.json"
    ))
    .unwrap();
    let mut disputed: Vec<_> = tables
        .iter_mut()
        .flatten()
        .flatten()
        .filter(|cell| *cell == "79,477")
        .collect();
    assert_eq!(disputed.len(), 1);
    if read_twice {
        disputed[0].push_str(" 19,477");
    }
    tables
}

#[track_caller]
fn assert_tables(document: &ExtractedDocument, expected: &[Vec<Vec<String>>], frame: (f64, f64)) {
    assert_eq!(document.tables.len(), 2, "two independently owned tables");
    let [page] = document.pages.as_slice() else {
        panic!("one extracted page")
    };
    assert_eq!(page.tables.len(), document.tables.len());
    for (table, page_table) in document.tables.iter().zip(&page.tables) {
        assert_eq!(table.cells, page_table.cells);
        assert_eq!(table.bounding_box, page_table.bounding_box);
    }
    for (table, expected) in document.tables.iter().zip(expected) {
        assert_eq!(table.page_number, 1);
        assert_eq!(&table.cells, expected);
        let BoundingBox { x0, y0, x1, y1 } = table.bounding_box.unwrap();
        assert!(0. <= x0 && x0 < x1 && x1 <= frame.0 && 0. <= y0 && y0 < y1 && y1 <= frame.1);
    }
    let words = expected
        .iter()
        .flatten()
        .flatten()
        .flat_map(|cell| cell.split_whitespace())
        .collect::<Vec<_>>();
    assert!(matches!(words.len(), 200 | 201), "{} words", words.len());
    assert_eq!(page_words(document), words);
    assert_eq!(page.content.trim(), document.content.trim());
    assert!(document.ocr_elements.is_empty());
    assert!(
        document
            .processing_warnings
            .iter()
            .all(|warning| warning.source != "ocr")
    );
}

#[cfg(feature = "paddle-ocr-ort")]
fn assert_detached_upright_structure(document: &ExtractedDocument) {
    let structure = serde_json::to_value(document.document.as_ref().expect("requested structure")).unwrap();
    let nodes = structure["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2);
    let source_rectangles = [[38.4, 459.84, 475.2, 742.08], [38.4, 75.84, 475.2, 358.08]];
    for ((node, table), expected) in nodes.iter().zip(&document.tables).zip(source_rectangles) {
        let bbox = table.bounding_box.unwrap();
        for (actual, expected) in [bbox.x0, bbox.y0, bbox.x1, bbox.y1].into_iter().zip(expected) {
            assert!(
                (actual - expected).abs() < 0.01,
                "point coordinate {actual} != {expected}"
            );
        }
        assert_eq!(node["content"]["node_type"], "table");
        let cells = node["content"]["grid"]["cells"].as_array().unwrap();
        assert_eq!(cells.len(), 80);
        for (cell, text) in cells.iter().zip(table.cells.iter().flatten()) {
            assert_eq!(cell["content"], *text);
            assert!(cell.get("bbox").is_none_or(serde_json::Value::is_null));
        }
        assert_eq!(node["bbox"], serde_json::to_value(bbox).unwrap());
    }
}

#[tokio::test]
#[ignore = "needs the orientation model"]
async fn implicit_rotation_recovers_two_tables_when_primary_iterator_words_cover_its_output() {
    if !in_pinned_child(CASE) {
        return;
    }
    let expected: Vec<Vec<Vec<String>>> =
        serde_json::from_str(include_str!("fixtures/ocr/multitable_orientation_2497/cells.json")).unwrap();
    assert_eq!(expected.iter().map(Vec::len).collect::<Vec<_>>(), [20, 20]);
    let upright = include_bytes!("fixtures/ocr/multitable_orientation_2497/two-tables-0.pdf");
    assert_tables(&extract(upright, None).await, &expected, (612.48, 792.));
    #[cfg(feature = "paddle-ocr-ort")]
    {
        let structured = extract_with_structure(upright, None, true).await;
        assert_tables(&structured, &expected, (612.48, 792.));
        assert_detached_upright_structure(&structured);
    }
    // A half turn leaves the topmost table of the supplied page first in the recovered array. ~keep
    let upside_down: Vec<Vec<Vec<String>>> = expected.iter().rev().cloned().collect();
    for (rotated, frame, expected) in [
        (
            include_bytes!("fixtures/ocr/multitable_orientation_2497/two-tables-90.pdf").as_slice(),
            (792., 612.48),
            &expected,
        ),
        (
            include_bytes!("fixtures/ocr/multitable_orientation_2497/two-tables-270.pdf").as_slice(),
            (792., 612.48),
            &expected,
        ),
        (
            include_bytes!("fixtures/ocr/multitable_orientation_2497/two-tables-180.pdf").as_slice(),
            (612.48, 792.),
            &upside_down,
        ),
    ] {
        let forced = extract(
            rotated,
            Some(OcrConfig {
                auto_rotate: Some(true),
                ..Default::default()
            }),
        )
        .await;
        assert_tables(&forced, expected, frame);
        let disabled = extract(
            rotated,
            Some(OcrConfig {
                auto_rotate: Some(false),
                ..Default::default()
            }),
        )
        .await;
        assert!(disabled.tables.is_empty(), "an explicit false rotation keeps its read");
        assert!(disabled.ocr_elements.is_empty());
        assert_ne!(disabled.content, forced.content);
        assert!(
            disabled
                .processing_warnings
                .iter()
                .any(|warning| warning.message.contains("recognition noise"))
        );
        let implicit = extract(rotated, None).await;
        assert_tables(&implicit, expected, frame);
        for (actual, control) in implicit.tables.iter().zip(&forced.tables) {
            assert_eq!(actual.bounding_box, control.bounding_box);
        }
    }

    let both_readings = strict_cells(true);
    let expected = strict_cells(false);
    assert_eq!(expected.iter().map(Vec::len).collect::<Vec<_>>(), [20, 20]);
    let upright = include_bytes!("fixtures/ocr/multitable_orientation_2497/strict-two-tables-0.pdf");
    assert_tables(&extract(upright, None).await, &both_readings, (612.48, 792.));
    let rotated = include_bytes!("fixtures/ocr/multitable_orientation_2497/strict-two-tables-90.pdf");
    let forced = extract(
        rotated,
        Some(OcrConfig {
            auto_rotate: Some(true),
            ..Default::default()
        }),
    )
    .await;
    assert_tables(&forced, &expected, (792., 612.48));
    let implicit = extract(rotated, None).await;
    assert_tables(&implicit, &expected, (792., 612.48));
    for (actual, control) in implicit.tables.iter().zip(forced.tables) {
        assert_eq!(actual.bounding_box, control.bounding_box);
    }
}

#[tokio::test]
#[ignore = "needs the orientation model"]
async fn implicit_sideways_heading_recovers_exact_source_and_table_bounds() {
    if !in_pinned_child("implicit_sideways_heading_recovers_exact_source_and_table_bounds") {
        return;
    }
    let _ = tracing_subscriber::fmt()
        .with_env_filter("xberg::pdf::ocr::detached_selection_proof=debug")
        .with_ansi(false)
        .without_time()
        .try_init();
    tracing::debug!(target: "xberg::pdf::ocr::detached_selection_proof", "case explicit");
    let pdf = include_bytes!("fixtures/ocr/detached_heading_frame_2497/heading-table-90.pdf");
    assert_eq!(
        hex::encode(Sha256::digest(pdf)),
        "1128fc7e3586699c33b14372e71265e2cec284311c493a7a85ac1c0ac30073a0"
    );
    let expected: Vec<Vec<String>> =
        serde_json::from_str(include_str!("fixtures/ocr/detached_heading_frame_2497/cells.json")).unwrap();
    assert_eq!(expected.len(), 46);
    assert!(expected.iter().all(|row| row.len() == 8));
    let forced = extract(
        pdf,
        Some(OcrConfig {
            auto_rotate: Some(true),
            ..Default::default()
        }),
    )
    .await;
    tracing::debug!(target: "xberg::pdf::ocr::detached_selection_proof", "case implicit");
    let implicit = extract(pdf, None).await;
    assert_heading_and_table(&forced, &expected);
    assert_heading_and_table(&implicit, &expected);
    assert_eq!(implicit.tables[0].bounding_box, forced.tables[0].bounding_box);
    assert!(implicit.ocr_elements.is_empty());
}

#[track_caller]
fn assert_heading_and_table(document: &ExtractedDocument, expected: &[Vec<String>]) {
    const HEADING: &str = "Cedar Company Ledger Summary For The March Quarter Report 2026";
    let [table] = document.tables.as_slice() else {
        panic!("expected one table, found {}", document.tables.len());
    };
    assert_eq!(table.cells.as_slice(), expected);
    assert_eq!(table.page_number, 1);
    let [page] = document.pages.as_slice() else {
        panic!("expected one extracted page");
    };
    let [page_table] = page.tables.as_slice() else {
        panic!("expected one page table");
    };
    assert_eq!(page_table.cells, table.cells);
    assert_eq!(page_table.bounding_box, table.bounding_box);
    assert_eq!(page.content.trim(), document.content.trim());
    let words = HEADING
        .split_whitespace()
        .chain(expected.iter().flatten().flat_map(|cell| cell.split_whitespace()))
        .collect::<Vec<_>>();
    assert_eq!(words.len(), 470);
    assert_eq!(page_words(document), words);
    let bbox = table.bounding_box.expect("table bounds in rotated PDF page points");
    let source_bounds = [53.76, 36.48, 689.28, 583.68];
    for (actual, expected) in [bbox.x0, bbox.y0, bbox.x1, bbox.y1].into_iter().zip(source_bounds) {
        assert!(
            (actual - expected).abs() < 0.01,
            "point coordinate {actual} != {expected}"
        );
    }
}

const NOISE_CASE: &str = "implicit_rotation_keeps_a_noise_read_when_no_tables_are_recovered";

fn scrambled_page(source: &[u8]) -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};
    const TILE: usize = 12;
    let source = Document::load_mem(source).unwrap();
    let (width, height, raw) = source
        .objects
        .values()
        .find_map(|object| {
            let Object::Stream(stream) = object else { return None };
            let size = |key: &[u8]| stream.dict.get(key).ok()?.as_i64().ok().map(|value| value as usize);
            let raw = stream.decompressed_content().ok()?;
            if stream.dict.get(b"Subtype").ok()?.as_name().ok()? != b"Image" {
                return None;
            }
            Some((size(b"Width")?, size(b"Height")?, raw))
        })
        .expect("one raster");
    assert_eq!(raw.len(), width * height * 3);
    let (columns, rows) = (width / TILE, height / TILE);
    let mut order = (0..columns * rows).collect::<Vec<_>>();
    let mut state = 12345u64;
    for index in (1..order.len()).rev() {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        order.swap(index, (state >> 33) as usize % (index + 1));
    }
    let mut pixels = raw.clone();
    for (target, &from) in order.iter().enumerate() {
        let (tx, ty, fx, fy) = (
            target % columns * TILE,
            target / columns * TILE,
            from % columns * TILE,
            from / columns * TILE,
        );
        for row in 0..TILE {
            let (to, at) = (((ty + row) * width + tx) * 3, ((fy + row) * width + fx) * 3);
            pixels[to..to + TILE * 3].copy_from_slice(&raw[at..at + TILE * 3]);
        }
    }
    let mut pdf = Document::with_version("1.4");
    let pages = pdf.new_object_id();
    let (w, h) = (width as f32 * 72.0 / 150.0, height as f32 * 72.0 / 150.0);
    let scan = pdf.add_object(Stream::new(
        dictionary! { "Type"=>"XObject", "Subtype"=>"Image", "Width"=>width as i64, "Height"=>height as i64,
        "ColorSpace"=>"DeviceRGB", "BitsPerComponent"=>8 },
        pixels,
    ));
    let content = pdf.add_object(Stream::new(
        dictionary! {},
        format!("q {w} 0 0 {h} 0 0 cm /Scan Do Q").into_bytes(),
    ));
    let page = pdf.add_object(dictionary! {
        "Type"=>"Page", "Parent"=>pages, "Contents"=>content,
        "MediaBox"=>vec![0.into(), 0.into(), w.into(), h.into()],
        "Resources"=>dictionary! { "XObject"=>dictionary! { "Scan"=>scan } },
    });
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type"=>"Pages", "Kids"=>vec![page.into()], "Count"=>1 }),
    );
    let root = pdf.add_object(dictionary! { "Type"=>"Catalog", "Pages"=>pages });
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    bytes
}

#[tokio::test]
#[ignore = "needs the orientation model"]
async fn implicit_rotation_keeps_a_noise_read_when_no_tables_are_recovered() {
    if !in_pinned_child(NOISE_CASE) {
        return;
    }
    let noise = scrambled_page(include_bytes!(
        "fixtures/ocr/multitable_orientation_2497/two-tables-90.pdf"
    ));
    let implicit = extract(&noise, None).await;
    let disabled = extract(
        &noise,
        Some(OcrConfig {
            auto_rotate: Some(false),
            ..Default::default()
        }),
    )
    .await;
    assert!(!implicit.content.trim().is_empty());
    assert!(implicit.tables.is_empty());
    assert!(implicit.ocr_elements.is_empty());
    assert_eq!(implicit.content, disabled.content);
    assert!(
        implicit
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains("recognition noise"))
    );
}

/// Each page holds two tables and the number 482, which stands upright on the turned page: a turned read of
/// the tables cannot read it, and the read of the page as it lies does.
#[tokio::test]
#[ignore = "needs the orientation model"]
async fn a_number_that_only_the_sideways_read_finds_prints_beside_the_recovered_tables() {
    if !in_pinned_child("a_number_that_only_the_sideways_read_finds_prints_beside_the_recovered_tables") {
        return;
    }
    let expected: Vec<Vec<Vec<String>>> =
        serde_json::from_str(include_str!("fixtures/ocr/turned_upright_number/cells.json")).unwrap();
    for (name, pdf) in [
        (
            "between two columns, found by the second read",
            include_bytes!("fixtures/ocr/turned_upright_number/gap-second-read-90.pdf").as_slice(),
        ),
        (
            "near a cell, found by the second read",
            include_bytes!("fixtures/ocr/turned_upright_number/near-second-read-90.pdf").as_slice(),
        ),
    ] {
        let document = extract(pdf, None).await;
        assert!(document.metadata.ocr_used);
        let tables = document.tables.iter().map(|table| &table.cells).collect::<Vec<_>>();
        assert_eq!(tables, expected.iter().collect::<Vec<_>>(), "a number {name}");
        let lines = document.content.lines().filter(|line| line.trim() == "482");
        assert_eq!(
            lines.count(),
            1,
            "a number {name} is one line of its own: {}",
            document.content
        );
        let mut printed = page_words(&document);
        let numbers = printed.iter().filter(|word| **word == "482").count();
        assert_eq!(numbers, 1, "a number {name} prints once: {}", document.content);
        printed.retain(|word| *word != "482");
        assert_eq!(printed, expected.concat().concat(), "a number {name}");
        let [page] = document.pages.as_slice() else {
            panic!("one page");
        };
        assert_eq!(page.content.trim(), document.content.trim());
    }
}
