use super::*;

#[test]
fn test_parse_csv_simple() {
    let rows = parse_csv("a,b,c\n1,2,3\n", ',');
    assert_eq!(rows, vec![vec!["a", "b", "c"], vec!["1", "2", "3"]]);
}

#[test]
fn test_parse_csv_quoted() {
    let rows = parse_csv("\"hello, world\",b,c\n", ',');
    assert_eq!(rows, vec![vec!["hello, world", "b", "c"]]);
}

#[test]
fn test_parse_csv_escaped_quotes() {
    let rows = parse_csv("\"say \"\"hello\"\"\",b\n", ',');
    assert_eq!(rows, vec![vec!["say \"hello\"", "b"]]);
}

#[test]
fn test_parse_tsv() {
    let rows = parse_csv("a\tb\tc\n1\t2\t3\n", '\t');
    assert_eq!(rows, vec![vec!["a", "b", "c"], vec!["1", "2", "3"]]);
}

#[test]
fn test_parse_csv_crlf() {
    let rows = parse_csv("a,b\r\n1,2\r\n", ',');
    assert_eq!(rows, vec![vec!["a", "b"], vec!["1", "2"]]);
}

#[test]
fn test_parse_csv_empty_fields() {
    let rows = parse_csv("a,,c\n", ',');
    assert_eq!(rows, vec![vec!["a", "", "c"]]);
}

#[test]
fn test_build_markdown_table() {
    let rows = vec![
        vec!["Name".to_string(), "Age".to_string()],
        vec!["Alice".to_string(), "30".to_string()],
    ];
    let md = build_markdown_table(&rows, true);
    assert!(md.contains("| Name | Age |"));
    assert!(md.contains("| --- | --- |"));
    assert!(md.contains("| Alice | 30 |"));
}

#[test]
fn should_build_markdown_with_empty_header_for_headerless_rows() {
    let rows = vec![
        vec!["Alice".to_string(), "NYC".to_string()],
        vec!["Bob".to_string(), "LA".to_string()],
    ];

    let markdown = build_markdown_table(&rows, false);

    assert!(markdown.starts_with("|  |  |\n| --- | --- |\n"));
    assert!(markdown.contains("| Alice | NYC |"));
    assert!(markdown.contains("| Bob | LA |"));
}

#[tokio::test]
async fn test_csv_extractor_plugin_interface() {
    let extractor = CsvExtractor::new();
    assert_eq!(extractor.name(), "csv-extractor");
    assert_eq!(extractor.version(), env!("CARGO_PKG_VERSION"));
    assert_eq!(extractor.priority(), 60);
    assert_eq!(
        extractor.supported_mime_types(),
        &["text/csv", "text/tab-separated-values"]
    );
}

#[tokio::test]
async fn test_csv_extractor_output() {
    let extractor = CsvExtractor::new();
    let config = ExtractionConfig::default();
    let csv_data = b"Name,Age,City\nAlice,30,NYC\nBob,25,LA\n";

    let result = extractor
        .extract_content(csv_data, "text/csv", &config)
        .await
        .expect("CSV extraction should succeed");

    assert!(!result.tables.is_empty());
    assert!(matches!(
        result.elements.as_slice(),
        [crate::types::internal::InternalElement {
            kind: crate::types::internal::ElementKind::Table { table_index: 0 },
            ..
        }]
    ));
    let markdown = crate::rendering::render_markdown(&result);
    assert!(markdown.contains("| Name | Age | City |"));
    assert!(markdown.contains("| Alice | 30 | NYC |"));
    assert!(!markdown.contains("Row 1:"));

    let plain = crate::rendering::render_plain(&result);
    assert_eq!(plain, "Name Age City\nAlice 30 NYC\nBob 25 LA");
    assert!(!plain.contains('|'));

    if let Some(FormatMetadata::Csv(csv_meta)) = &result.metadata.format {
        assert!(csv_meta.has_header);
    } else {
        panic!("Expected FormatMetadata::Csv");
    }
}

#[tokio::test]
async fn should_render_headerless_csv_without_promoting_first_data_row() {
    // A numeric first row is unambiguously data, so it stays headerless and
    // the first row is not promoted into the header. (An all-text first row
    // is treated as a header instead — see xberg-io/xberg#1369.)
    let extractor = CsvExtractor::new();
    let config = ExtractionConfig::default();
    let csv_data = b"1,2,3\n4,5,6\n";

    let result = extractor
        .extract_content(csv_data, "text/csv", &config)
        .await
        .expect("CSV extraction should succeed");

    let markdown = crate::rendering::render_markdown(&result);
    assert!(markdown.starts_with("|  |  |  |\n| --- | --- | --- |\n"));
    assert!(markdown.contains("| 1 | 2 | 3 |"));
    assert!(markdown.contains("| 4 | 5 | 6 |"));

    let plain = crate::rendering::render_plain(&result);
    assert_eq!(plain, "1 2 3\n4 5 6");
}

#[tokio::test]
async fn test_csv_extractor_quoted_fields() {
    let extractor = CsvExtractor::new();
    let config = ExtractionConfig::default();
    let csv_data = b"Name,Description\n\"Smith, John\",\"Has a comma, inside\"\n";

    let result = extractor
        .extract_content(csv_data, "text/csv", &config)
        .await
        .expect("CSV extraction with quoted fields should succeed");

    assert!(!result.tables.is_empty());
}

#[test]
fn test_detect_delimiter_comma() {
    assert_eq!(detect_delimiter("a,b,c\n1,2,3\n4,5,6"), ',');
}

#[test]
fn test_detect_delimiter_semicolon() {
    assert_eq!(detect_delimiter("a;b;c\n1;2;3\n4;5;6"), ';');
}

#[test]
fn test_detect_delimiter_pipe() {
    assert_eq!(detect_delimiter("a|b|c\n1|2|3\n4|5|6"), '|');
}

#[test]
fn test_detect_delimiter_tab() {
    assert_eq!(detect_delimiter("a\tb\tc\n1\t2\t3\n4\t5\t6"), '\t');
}

#[test]
fn test_detect_delimiter_semicolons_with_commas_in_values() {
    assert_eq!(
        detect_delimiter("\"last, first\";age;city\n\"doe, john\";30;NYC\n\"smith, jane\";25;LA"),
        ';'
    );
}

#[test]
fn detect_delimiter_ignores_title_line_above_semicolon_data_with_decimal_commas() {
    assert_eq!(
        detect_delimiter("Sales report\nName;City;Amount\nAnn;Oslo;1,5\nBob;Rome;2,5\n"),
        ';'
    );
}

#[test]
fn detect_delimiter_ignores_two_title_lines_and_blank_line_above_tab_data() {
    let text = "Account Statement\nPeriod: Jan 2026\n\nDate\tText\tAmount\n01.01.2026\tRent, flat\t-900,00\n02.01.2026\tFood, bar\t-12,50\n";
    assert_eq!(detect_delimiter(text), '\t');
}

#[test]
fn detect_delimiter_ignores_a_decimal_comma_in_a_line_below_the_title() {
    let text = "Account Statement\nOpening balance: 1.234,56 EUR\nDate;Text;Amount\n01.01.2026;Rent;-900,00\n02.01.2026;Food;-12,50\n";
    assert_eq!(detect_delimiter(text), ';');
}

#[test]
fn detect_delimiter_ignores_quoted_title_holding_a_semicolon() {
    assert_eq!(
        detect_delimiter("\"Statement; 2026\"\nDate;Amount\n01.01.2026;-900,00\n02.01.2026;-12,50"),
        ';'
    );
}

#[test]
fn detect_delimiter_keeps_comma_for_title_above_comma_file_with_multiline_quoted_semicolons() {
    let text = "Export\nid,text\n1,\"a; b\nc; d\ne; f\"\n2,\"x; y\nz; w\"\n";
    assert_eq!(detect_delimiter(text), ',');
}

#[test]
fn detect_delimiter_keeps_comma_when_one_line_of_prose_holds_a_semicolon() {
    assert_eq!(detect_delimiter("Comment\nGood\nFine; thanks\nOk\nBad"), ',');
}

#[test]
fn detect_delimiter_keeps_comma_for_title_above_a_list_with_spaced_separators() {
    assert_eq!(
        detect_delimiter("Authors\nLee K; Wu P\nWu P; Lee K\nLee K; Roy A\n"),
        ','
    );
}

#[test]
fn detect_delimiter_ignores_a_quoted_title_separator_for_prose_detection() {
    let text = "\"Authors;2026\"\nLee K; Wu P\nWu P; Lee K\n";
    assert_eq!(detect_delimiter(text), ',');
}

#[test]
fn detect_delimiter_keeps_comma_for_short_records_under_a_wider_header() {
    let text = "Export\nname,genres,rating\nAlice,Drama|Comedy\nBob,Action|Drama\n";
    assert_eq!(detect_delimiter(text), ',');
}

#[test]
fn detect_delimiter_respects_quoted_field_boundaries_below_a_title() {
    let text = "Export\n\"id\",\"a;b;c\"\n\"1\",\"d;e;f\"\n\"2\",\"g;h;i\"\n";
    assert_eq!(detect_delimiter(text), ',');
    assert_eq!(parse_csv(text, detect_delimiter(text))[2], ["1", "d;e;f"]);
}

#[test]
fn detect_delimiter_keeps_literal_quotes_in_unquoted_fields_below_a_title() {
    let text = "Export\nid;note\n1;Called \"A\"\n2;Called \"B\"\n";
    assert_eq!(detect_delimiter(text), ';');
}

#[test]
fn detect_delimiter_keeps_comma_when_scattered_lines_hold_a_semicolon() {
    assert_eq!(detect_delimiter("Name\nTotal ; Total\nGas\nOslo ; Ann\n"), ',');
}

#[test]
fn detect_delimiter_keeps_comma_for_plain_one_column_file() {
    assert_eq!(detect_delimiter("Comment\nGood\nBad\n"), ',');
}

#[test]
fn test_decode_csv_bytes_shift_jis() {
    let shift_jis_data = vec![
        0x96u8, 0xbc, 0x91, 0x4f, 0x2c, 0x94, 0x4e, 0x97, 0xee, 0x2c, 0x8f, 0x5a, 0x8f, 0x8a,
    ];

    let decoded = decode_csv_bytes(&shift_jis_data);

    assert!(decoded.contains("名前"), "Should contain '名前' (Name)");
    assert!(decoded.contains("年齢"), "Should contain '年齢' (Age)");
    assert!(decoded.contains("住所"), "Should contain '住所' (Address)");

    assert!(
        !decoded.contains("□"),
        "Should not contain mojibake replacement characters"
    );
    assert!(
        !decoded.contains("\u{FFFD}"),
        "Should not contain Unicode replacement characters"
    );
}

#[test]
fn test_decode_csv_bytes_utf8() {
    let utf8_data = "名前,年齢,住所".as_bytes();
    let decoded = decode_csv_bytes(utf8_data);
    assert_eq!(decoded, "名前,年齢,住所");
}

#[test]
fn decode_csv_bytes_borrows_valid_utf8_and_strips_the_bom() {
    let plain = decode_csv_bytes(b"a,b\n1,2");
    assert!(matches!(plain, Cow::Borrowed("a,b\n1,2")));

    let with_bom = decode_csv_bytes(b"\xEF\xBB\xBFa,b");
    assert!(matches!(with_bom, Cow::Borrowed("a,b")));
}

#[test]
fn parse_csv_keeps_every_field_across_row_endings() {
    let rows = parse_csv("a,\"b,c\"\r\n\r\n1,\"say \"\"hi\"\"\",3\n4,5", ',');
    assert_eq!(
        rows,
        vec![
            vec!["a".to_string(), "b,c".to_string()],
            vec![String::new()],
            vec!["1".to_string(), "say \"hi\"".to_string(), "3".to_string()],
            vec!["4".to_string(), "5".to_string()],
        ]
    );
}

#[test]
fn test_detect_header_with_numeric_data() {
    let rows = vec![
        vec!["Name".to_string(), "Age".to_string(), "Score".to_string()],
        vec!["Alice".to_string(), "30".to_string(), "95.5".to_string()],
        vec!["Bob".to_string(), "25".to_string(), "88.0".to_string()],
    ];
    assert!(detect_header(&rows), "Should detect header when data rows have numbers");
}

#[test]
fn test_detect_header_all_text() {
    let rows = vec![
        vec!["Name".to_string(), "City".to_string()],
        vec!["Alice".to_string(), "NYC".to_string()],
        vec!["Bob".to_string(), "LA".to_string()],
    ];
    assert!(
        detect_header(&rows),
        "an all-text first row is the header by CSV convention, not a blank synthetic header (#1369)"
    );
}

#[test]
fn all_text_csv_renders_first_row_as_header_not_blank() {
    // Regression for xberg-io/xberg#1369: an all-text table must render its
    // first row as the header, not a synthetic blank header with the real
    // header pushed down into the data.
    let rows = vec![
        vec!["Name".to_string(), "City".to_string()],
        vec!["Alice".to_string(), "NYC".to_string()],
        vec!["Bob".to_string(), "LA".to_string()],
    ];
    let has_header = detect_header(&rows);
    let markdown = build_markdown_table(&rows, has_header);

    assert!(has_header);
    assert!(
        !markdown.contains("|  |  |"),
        "must not emit a blank synthetic header row"
    );
    assert!(markdown.starts_with("| Name | City |\n| --- | --- |\n"));
    assert!(markdown.contains("| Alice | NYC |"));
}

#[test]
fn a_headerless_csv_table_reports_no_header_and_renders_like_its_markdown() {
    let config = ExtractionConfig::default();
    let headerless = extract_csv_document(b"1,2\n3,4\n", "text/csv", &config).unwrap();
    let table = &headerless.tables[0];
    assert!(!table.has_header);
    assert_eq!(table.columns, None);
    assert_eq!(
        crate::table_to_markdown(table),
        "|  |  |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |\n"
    );

    let headed = extract_csv_document(b"a,b\n1,2\n", "text/csv", &config).unwrap();
    let table = &headed.tables[0];
    assert!(table.has_header);
    assert_eq!(crate::table_to_markdown(table), "| a | b |\n| --- | --- |\n| 1 | 2 |\n");
}

#[test]
fn test_detect_header_numeric_first_row() {
    let rows = vec![
        vec!["1".to_string(), "2".to_string(), "3".to_string()],
        vec!["4".to_string(), "5".to_string(), "6".to_string()],
    ];
    assert!(
        !detect_header(&rows),
        "Should not detect header when first row has numbers"
    );
}

#[test]
fn nan_inf_are_not_numeric() {
    assert!(!is_csv_number("NaN"));
    assert!(!is_csv_number("inf"));
    assert!(!is_csv_number("-Infinity"));
    assert!(!is_csv_number("nan"));
    assert!(is_csv_number("42"));
    assert!(is_csv_number("-3.14"));
    assert!(is_csv_number("1e6"));
}

#[test]
fn header_row_of_nan_inf_labels_still_detected_as_header() {
    let rows = vec![
        vec!["NaN".to_string(), "inf".to_string(), "label".to_string()],
        vec!["1".to_string(), "2".to_string(), "x".to_string()],
    ];
    assert!(
        detect_header(&rows),
        "header of NaN/inf/label words must be treated as a header, not numeric data"
    );
}

#[test]
fn test_infer_column_types_basic() {
    let rows = vec![
        vec!["Name".to_string(), "Age".to_string(), "Date".to_string()],
        vec!["Alice".to_string(), "30".to_string(), "2024-01-15".to_string()],
        vec!["Bob".to_string(), "25".to_string(), "2024-02-20".to_string()],
    ];
    let types = infer_column_types(&rows, true);
    assert_eq!(types.len(), 3);
    assert_eq!(types[0], "text");
    assert_eq!(types[1], "numeric");
    assert_eq!(types[2], "date");
}

#[tokio::test]
async fn test_csv_extractor_header_detection_metadata() {
    let extractor = CsvExtractor::new();
    let config = ExtractionConfig::default();
    let csv_data = b"Name,Age,City\nAlice,30,NYC\nBob,25,LA\n";

    let result = extractor.extract_content(csv_data, "text/csv", &config).await.unwrap();

    if let Some(FormatMetadata::Csv(csv_meta)) = &result.metadata.format {
        assert!(csv_meta.has_header);
        assert!(csv_meta.column_types.is_some(), "Should have column_types metadata");
    } else {
        panic!("Expected FormatMetadata::Csv");
    }
}

#[tokio::test]
async fn test_csv_extractor_real_file() {
    let test_file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/csv/data_table.csv");
    if !test_file.exists() {
        return;
    }
    let content = std::fs::read(&test_file).expect("Failed to read test CSV");
    let extractor = CsvExtractor::new();
    let config = ExtractionConfig::default();
    let result = extractor.extract_content(&content, "text/csv", &config).await.unwrap();

    assert!(!result.tables.is_empty());
}

#[tokio::test]
async fn plain_comma_csv_parses_identically_with_no_csv_config_set() {
    // Regression guard: introducing `ExtractionConfig::csv` must not change
    // default behavior when it is left `None`. ~keep
    let extractor = CsvExtractor::new();
    let config = ExtractionConfig::default();
    assert!(config.csv.is_none());
    let csv_data = b"Name,Age,City\nAlice,30,NYC\nBob,25,LA\n";

    let result = extractor
        .extract_content(csv_data, "text/csv", &config)
        .await
        .expect("CSV extraction should succeed");

    assert_eq!(
        result.tables[0].cells,
        vec![
            vec!["Name".to_string(), "Age".to_string(), "City".to_string()],
            vec!["Alice".to_string(), "30".to_string(), "NYC".to_string()],
            vec!["Bob".to_string(), "25".to_string(), "LA".to_string()],
        ]
    );

    let plain = crate::rendering::render_plain(&result);
    assert_eq!(plain, "Name Age City\nAlice 30 NYC\nBob 25 LA");
}

#[tokio::test]
async fn configured_semicolon_delimiter_is_used_instead_of_auto_detection() {
    let extractor = CsvExtractor::new();
    let config = ExtractionConfig {
        csv: Some(crate::core::config::CsvConfig {
            delimiter: Some(";".to_string()),
            comment_prefixes: vec![],
        }),
        ..Default::default()
    };
    // A single-row, single-delimiter-occurrence sample defeats consistency-based
    // auto-detection (`detect_delimiter` needs >= 2 rows to score a candidate),
    // so this only parses correctly when the configured delimiter is honored. ~keep
    let csv_data = b"Name;Age;City\nAlice;30;NYC\n";

    let result = extractor
        .extract_content(csv_data, "text/csv", &config)
        .await
        .expect("CSV extraction with configured delimiter should succeed");

    assert_eq!(
        result.tables[0].cells,
        vec![
            vec!["Name".to_string(), "Age".to_string(), "City".to_string()],
            vec!["Alice".to_string(), "30".to_string(), "NYC".to_string()],
        ]
    );

    if let Some(FormatMetadata::Csv(csv_meta)) = &result.metadata.format {
        assert_eq!(csv_meta.delimiter.as_deref(), Some(";"));
    } else {
        panic!("Expected FormatMetadata::Csv");
    }
}

#[tokio::test]
async fn configured_comment_prefix_skips_matching_lines() {
    let extractor = CsvExtractor::new();
    let config = ExtractionConfig {
        csv: Some(crate::core::config::CsvConfig {
            delimiter: None,
            comment_prefixes: vec!["#".to_string()],
        }),
        ..Default::default()
    };
    let csv_data = b"# this is a comment\nName,Age,City\n# another comment\nAlice,30,NYC\nBob,25,LA\n";

    let result = extractor
        .extract_content(csv_data, "text/csv", &config)
        .await
        .expect("CSV extraction with comment prefix should succeed");

    assert_eq!(
        result.tables[0].cells,
        vec![
            vec!["Name".to_string(), "Age".to_string(), "City".to_string()],
            vec!["Alice".to_string(), "30".to_string(), "NYC".to_string()],
            vec!["Bob".to_string(), "25".to_string(), "LA".to_string()],
        ]
    );

    let plain = crate::rendering::render_plain(&result);
    assert_eq!(plain, "Name Age City\nAlice 30 NYC\nBob 25 LA");
    assert!(!plain.contains('#'));
}

#[test]
fn strip_comment_lines_is_a_no_op_when_no_prefixes_are_configured() {
    let text = "a,b\n#c,d\n";
    assert_eq!(strip_comment_lines(text, &[]), Cow::Borrowed(text));
}

#[test]
fn strip_comment_lines_drops_lines_whose_trimmed_start_matches_a_prefix() {
    let text = "# header comment\na,b,c\n  # indented comment\n1,2,3\n";
    let filtered = strip_comment_lines(text, &["#".to_string()]);
    assert_eq!(filtered, "a,b,c\n1,2,3\n");
}

/// A cell's `|` used to go into the table's Markdown as written, which added a column
/// boundary to its row. It is escaped as `\|`, as every other table renders it. ~keep
#[tokio::test]
async fn should_escape_a_pipe_in_the_table_markdown() {
    let extractor = CsvExtractor::new();
    let config = ExtractionConfig::default();
    let csv_data = b"Name,Note\nAlice,\"a | b\"\n";

    let result = extractor
        .extract_content(csv_data, "text/csv", &config)
        .await
        .expect("CSV extraction should succeed");

    assert_eq!(
        crate::table_to_markdown(&result.tables[0]),
        "| Name | Note |\n| --- | --- |\n| Alice | a \\| b |\n"
    );
    assert!(
        result.processing_warnings.is_empty(),
        "an escaped cell needs no warning, got {:?}",
        result.processing_warnings
    );
    assert_eq!(
        result.tables[0].cells,
        vec![
            vec!["Name".to_string(), "Note".to_string()],
            vec!["Alice".to_string(), "a | b".to_string()],
        ]
    );
}

/// A cell with an embedded newline (RFC 4180 permits one inside a quoted field) used to
/// split its row in the table's Markdown. The break is rendered as `<br>`, as every other
/// table renders it, so the row stays one line. ~keep
#[tokio::test]
async fn should_keep_a_cell_with_an_embedded_newline_on_one_table_row() {
    let extractor = CsvExtractor::new();
    let config = ExtractionConfig::default();
    let csv_data = b"Name,Note\nAlice,\"line one\nline two\"\n";

    let result = extractor
        .extract_content(csv_data, "text/csv", &config)
        .await
        .expect("CSV extraction should succeed");

    assert_eq!(
        crate::table_to_markdown(&result.tables[0]),
        "| Name | Note |\n| --- | --- |\n| Alice | line one<br>line two |\n"
    );
    assert!(result.processing_warnings.is_empty());
}

/// An ordinary CSV file with no pipes or embedded newlines in any cell must not warn.
#[tokio::test]
async fn plain_csv_with_no_pipes_or_newlines_produces_zero_warnings() {
    let extractor = CsvExtractor::new();
    let config = ExtractionConfig::default();
    let csv_data = b"Name,Age,City\nAlice,30,NYC\nBob,25,LA\n";

    let result = extractor
        .extract_content(csv_data, "text/csv", &config)
        .await
        .expect("CSV extraction should succeed");

    assert!(
        result.processing_warnings.is_empty(),
        "an ordinary CSV file must not warn, got {:?}",
        result.processing_warnings
    );
}

#[test]
fn should_reject_padded_csv_before_building_the_table_gh2296() {
    let config = ExtractionConfig {
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_table_cells: 8,
            ..Default::default()
        }),
        ..Default::default()
    };
    for csv in ["a,b,c\nx\ny\n", "x\ny\na,b,c\n"] {
        let mut budget = SecurityBudget::from_config(&config);
        let error = parse_budgeted_csv(csv.as_bytes(), "text/csv", &config, &mut budget).unwrap_err();
        assert!(error.to_string().contains("observed 9 cells"), "{error}");
    }
}

#[test]
fn should_accept_the_exact_rectangular_csv_budget_gh2296() {
    let config = ExtractionConfig {
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_table_cells: 9,
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut budget = SecurityBudget::from_config(&config);
    let (rows, delimiter) = parse_budgeted_csv(b"a,b,c\nx\ny\n", "text/csv", &config, &mut budget).unwrap();
    assert_eq!(delimiter, ',');
    assert_eq!(rows.into_rows(), [vec!["a", "b", "c"], vec!["x"], vec!["y"]]);
}

#[test]
fn should_stop_csv_parsing_at_the_first_rejected_row_gh2296() {
    let mut visited = Vec::new();
    let error = parse_csv_rows("a\nb\nc\n", ',', |rows, _| {
        visited.push(rows.last_row_cells().next().unwrap().to_string());
        if rows.row_count() == 2 {
            return Err(crate::XbergError::validation("stop before the third row".to_string()));
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(visited, ["a", "b"]);
    assert!(error.to_string().contains("stop before the third row"));
}

#[tokio::test]
async fn should_enforce_rectangular_cells_on_the_extractor_path_gh2296() {
    let extractor = CsvExtractor::new();
    let mut config = ExtractionConfig {
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_table_cells: 9,
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = b"a,b,c\nx\ny\n";
    let accepted = extractor.extract_content(input, "text/csv", &config).await.unwrap();
    assert_eq!(accepted.tables.len(), 1);
    assert_eq!(accepted.tables[0].cells.len(), 3);
    assert_eq!(accepted.tables[0].cells, [vec!["a", "b", "c"], vec!["x"], vec!["y"]]);
    let column_boundaries: Vec<_> = crate::table_to_markdown(&accepted.tables[0])
        .lines()
        .map(|line| line.matches('|').count())
        .collect();
    assert_eq!(column_boundaries, vec![4; 4]);
    config.security_limits.as_mut().unwrap().max_table_cells = 8;
    let error = extractor.extract_content(input, "text/csv", &config).await.unwrap_err();
    assert!(error.to_string().contains("observed 9 cells"), "{error}");
}

#[tokio::test]
async fn should_keep_the_table_and_its_element_text_for_a_large_input() {
    let mut input = String::from("id,name,score\n");
    let mut row = 0usize;
    while input.len() < 256 * 1024 + 1024 {
        row += 1;
        input.push_str(&format!("{row},name {row},{}.5\n", row % 97));
    }
    let config = ExtractionConfig::default();

    let extracted = CsvExtractor::new()
        .extract_content(input.as_bytes(), "text/csv", &config)
        .await
        .unwrap();
    let direct = extract_csv_document(input.as_bytes(), "text/csv", &config).unwrap();

    assert_eq!(extracted.tables[0].cells, direct.tables[0].cells);
    assert_eq!(
        crate::table_to_markdown(&extracted.tables[0]),
        crate::table_to_markdown(&direct.tables[0])
    );
    let table_text = &extracted.elements.last().unwrap().text;
    assert!(table_text.starts_with("id name score\n1 name 1 "), "{table_text}");
    assert!(table_text.ends_with('\n'));
}

const QUOTED_CSV: &[u8] = b"Name,Note,Qty\n\"Smith, J\",\"said \"\"hi\"\"\nthere\",3\r\nBob,,4\n";

#[tokio::test]
async fn quoted_csv_output_is_pinned() {
    let result = CsvExtractor::new()
        .extract_content(QUOTED_CSV, "text/csv", &ExtractionConfig::default())
        .await
        .unwrap();

    assert_eq!(
        result.tables[0].cells,
        vec![
            vec!["Name", "Note", "Qty"],
            vec!["Smith, J", "said \"hi\"\nthere", "3"],
            vec!["Bob", "", "4"],
        ]
    );
    assert_eq!(
        result.tables[0].columns,
        Some(vec!["Name".into(), "Note".into(), "Qty".into()])
    );
    assert_eq!(crate::rendering::render_markdown(&result), PINNED_QUOTED_MARKDOWN);
    assert_eq!(crate::rendering::render_plain(&result), PINNED_QUOTED_PLAIN);
}

#[cfg(async_native)]
#[tokio::test]
async fn csv_from_a_path_matches_the_in_memory_extraction() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("quoted.csv");
    std::fs::write(&path, QUOTED_CSV).unwrap();
    let config = ExtractionConfig::default();
    let extractor = CsvExtractor::new();

    let from_path = extractor.extract_path(&path, "text/csv", &config).await.unwrap();
    let from_bytes = extractor
        .extract_content(QUOTED_CSV, "text/csv", &config)
        .await
        .unwrap();

    assert_eq!(from_path.tables.len(), from_bytes.tables.len());
    assert_eq!(from_path.tables[0].cells, from_bytes.tables[0].cells);
    assert_eq!(
        crate::table_to_markdown(&from_path.tables[0]),
        crate::table_to_markdown(&from_bytes.tables[0])
    );
    assert_eq!(
        crate::rendering::render_markdown(&from_path),
        crate::rendering::render_markdown(&from_bytes)
    );
    assert_eq!(crate::rendering::render_markdown(&from_path), PINNED_QUOTED_MARKDOWN);
}

#[tokio::test]
async fn csv_over_the_cell_limit_fails_with_a_security_error() {
    let config = ExtractionConfig {
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_table_cells: 4,
            ..Default::default()
        }),
        ..ExtractionConfig::default()
    };
    let error = CsvExtractor::new()
        .extract_content(QUOTED_CSV, "text/csv", &config)
        .await
        .expect_err("nine cells exceed a four-cell limit");
    assert!(matches!(error, crate::XbergError::Security { .. }), "{error:?}");
}

const PINNED_QUOTED_MARKDOWN: &str =
    "| Name | Note | Qty |\n| --- | --- | --- |\n| Smith, J | said \"hi\" there | 3 |\n| Bob |  | 4 |\n";
const PINNED_QUOTED_PLAIN: &str = "Name Note Qty\nSmith, J said \"hi\"\nthere 3\nBob  4";

#[test]
fn flat_rows_index_ragged_blank_and_quoted_rows_without_shifting_fields() {
    let rows = parse_csv_flat("a,\"b\nc\",d\n\ne\nf,,", ',');
    assert_eq!(rows.row_count(), 4);
    assert_eq!((0..4).map(|row| rows.row_len(row)).collect::<Vec<_>>(), [3, 1, 1, 3]);
    assert_eq!(rows.cell(0, 1), Some("b\nc"));
    assert_eq!(rows.cell(1, 0), Some(""));
    assert_eq!(rows.cell(2, 1), None);
    assert_eq!(rows.cell(3, 2), Some(""));
    assert_eq!(rows.max_row_len(), 3);
    assert_eq!(
        rows.into_rows(),
        [vec!["a", "b\nc", "d"], vec![""], vec!["e"], vec!["f", "", ""]]
    );
}

#[test]
fn test_into_rows_drains_a_large_buffer_in_order() {
    let mut text = String::new();
    let mut expected = Vec::new();
    for row in 0..4000 {
        let cells = vec![format!("r{row}"), "x".repeat(40), String::new(), format!("é{row}")];
        text.push_str(&cells.join(","));
        text.push('\n');
        expected.push(cells);
    }
    assert!(text.len() > 2 * SHRINK_FLOOR);
    assert_eq!(parse_csv(&text, ','), expected);
}

#[test]
fn test_non_utf8_bom_is_stripped_once() {
    // UTF-16LE BOM followed by text is not UTF-8; the decoded text must not start with U+FEFF.
    let decoded = decode_csv_bytes(&[0xFF, 0xFE, b'a', 0, b',', 0, b'b', 0]);
    assert!(!decoded.starts_with('\u{FEFF}'), "{decoded:?}");
}

#[cfg(async_native)]
#[tokio::test]
async fn test_extract_shared_matches_extract_content() {
    let mut csv = String::from("id,name\n");
    for i in 0..30_000 {
        csv.push_str(&format!("{i},name {i}\n"));
    }
    let bytes = bytes::Bytes::from(csv.into_bytes());
    assert!(bytes.len() >= INLINE_PARSE_LIMIT);
    let extractor = CsvExtractor::new();
    let config = ExtractionConfig::default();
    let borrowed = extractor.extract_content(&bytes, "text/csv", &config).await.unwrap();
    let shared = extractor
        .extract_shared(bytes.clone(), "text/csv", &config)
        .await
        .unwrap();
    assert_eq!(borrowed.tables[0].cells, shared.tables[0].cells);
    assert_eq!(shared.tables[0].cells.len(), 30_001);
}
