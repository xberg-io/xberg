//! Parquet extraction through the public API, on the files that
//! `fixtures/parquet/generate.py` writes.

mod helpers;

use std::path::PathBuf;

use helpers::{extract_bytes_document, extract_uri_document};
use xberg::extractors::security::SecurityError;
use xberg::{
    ExtractInput, ExtractedDocument, ExtractionConfig, OutputFormat, SecurityLimits, XbergError, detect_mime_type,
    detect_mime_type_from_bytes, extract, get_extensions_for_mime, list_supported_formats, validate_mime_type,
};

const PARQUET_MIME: &str = "application/vnd.apache.parquet";

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/parquet")
        .join(format!("{name}.parquet"))
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixture_path(name)).expect("the committed fixture should be readable")
}

fn with_limits(limits: SecurityLimits) -> ExtractionConfig {
    ExtractionConfig {
        security_limits: Some(limits),
        ..ExtractionConfig::default()
    }
}

async fn extract_fixture(name: &str) -> ExtractedDocument {
    extract_bytes_document(&fixture(name), PARQUET_MIME, &ExtractionConfig::default())
        .await
        .unwrap_or_else(|error| panic!("{name} should extract: {error}"))
}

async fn extraction_error(bytes: Vec<u8>, config: &ExtractionConfig) -> XbergError {
    extract(ExtractInput::from_bytes(bytes, PARQUET_MIME, None), config)
        .await
        .expect_err("extraction should fail")
}

fn security_error(error: &XbergError) -> &SecurityError {
    let XbergError::Security {
        source: Some(source), ..
    } = error
    else {
        panic!("expected a security error, got {error:?}");
    };
    source.downcast_ref().expect("the source should be a SecurityError")
}

fn orchard_rows() -> Vec<Vec<&'static str>> {
    vec![
        vec![
            "plot",
            "orchard",
            "trees",
            "yield_tonnes",
            "irrigated",
            "price",
            "surveyed",
        ],
        vec!["1", "North|Ridge", "120", "12.5", "true", "1234.50", "2026-04-01"],
        vec!["2", "", "85", "", "false", "-0.05", "1969-12-31"],
        vec!["3", "Obstgarten Süd", "", "7.25", "", "", ""],
    ]
}

#[test]
fn parquet_is_registered_and_detected() {
    let bytes = fixture("orchards");
    assert_eq!(detect_mime_type_from_bytes(&bytes).unwrap(), PARQUET_MIME);
    assert_eq!(
        detect_mime_type("ORCHARDS.PARQUET".to_string(), false).unwrap(),
        PARQUET_MIME
    );
    for alias in ["application/x-parquet", "application/parquet"] {
        assert_eq!(validate_mime_type(alias).unwrap(), PARQUET_MIME);
    }
    assert_eq!(get_extensions_for_mime(PARQUET_MIME).unwrap(), ["parquet"]);
    assert!(
        list_supported_formats()
            .iter()
            .any(|format| format.extension == "parquet" && format.mime_type == PARQUET_MIME)
    );
    assert_ne!(
        detect_mime_type_from_bytes(b"PAR1 is the magic of a Parquet file.\n").unwrap(),
        PARQUET_MIME
    );
}

#[tokio::test]
async fn bytes_files_and_undeclared_types_give_the_same_rows() {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ..ExtractionConfig::default()
    };
    let undeclared = extract(
        ExtractInput::from_bytes(fixture("orchards"), "application/octet-stream", None),
        &config,
    )
    .await
    .unwrap()
    .results
    .remove(0);
    let documents = [
        extract_bytes_document(&fixture("orchards"), PARQUET_MIME, &config)
            .await
            .unwrap(),
        extract_uri_document(fixture_path("orchards"), None, &config)
            .await
            .unwrap(),
        undeclared,
    ];
    for document in documents {
        assert_eq!(document.mime_type, PARQUET_MIME);
        assert_eq!(document.tables.len(), 1);
        assert_eq!(document.tables[0].cells, orchard_rows());
        assert_eq!(
            document.tables[0].columns.as_deref(),
            Some(document.tables[0].cells[0].as_slice())
        );
        assert!(
            document
                .content
                .contains("| 1 | North\\|Ridge | 120 | 12.5 | true | 1234.50 | 2026-04-01 |")
        );
        assert!(document.processing_warnings.is_empty());
    }
}

#[tokio::test]
async fn every_scalar_type_has_a_defined_text() {
    let document = extract_fixture("every_type").await;
    let cells = &document.tables[0].cells;
    let expected = [
        ("i8", "-8"),
        ("u8", "255"),
        ("u32", "4294967295"),
        ("i64", "-9223372036854775808"),
        ("u64", "18446744073709551615"),
        ("f16", "1.5"),
        ("f32", "0.1"),
        ("f64", "NaN"),
        ("dec_wide", "-12345678901234567890123456789.012"),
        ("dec_256", "100000000000000000000000000000000000000000000000001"),
        ("time_ms", "01:02:03.004"),
        ("time_ns", "23:59:59"),
        ("ts_ms", "2026-04-01T09:30:05.250"),
        ("ts_us_utc", "2026-04-01T09:30:05.250000Z"),
        ("ts_ns", "1969-12-31T23:59:59.999999999"),
        ("binary", "[BLOB: 3 bytes]"),
        ("fixed", "[BLOB: 2 bytes]"),
        ("uuid", "12345678-9abc-def0-1234-56789abcdef0"),
        ("nothing", ""),
    ];
    assert_eq!(cells.len(), 3);
    assert!(cells.iter().all(|row| row.len() == expected.len()));
    let actual: Vec<(&str, &str)> = cells[0]
        .iter()
        .zip(&cells[1])
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    assert_eq!(actual, expected);
    assert!(cells[2].iter().all(String::is_empty), "nulls should be empty cells");

    let int96 = extract_fixture("int96").await;
    assert_eq!(int96.tables[0].cells, [["ts"], ["2026-04-01T09:30:05"], [""]]);
}

#[tokio::test]
async fn every_supported_encoding_and_codec_gives_the_same_rows() {
    let mut expected = vec![["id", "small", "code", "ratio", "flag"].map(str::to_string).to_vec()];
    for i in 0..40_i32 {
        let null_unless = |present: bool, value: String| if present { value } else { String::new() };
        expected.push(vec![
            (1_000 + 7 * i).to_string(),
            null_unless(i % 5 != 0, (i - 20).to_string()),
            null_unless(i % 7 != 0, format!("plot-{}-{i}", i / 10)),
            (f64::from(i) / 4.0).to_string(),
            (i % 3 == 0).to_string(),
        ]);
    }
    for name in [
        "rows_dictionary_snappy_v1",
        "rows_dictionary_zstd_v2",
        "rows_plain_gzip_v1",
        "rows_plain_none_v2",
        "rows_delta_zstd_v2",
        "rows_delta_length_v1",
    ] {
        assert_eq!(extract_fixture(name).await.tables[0].cells, expected, "{name}");
    }
}

#[tokio::test]
async fn nested_columns_are_left_out_with_a_warning() {
    let document = extract_fixture("nested").await;
    assert_eq!(
        document.tables[0].cells,
        [["id", "note"], ["1", "first"], ["2", "second"]]
    );
    let warnings: Vec<&str> = document
        .processing_warnings
        .iter()
        .map(|warning| warning.message.as_ref())
        .collect();
    assert_eq!(
        warnings,
        ["Nested columns are not extracted and were left out: \"tags\", \"site\""]
    );
}

#[tokio::test]
async fn unsupported_and_malformed_files_say_what_is_wrong() {
    let config = ExtractionConfig::default();
    let orchards = fixture("orchards");
    let mut encrypted = orchards.clone();
    encrypted[..4].copy_from_slice(b"PARE");
    let mut long_footer = orchards.clone();
    let trailer = long_footer.len() - 8;
    long_footer[trailer..trailer + 4].copy_from_slice(&u32::MAX.to_le_bytes());

    for (bytes, message) in [
        (fixture("rows_brotli"), "Brotli compression is not supported"),
        (encrypted, "the footer is encrypted"),
        (long_footer, "the footer length exceeds the file"),
        (orchards[..orchards.len() - 1].to_vec(), "the PAR1 trailer is missing"),
        (b"PAR1".to_vec(), "the footer is missing"),
        (b"plain text".to_vec(), "the PAR1 header is missing"),
    ] {
        let error = extraction_error(bytes, &config).await;
        assert!(matches!(error, XbergError::Parsing { .. }), "{error:?}");
        assert!(
            error.to_string().contains(message),
            "{error} should contain {message:?}"
        );
    }
}

#[tokio::test]
async fn security_limits_apply_at_their_exact_boundary() {
    // Seven columns by three rows and a header.
    let cells = |max_table_cells| {
        with_limits(SecurityLimits {
            max_table_cells,
            ..SecurityLimits::default()
        })
    };
    let document = extract_bytes_document(&fixture("orchards"), PARQUET_MIME, &cells(28))
        .await
        .unwrap();
    assert_eq!(document.tables[0].cells, orchard_rows());
    let error = extraction_error(fixture("orchards"), &cells(27)).await;
    assert!(
        matches!(security_error(&error), SecurityError::TooManyCells { .. }),
        "{error:?}"
    );

    let longest_text = "Obstgarten Süd".len();
    let entity = |max_entity_length| {
        with_limits(SecurityLimits {
            max_entity_length,
            ..SecurityLimits::default()
        })
    };
    assert!(
        extract_bytes_document(&fixture("orchards"), PARQUET_MIME, &entity(longest_text))
            .await
            .is_ok()
    );
    let error = extraction_error(fixture("orchards"), &entity(longest_text - 1)).await;
    assert!(
        matches!(security_error(&error), SecurityError::EntityTooLong { .. }),
        "{error:?}"
    );

    let size = fixture("orchards").len();
    let error = extraction_error(
        fixture("orchards"),
        &with_limits(SecurityLimits {
            max_content_size: size - 1,
            ..SecurityLimits::default()
        }),
    )
    .await;
    assert!(
        matches!(security_error(&error), SecurityError::ContentTooLarge { .. }),
        "{error:?}"
    );
}

#[tokio::test]
async fn decompression_is_bounded_by_ratio_and_size() {
    let bomb = fixture("decompression_bomb");
    let error = extraction_error(bomb.clone(), &ExtractionConfig::default()).await;
    assert!(
        matches!(security_error(&error), SecurityError::ZipBombDetected { .. }),
        "{error:?}"
    );

    let error = extraction_error(
        bomb.clone(),
        &with_limits(SecurityLimits {
            max_archive_size: 1024 * 1024,
            ..SecurityLimits::default()
        }),
    )
    .await;
    assert!(
        matches!(security_error(&error), SecurityError::ArchiveTooLarge { .. }),
        "{error:?}"
    );

    let trusted = with_limits(SecurityLimits {
        max_compression_ratio: usize::MAX,
        ..SecurityLimits::default()
    });
    let document = extract_bytes_document(&bomb, PARQUET_MIME, &trusted).await.unwrap();
    assert_eq!(document.tables[0].cells, [["zeros"], ["[BLOB: 67108864 bytes]"]]);
}
