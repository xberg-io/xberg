//! The engine marks a read whose table cells can hold a text that is not a word of their region.

use super::*;
#[cfg(any(feature = "pdf", feature = "ocr-tesseract-bundled-eng"))]
use crate::core::config::OutputFormat;
use crate::ocr_metadata_keys::OCR_TABLE_TEXT_NOT_OF_REGION_METADATA_KEY;

#[cfg(any(feature = "pdf", feature = "ocr-tesseract-bundled-eng"))]
fn marked(result: &OcrExtractionResult) -> bool {
    result.metadata.contains_key(OCR_TABLE_TEXT_NOT_OF_REGION_METADATA_KEY)
}

/// Two tables of three columns and four rows, as the word list of one upright read. `amount` is the
/// amount of the third row as the engine read it.
fn two_tables_tsv(amount: &str) -> String {
    let mut tsv =
        "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n".to_owned();
    let rows = [
        ["Item", "Qty", "Amount"],
        ["Apple", "1", "10"],
        ["Banana", "2", amount],
        ["Cherry", "3", "30"],
    ];
    let mut line = 1usize;
    for (block, top) in [(1usize, 100usize), (2, 500)] {
        for (row, cells) in rows.iter().enumerate() {
            for (column, text) in cells.iter().enumerate() {
                tsv.push_str(&format!(
                    "5\t1\t{block}\t1\t{line}\t{}\t{}\t{}\t60\t20\t90\t{text}\n",
                    column + 1,
                    100 + column * 150,
                    top + row * 30,
                ));
            }
            line += 1;
        }
    }
    tsv
}

/// The tables of the word list `tsv`, and whether the engine marked the read.
fn tables_of(tsv: &str) -> (Vec<OcrTable>, bool) {
    let api = TesseractAPI::new().expect("the engine starts without a model");
    let config = TesseractConfig::default();
    let pool = TesseractApiPool::new();
    let models = ModelContext::for_path(String::new(), 6).expect("model context");
    let request = OcrRequest {
        source: OcrSource::Encoded(&[]),
        config: &config,
        api_pool: &pool,
        extraction_config: None,
        models: &models,
        policy: ImageOcrPolicy::Default,
        ci_debug_enabled: false,
        #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
        call_allowance: None,
        security_limits: SecurityLimits::default(),
        source_raster: std::sync::OnceLock::new(),
    };
    let mut metadata = HashMap::new();
    let detected = request
        .detect_tables(
            TableDetection {
                api: &api,
                tsv_data: tsv,
                table_mark_symbols: &[],
                dimensions: (800, 800),
                apply_pix_preprocessing: false,
                #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
                scale_only_source: false,
                #[cfg(feature = "pdf")]
                content: "",
                hocr_for_tables: None,
                #[cfg(feature = "pdf")]
                hocr_document: None,
                dictionary_filtered_line_count: 0,
                merged_first_filtered: false,
                #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
                leader_raster: None,
            },
            &mut metadata,
        )
        .expect("the tables of the word list");

    assert_eq!(
        detected.text_not_of_region,
        metadata.contains_key(OCR_TABLE_TEXT_NOT_OF_REGION_METADATA_KEY),
        "the metadata of the read carries the mark of its tables: {metadata:?}"
    );
    (detected.tables, detected.text_not_of_region)
}

/// A table that the engine builds from the words of its region in one upright read carries no mark.
#[test]
fn tables_of_the_words_of_one_upright_read_carry_no_mark() {
    let (tables, marked) = tables_of(&two_tables_tsv("20"));

    assert_eq!(tables.len(), 2, "{tables:?}");
    assert_eq!(tables[0].cells[2], ["Banana", "2", "20"]);
    assert!(!marked);
}

/// The cleaning of a table writes the minus sign of an amount as a hyphen, so the cell prints a text
/// that the read does not hold. The read is marked: the changed text could take the place of
/// another word of the read with that text.
#[cfg(feature = "pdf")]
#[test]
fn a_text_that_the_cleaning_of_a_table_changed_marks_the_read() {
    let (tables, marked) = tables_of(&two_tables_tsv("\u{2212}20"));

    assert_eq!(tables.len(), 2, "{tables:?}");
    assert_eq!(tables[0].cells[2], ["Banana", "2", "-20"]);
    assert!(marked);
}

/// A grid that the engine builds again from the whole scan marks the read, from the engine and from
/// the cache. The same page without that grid has no table and no mark.
#[cfg(feature = "pdf")]
#[test]
fn a_grid_of_the_whole_scan_marks_the_read() {
    let directory = tempfile::tempdir().unwrap();
    let cache = OcrCache::new(Some(directory.path().to_path_buf())).unwrap();
    let pool = TesseractApiPool::new();
    let image = include_bytes!("../../../../tests/fixtures/ocr_source_row_layout_2432/image-11-no-leaders.png");
    let config = TesseractConfig {
        psm: TessPageSegMode::PSM_SPARSE_TEXT as u8,
        use_cache: true,
        ..Default::default()
    };
    let read = |policy| {
        process_image_with_cache_and_policy(image, &config, &cache, &pool, Some(OutputFormat::Plain), policy).unwrap()
    };
    for entry in ["from the engine", "from the cache"] {
        let plain = read(ImageOcrPolicy::Default);
        assert!(plain.tables.is_empty(), "{entry}: {:?}", plain.tables);
        assert!(!marked(&plain), "{entry}: a read without a table has no mark");

        let of_the_scan = read(ImageOcrPolicy::StandaloneSparseRows);
        assert_eq!(of_the_scan.tables.len(), 1, "{entry}: {:?}", of_the_scan.tables);
        assert!(marked(&of_the_scan), "{entry}: {:?}", of_the_scan.metadata);
    }
}

/// A quantity that the first read misses comes from a second read of its cell. The read is marked,
/// because the lines of the first read do not hold that word.
#[cfg(feature = "ocr-tesseract-bundled-eng")]
#[test]
fn a_quantity_of_a_second_read_marks_the_read() {
    let directory = tempfile::tempdir().unwrap();
    let english = xberg_tesseract::bundled_eng_traineddata().expect("the test bundles English tessdata");
    std::fs::write(directory.path().join("eng.traineddata"), english).unwrap();
    let cache = OcrCache::new(Some(directory.path().join("cache"))).unwrap();
    let pool = TesseractApiPool::new();
    let image = include_bytes!("../../../../tests/fixtures/ocr/lone_quantity_invoice.png");
    let config = TesseractConfig {
        use_cache: false,
        tessdata_path: Some(directory.path().into()),
        ..Default::default()
    };

    let result =
        process_image_with_cache_and_policy(image, &config, &cache, &pool, None, ImageOcrPolicy::Default).unwrap();

    let row = result
        .tables
        .iter()
        .flat_map(|table| &table.cells)
        .find(|row| row.first().is_some_and(|cell| cell.trim().starts_with("Cleaning")))
        .unwrap_or_else(|| panic!("no row of the cleaning tablets: {:?}", result.tables));
    assert!(
        row.iter().any(|cell| cell.trim() == "5"),
        "the quantity comes from the second read: {row:?}"
    );
    assert!(marked(&result), "{:?}", result.metadata);
}

/// The table of a turned read is built in the frame of the turn and marks the read. The page is a
/// public table fixture, turned by a quarter in the test.
#[cfg(feature = "ocr-tesseract-bundled-eng")]
#[test]
#[ignore = "requires XBERG_OSD_TEST_MODEL pointing to the pinned tessdata_fast OSD model"]
fn a_table_of_a_turned_read_marks_the_read() {
    let directory = tempfile::tempdir().unwrap();
    let english = xberg_tesseract::bundled_eng_traineddata().expect("the test bundles English tessdata");
    std::fs::write(directory.path().join("eng.traineddata"), english).unwrap();
    let model = std::env::var_os("XBERG_OSD_TEST_MODEL").expect("set the pinned OSD model path");
    std::fs::copy(model, directory.path().join("osd.traineddata")).unwrap();
    let upright = image::load_from_memory(include_bytes!(
        "../../../../tests/fixtures/ocr_dot_leader_2503/clean_table.png"
    ))
    .unwrap();
    let mut turned = std::io::Cursor::new(Vec::new());
    upright
        .rotate90()
        .write_to(&mut turned, image::ImageFormat::Png)
        .unwrap();
    let cache = OcrCache::new(Some(directory.path().join("cache"))).unwrap();
    let pool = TesseractApiPool::new();
    let config = TesseractConfig {
        psm: TessPageSegMode::PSM_AUTO_OSD as u8,
        output_format: "markdown".to_owned(),
        use_cache: false,
        tessdata_path: Some(directory.path().into()),
        ..Default::default()
    };

    let result = process_image_with_cache_and_policy(
        turned.get_ref(),
        &config,
        &cache,
        &pool,
        Some(OutputFormat::Markdown),
        ImageOcrPolicy::Default,
    )
    .unwrap();

    assert!(
        result
            .metadata
            .contains_key(crate::ocr_metadata_keys::OCR_RECOGNITION_PAGE_TURNED_METADATA_KEY),
        "the engine reports the turn: {:?}",
        result.metadata
    );
    assert!(!result.tables.is_empty(), "the turned read has a table");
    assert!(marked(&result), "{:?}", result.metadata);
}
