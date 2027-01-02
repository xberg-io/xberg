#![cfg(all(feature = "pdf", feature = "paddle-ocr-ort", feature = "tokio-runtime"))]

use sha2::{Digest, Sha256};
use xberg::{ExtractInput, ExtractionConfig};

const TINTED: &[u8] = include_bytes!("fixtures/ocr/paddle-ledger-tinted-2503.png");
const CLEAN: &[u8] = include_bytes!("fixtures/ocr/paddle-ledger-clean-2503.png");

fn model_cache() -> std::path::PathBuf {
    let cache = std::env::var_os("XBERG_2503_PADDLE_CACHE").expect("pinned Paddle model cache");
    let cache = std::path::PathBuf::from(cache);
    let models = cache.join(concat!(
        "models--xberg-io--paddleocr-onnx-models/snapshots/",
        "bc5ec866cf0e798e667808dfa51b0ba8ad0dafc8/v6"
    ));
    for (file, expected) in [
        (
            "det/small/model.onnx",
            "b1a4f07289eda88d29239890b94ea2f9e29f5635a33ff6e165bb1b27dcea25fc",
        ),
        (
            "rec/small/model.onnx",
            "0cc734c53747ea66968d286f6e6597fc1c91df121964ab4be5085c156fcac892",
        ),
        (
            "rec/small/dict.txt",
            "b5f2bfe2bdd9448429e3e82b51c789775d9b42f2403d082b00662eb77e401c5d",
        ),
    ] {
        let bytes = std::fs::read(models.join(file)).expect("cached Paddle artifact");
        assert_eq!(hex::encode(Sha256::digest(bytes)), expected, "{file}");
    }
    cache
}

#[tokio::test]
#[ignore = "requires ONNX Runtime and XBERG_2503_PADDLE_CACHE"]
async fn paddle_plain_page_retains_exact_rows_of_standalone_table() {
    assert_paddle_plain_table_rows(None).await;
}

#[tokio::test]
#[ignore = "requires ONNX Runtime and XBERG_2503_PADDLE_CACHE"]
async fn paddle_explicit_cpu_retains_exact_rows_of_standalone_table() {
    assert_paddle_plain_table_rows(Some(xberg::AccelerationConfig {
        provider: xberg::ExecutionProviderType::Cpu,
        ..Default::default()
    }))
    .await;
}

async fn assert_paddle_plain_table_rows(acceleration: Option<xberg::AccelerationConfig>) {
    let cache = model_cache();
    let engine = xberg::engine::Engine::builder()
        .with_plugins(std::sync::Arc::new(
            xberg::plugins::PluginSet::new().expect("build a fresh plugin set"),
        ))
        .expect("install the isolated plugin set")
        .build();
    // Each isolated provider must match the same independent cell oracle for each scan.
    for (scan, image, expected_text, expected_grid) in [
        ("tinted", TINTED, TINTED_ROWS, TINTED_GRID),
        ("clean", CLEAN, CLEAN_ROWS, CLEAN_GRID),
    ] {
        let mut config: ExtractionConfig = serde_json::from_value(serde_json::json!({
            "use_cache": false,
            "output_format": "plain",
            "pages": {"extract_pages": true},
            "ocr": {
                "backend": "paddle-ocr",
                "language": ["eng"],
                "paddle_ocr_settings": {
                    "cache_dir": cache, "model_version": "pp-ocrv6", "model_tier": "small",
                    "enable_table_detection": true, "use_angle_cls": false
                }
            }
        }))
        .unwrap();
        config.acceleration = acceleration.clone();
        let batch = engine
            .extract(
                ExtractInput::from_bytes(image.to_vec(), "image/png", None),
                &config,
                &Default::default(),
            )
            .await
            .expect("standalone Paddle OCR succeeds");
        assert!(batch.errors.is_empty());
        let [doc] = batch.results.as_slice() else {
            panic!("expected one document")
        };
        let [page] = doc.pages.as_slice() else {
            panic!("expected one page")
        };
        let [table] = doc.tables.as_slice() else {
            panic!("expected one recognized table")
        };
        let [page_table] = page.tables.as_slice() else {
            panic!("expected one page table")
        };
        assert_paddle_grid(scan, &table.cells, expected_grid);
        assert_eq!(page_table.cells, table.cells, "{scan} page and document cell grids");
        assert_eq!(doc.content.trim(), expected_text, "{scan} plain document");
        assert_eq!(page.content.trim(), expected_text, "{scan} plain page");
    }
}

fn assert_paddle_grid(scan: &str, actual: &[Vec<String>], expected: &str) {
    let rows = expected.lines();
    assert_eq!(rows.clone().count(), 13, "{scan} fixture rows");
    assert_eq!(actual.len(), 13, "{scan} table rows");
    for (index, (row, expected_row)) in actual.iter().zip(rows).enumerate() {
        let expected_cells: Vec<_> = expected_row.split('\t').collect();
        assert_eq!(expected_cells.len(), 4, "{scan} fixture row {index} columns");
        assert_eq!(row.len(), 4, "{scan} table row {index} columns");
        let cells: Vec<_> = row.iter().map(String::as_str).collect();
        assert_eq!(cells, expected_cells, "{scan} table row {index} cells");
    }
}

#[cfg(feature = "ocr-tesseract-bundled-eng")]
#[tokio::test]
async fn tesseract_plain_table_keeps_automatic_and_explicit_segmentation() {
    let models = tempfile::tempdir().unwrap();
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    assert_eq!(
        hex::encode(Sha256::digest(english)),
        "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"
    );
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    for (psm, expected_psm) in [(None, "11"), (Some(6), "6")] {
        let mut config = serde_json::json!({
            "use_cache": false,
            "output_format": "plain",
            "pages": {"extract_pages": true},
            "ocr": {"backend": "tesseract", "language": ["eng"], "tessdata_path": models.path()}
        });
        if let Some(psm) = psm {
            config["ocr"]["tesseract_config"] = serde_json::json!({"psm": psm});
        }
        let config: ExtractionConfig = serde_json::from_value(config).unwrap();
        let batch = xberg::extract(ExtractInput::from_bytes(CLEAN.to_vec(), "image/png", None), &config)
            .await
            .expect("standalone Tesseract OCR succeeds");
        assert!(batch.errors.is_empty());
        let [doc] = batch.results.as_slice() else {
            panic!("expected one document")
        };
        let [page] = doc.pages.as_slice() else {
            panic!("expected one page")
        };
        assert_eq!(doc.metadata.additional["psm"], expected_psm);
        assert_eq!(doc.content.trim(), CLEAN_ROWS);
        assert_eq!(page.content.trim(), CLEAN_ROWS);
    }
}

const TINTED_ROWS: &str = "Item Count Budget Change
Code revlew 39 380,985 (6,250)
Tree planting 15 88,140 840.64
Signal timing 61 658,031 52,180
Pool repalrs 73 587,196 (6,697)
Snow removal 12 718,273 427.60
Fleld lights 24 679,264 51,642
Parks and trals 89 850,386 (1,865)
Water service 40 708,088 935.83
Street repalir 36 596,827 71,741
Llbrary hours 14 501,718 (3,276)
Fleet fuel 84 903,455 580.45
Bridge palint 27 163,782 91,463";

const CLEAN_ROWS: &str = "Item Count Budget Change
Code review 27 249,024 (7,425)
Tree planting 93 900,353 247.34
Signal timing 50 616,183 57,362
Pool repairs 16 591,902 (449)
Snow removal 63 195,184 606.67
Field lights 82 63,715 34,870
Parks and trails 33 980,402 (5,219)
Water service 75 146,286 693.88
Street repair 65 51,350 55,969
Library hours 42 519,291 (8,575)
Fleet fuel 94 947,938 324.72
Bridge paint 60 597,025 74,571";

const CLEAN_GRID: &str = include_str!("fixtures/ocr_explicit_sparse_pages_2503/rows.tsv");
const TINTED_GRID: &str = concat!(
    "Item\tCount\tBudget\tChange\n",
    "Code revlew\t39\t380,985\t(6,250)\n",
    "Tree planting\t15\t88,140\t840.64\n",
    "Signal timing\t61\t658,031\t52,180\n",
    "Pool repalrs\t73\t587,196\t(6,697)\n",
    "Snow removal\t12\t718,273\t427.60\n",
    "Fleld lights\t24\t679,264\t51,642\n",
    "Parks and trals\t89\t850,386\t(1,865)\n",
    "Water service\t40\t708,088\t935.83\n",
    "Street repalir\t36\t596,827\t71,741\n",
    "Llbrary hours\t14\t501,718\t(3,276)\n",
    "Fleet fuel\t84\t903,455\t580.45\n",
    "Bridge palint\t27\t163,782\t91,463",
);
