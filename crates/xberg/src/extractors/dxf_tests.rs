use super::binary::{BinaryValue, binary_value_kind};
use super::*;

const TAIL: &[u8] = b"0\nENDSEC\n0\nEOF\n";

fn limits() -> DxfLimits {
    DxfLimits::with_content_limit(10 * 1024 * 1024)
}

/// Builds `code`/`value` line pairs with the given line ending.
fn pairs(entries: &[(i32, &str)], newline: &str) -> Vec<u8> {
    let mut out = String::new();
    for (code, value) in entries {
        out.push_str(&format!("{code}{newline}{value}{newline}"));
    }
    out.into_bytes()
}

fn drawing_entries() -> Vec<(i32, &'static str)> {
    vec![
        (0, "SECTION"),
        (2, "HEADER"),
        (9, "$ACADVER"),
        (1, "AC1027"),
        (9, "$INSUNITS"),
        (70, "4"),
        (9, "$EXTMIN"),
        (10, "0.0"),
        (20, "0.0"),
        (30, "0.0"),
        (9, "$EXTMAX"),
        (10, "100.5"),
        (20, "50.25"),
        (30, "0.0"),
        (0, "ENDSEC"),
        (0, "SECTION"),
        (2, "TABLES"),
        (0, "TABLE"),
        (2, "LAYER"),
        (0, "LAYER"),
        (2, "Walls"),
        (0, "LAYER"),
        (2, "Dims"),
        (0, "LAYER"),
        (2, "Unused"),
        (0, "ENDTAB"),
        (0, "ENDSEC"),
        (0, "SECTION"),
        (2, "BLOCKS"),
        (0, "BLOCK"),
        (2, "TITLEBLOCK"),
        (0, "ATTDEF"),
        (8, "0"),
        (1, "Project"),
        (2, "PROJECT"),
        (0, "ENDBLK"),
        (0, "ENDSEC"),
        (0, "SECTION"),
        (2, "ENTITIES"),
        (0, "TEXT"),
        (8, "Walls"),
        (1, "Hello"),
        (0, "MTEXT"),
        (8, "Dims"),
        (3, "Part A, "),
        (1, "{\\fArial|b0;Bold}\\Psecond line"),
        (0, "INSERT"),
        (8, "Walls"),
        (66, "1"),
        (2, "TITLEBLOCK"),
        (0, "ATTRIB"),
        (8, "Walls"),
        (1, "Tower 7"),
        (2, "PROJECT"),
        (0, "SEQEND"),
        (8, "Walls"),
        (0, "DIMENSION"),
        (8, "Dims"),
        (1, "<>"),
        (0, "DIMENSION"),
        (8, "Dims"),
        (1, "12 m approx"),
        (0, "LINE"),
        (8, "Walls"),
        (0, "LINE"),
        (8, "Walls"),
        (0, "ENDSEC"),
        (0, "EOF"),
    ]
}

fn drawing(newline: &str) -> Vec<u8> {
    pairs(&drawing_entries(), newline)
}

fn text_entity(kind: &str, layer: &str, tag: Option<&str>, block: Option<&str>, text: &str) -> TextEntity {
    TextEntity {
        kind: kind.to_string(),
        layer: layer.to_string(),
        tag: tag.map(str::to_string),
        block: block.map(str::to_string),
        text: text.to_string(),
    }
}

fn expected_texts() -> Vec<TextEntity> {
    vec![
        text_entity("ATTDEF", "0", Some("PROJECT"), Some("TITLEBLOCK"), "Project"),
        text_entity("TEXT", "Walls", None, None, "Hello"),
        text_entity("MTEXT", "Dims", None, None, "Part A, Bold\nsecond line"),
        text_entity("ATTRIB", "Walls", Some("PROJECT"), Some("TITLEBLOCK"), "Tower 7"),
        text_entity("DIMENSION", "Dims", None, None, "12 m approx"),
    ]
}

fn counts(entries: &[(&str, usize)]) -> BTreeMap<String, usize> {
    entries.iter().map(|(name, count)| (name.to_string(), *count)).collect()
}

fn entities_only(entities: &[(i32, &str)]) -> Vec<u8> {
    let mut entries = vec![(0, "SECTION"), (2, "ENTITIES")];
    entries.extend_from_slice(entities);
    entries.extend_from_slice(&[(0, "ENDSEC"), (0, "EOF")]);
    pairs(&entries, "\n")
}

/// A drawing whose header declares `code_page` and whose single `TEXT` value is `raw`.
fn drawing_with_raw_text(version: &str, code_page: Option<&str>, raw: &[u8]) -> Vec<u8> {
    let mut header = vec![(0, "SECTION"), (2, "HEADER"), (9, "$ACADVER"), (1, version)];
    if let Some(code_page) = code_page {
        header.extend_from_slice(&[(9, "$DWGCODEPAGE"), (3, code_page)]);
    }
    header.extend_from_slice(&[(0, "ENDSEC"), (0, "SECTION"), (2, "ENTITIES"), (0, "TEXT")]);
    let mut content = pairs(&header, "\n");
    content.extend_from_slice(b"1\n");
    content.extend_from_slice(raw);
    content.push(b'\n');
    content.extend(pairs(&[(0, "ENDSEC"), (0, "EOF")], "\n"));
    content
}

fn without_tail(mut content: Vec<u8>) -> Vec<u8> {
    assert!(content.ends_with(TAIL));
    content.truncate(content.len() - TAIL.len());
    content
}

#[test]
fn reads_text_entities_layers_blocks_and_header_variables() {
    let summary = parse_dxf(&drawing("\n"), &limits()).unwrap();
    assert_eq!(summary.texts, expected_texts());
    assert_eq!(summary.text_total, 5);
    assert_eq!(summary.version.as_deref(), Some("AC1027"));
    assert_eq!(summary.units, Some(4));
    assert_eq!(summary.bounds, Some([0.0, 0.0, 100.5, 50.25]));
    assert_eq!(
        summary.entity_types,
        counts(&[
            ("ATTDEF", 1),
            ("ATTRIB", 1),
            ("DIMENSION", 2),
            ("INSERT", 1),
            ("LINE", 2),
            ("MTEXT", 1),
            ("TEXT", 1),
        ])
    );
    assert_eq!(
        summary.layers,
        counts(&[("0", 1), ("Dims", 3), ("Unused", 0), ("Walls", 5)])
    );
    assert_eq!(summary.inserts, counts(&[("TITLEBLOCK", 1)]));
    assert_eq!(summary.records_seen, 12);
    assert_eq!(summary.records_read, 12);
    assert_eq!(summary.warnings, Vec::<String>::new());
}

#[test]
fn line_endings_do_not_change_the_result() {
    let lf = parse_dxf(&drawing("\n"), &limits()).unwrap();
    for newline in ["\r\n", "\r"] {
        let other = parse_dxf(&drawing(newline), &limits()).unwrap();
        assert_eq!(other.texts, lf.texts, "{newline:?}");
        assert_eq!(other.entity_types, lf.entity_types, "{newline:?}");
        assert_eq!(other.layers, lf.layers, "{newline:?}");
        assert_eq!(other.bounds, lf.bounds, "{newline:?}");
    }
}

#[test]
fn a_utf8_bom_and_comment_pairs_before_the_first_section_are_accepted() {
    let mut content = UTF8_BOM.to_vec();
    content.extend(pairs(&[(999, "exported by a test")], "\n"));
    content.extend(drawing("\n"));
    let summary = parse_dxf(&content, &limits()).unwrap();
    assert_eq!(summary.texts, expected_texts());
}

#[test]
fn pre_2007_text_is_decoded_with_the_declared_code_page() {
    let content = drawing_with_raw_text("AC1015", Some("ANSI_1252"), &[b'C', b'a', b'f', 0xE9]);
    let summary = parse_dxf(&content, &limits()).unwrap();
    assert_eq!(summary.texts, vec![text_entity("TEXT", "0", None, None, "Caf\u{e9}")]);
    assert_eq!(summary.code_page.as_deref(), Some("ANSI_1252"));
}

#[test]
fn a_cyrillic_code_page_is_honoured() {
    let content = drawing_with_raw_text("AC1015", Some("ANSI_1251"), &[0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2]);
    let summary = parse_dxf(&content, &limits()).unwrap();
    assert_eq!(summary.texts[0].text, "\u{41F}\u{440}\u{438}\u{432}\u{435}\u{442}");
}

#[test]
fn utf8_text_and_unicode_escapes_are_read_from_2007_files() {
    let content = drawing_with_raw_text("AC1021", None, "Caf\u{e9} \\U+00E9 %%d90 %%c25".as_bytes());
    let summary = parse_dxf(&content, &limits()).unwrap();
    assert_eq!(summary.texts[0].text, "Caf\u{e9} \u{e9} \u{b0}90 \u{2300}25");
}

#[test]
fn mtext_codes_are_removed_and_escapes_kept() {
    assert_eq!(clean_text("{\\fArial|b0;Bold} text\\Pnext"), "Bold text\nnext");
    assert_eq!(clean_text("a\\~b \\\\ \\{x\\}"), "a b \\ {x}");
    assert_eq!(clean_text("\\H2.5;big\\Lunder\\l"), "bigunder");
    assert_eq!(clean_text("\\S1/2;"), "1/2");
    assert_eq!(clean_text("\\S1^ 2;"), "1/ 2");
    assert_eq!(clean_text("trailing \\"), "trailing ");
    assert_eq!(clean_text("\\fUnterminated"), "");
}

#[test]
fn a_truncated_file_keeps_the_entities_before_the_cut() {
    let content = without_tail(entities_only(&[(0, "TEXT"), (8, "0"), (1, "Hello")]));
    let summary = parse_dxf(&content, &limits()).unwrap();
    assert_eq!(summary.texts, vec![text_entity("TEXT", "0", None, None, "Hello")]);
    assert!(
        summary.warnings.iter().any(|message| message.contains("EOF")),
        "{:?}",
        summary.warnings
    );
}

#[test]
fn a_dangling_group_code_warns_and_drops_the_unfinished_entity() {
    let mut content = without_tail(entities_only(&[(0, "TEXT"), (1, "Kept"), (0, "TEXT"), (1, "Dropped")]));
    content.extend_from_slice(b"8");
    let summary = parse_dxf(&content, &limits()).unwrap();
    assert_eq!(summary.texts, vec![text_entity("TEXT", "0", None, None, "Kept")]);
    assert!(
        summary.warnings.iter().any(|message| message.contains("no value")),
        "{:?}",
        summary.warnings
    );
}

#[test]
fn a_non_numeric_group_code_stops_the_read_with_a_warning() {
    let mut content = without_tail(entities_only(&[(0, "TEXT"), (1, "Kept"), (0, "TEXT"), (1, "Dropped")]));
    content.extend_from_slice(b"abc\nvalue\n1\nAfter\n");
    let summary = parse_dxf(&content, &limits()).unwrap();
    let listed: Vec<&str> = summary.texts.iter().map(|entity| entity.text.as_str()).collect();
    assert_eq!(listed, vec!["Kept"]);
    assert!(
        summary.warnings.iter().any(|message| message.contains("not a number")),
        "{:?}",
        summary.warnings
    );
}

#[test]
fn entities_past_the_cap_are_counted_but_not_read() {
    let mut entities = Vec::new();
    for _ in 0..10 {
        entities.extend_from_slice(&[(0, "LINE"), (8, "Walls")]);
    }
    let capped = DxfLimits {
        max_entities: 3,
        ..limits()
    };
    let summary = parse_dxf(&entities_only(&entities), &capped).unwrap();
    assert_eq!(summary.records_seen, 10);
    assert_eq!(summary.records_read, 3);
    assert_eq!(summary.entity_types, counts(&[("LINE", 3)]));
    assert!(
        summary
            .warnings
            .iter()
            .any(|message| message == "DXF holds 10 entity records; only the first 3 were read"),
        "{:?}",
        summary.warnings
    );

    let uncapped = parse_dxf(&entities_only(&entities), &limits()).unwrap();
    assert_eq!(uncapped.entity_types, counts(&[("LINE", 10)]));
    assert!(uncapped.warnings.is_empty(), "{:?}", uncapped.warnings);
}

#[test]
fn listed_text_is_capped_but_every_text_entity_is_counted() {
    let mut entities = Vec::new();
    for _ in 0..5 {
        entities.extend_from_slice(&[(0, "TEXT"), (1, "note")]);
    }
    let capped = DxfLimits {
        max_listed_texts: 2,
        ..limits()
    };
    let summary = parse_dxf(&entities_only(&entities), &capped).unwrap();
    assert_eq!(summary.texts.len(), 2);
    assert_eq!(summary.text_total, 5);
    assert!(
        summary
            .warnings
            .iter()
            .any(|message| message == "DXF holds 5 text entities; only the first 2 are listed"),
        "{:?}",
        summary.warnings
    );
}

#[test]
fn text_longer_than_the_limit_is_cut_on_a_character_boundary() {
    let long = "\u{e9}".repeat(10);
    let capped = DxfLimits {
        max_text_bytes: 5,
        ..limits()
    };
    let summary = parse_dxf(&entities_only(&[(0, "TEXT"), (1, &long)]), &capped).unwrap();
    assert_eq!(summary.texts[0].text, "\u{e9}\u{e9}");
    assert!(
        summary
            .warnings
            .iter()
            .any(|message| message.contains("cut at the text size limit")),
        "{:?}",
        summary.warnings
    );
}

#[test]
fn distinct_layers_past_the_cap_are_not_tracked() {
    let names: Vec<String> = (0..6).map(|index| format!("L{index}")).collect();
    let mut entities = Vec::new();
    for name in &names {
        entities.push((0, "LINE"));
        entities.push((8, name.as_str()));
    }
    let capped = DxfLimits {
        max_layers: 4,
        ..limits()
    };
    let summary = parse_dxf(&entities_only(&entities), &capped).unwrap();
    assert_eq!(summary.layers.len(), 4);
    assert_eq!(summary.entity_types, counts(&[("LINE", 6)]));
    assert!(
        summary
            .warnings
            .iter()
            .any(|message| message.starts_with("2 layer names")),
        "{:?}",
        summary.warnings
    );
}

#[test]
fn a_block_that_inserts_itself_terminates_and_is_not_expanded() {
    let content = pairs(
        &[
            (0, "SECTION"),
            (2, "BLOCKS"),
            (0, "BLOCK"),
            (2, "A"),
            (0, "INSERT"),
            (2, "A"),
            (0, "ENDBLK"),
            (0, "ENDSEC"),
            (0, "SECTION"),
            (2, "ENTITIES"),
            (0, "INSERT"),
            (2, "A"),
            (0, "ENDSEC"),
            (0, "EOF"),
        ],
        "\n",
    );
    let summary = parse_dxf(&content, &limits()).unwrap();
    assert_eq!(summary.inserts, counts(&[("A", 2)]));
    assert_eq!(summary.entity_types, counts(&[("INSERT", 2)]));
    assert!(summary.warnings.is_empty(), "{:?}", summary.warnings);
}

#[test]
fn input_that_is_not_ascii_dxf_is_rejected() {
    assert!(parse_dxf(b"hello world\n", &limits()).is_err());
    assert!(parse_dxf(b"", &limits()).is_err());
    let binary = parse_dxf(b"AutoCAD Binary DXF\r\n", &limits()).unwrap_err();
    assert!(binary.to_string().contains("sentinel"), "{binary}");
}

#[test]
fn input_above_the_content_limit_is_rejected() {
    let content = drawing("\n");
    let small = DxfLimits::with_content_limit(content.len() - 1);
    let error = parse_dxf(&content, &small).unwrap_err();
    assert!(error.to_string().contains("content limit"), "{error}");
    assert!(parse_dxf(&content, &DxfLimits::with_content_limit(content.len())).is_ok());
}

#[tokio::test]
async fn the_extractor_renders_text_tables_and_a_summary() {
    let doc = DxfExtractor::new()
        .extract_content(&drawing("\r\n"), DXF_MIME_TYPE, &ExtractionConfig::default())
        .await
        .unwrap();
    assert_eq!(doc.mime_type, DXF_MIME_TYPE);

    let texts: Vec<&str> = doc.elements.iter().map(|element| element.text.as_str()).collect();
    assert!(
        texts.contains(
            &"Version: AC1027 (AutoCAD 2013)\nUnits: millimeters\nExtents: X 0 to 100.5, Y 0 to 50.25\nLayers: 4\nEntities: 9\nText entities: 5"
        ),
        "{texts:?}"
    );
    let text_table = doc.tables.last().expect("text table");
    assert_eq!(text_table.cells[0], ["Type", "Layer", "Tag", "Block", "Text"]);
    assert_eq!(
        text_table.cells[3],
        ["MTEXT", "Dims", "", "", "Part A, Bold second line"]
    );
    assert_eq!(
        text_table.cells[4],
        ["ATTRIB", "Walls", "PROJECT", "TITLEBLOCK", "Tower 7"]
    );

    let summary = &doc.metadata.additional["dxf_summary"];
    assert_eq!(summary["version"], "AC1027");
    assert_eq!(summary["units"], 4);
    assert_eq!(summary["bounds"], serde_json::json!([0.0, 0.0, 100.5, 50.25]));
    assert_eq!(summary["entity_count"], 9);
    assert_eq!(summary["entity_types"]["DIMENSION"], 2);
    assert_eq!(summary["layers"]["Walls"], 5);
    assert_eq!(summary["block_references"]["TITLEBLOCK"], 1);
    assert_eq!(summary["text_entity_count"], 5);
    assert!(doc.processing_warnings.is_empty());
}

#[tokio::test]
async fn the_extractor_surfaces_parse_problems_as_processing_warnings() {
    let content = without_tail(entities_only(&[(0, "TEXT"), (1, "Kept")]));
    let doc = DxfExtractor::new()
        .extract_content(&content, DXF_MIME_TYPE, &ExtractionConfig::default())
        .await
        .unwrap();
    assert_eq!(doc.processing_warnings.len(), 1);
    assert_eq!(doc.processing_warnings[0].source, "dxf");
}

#[test]
fn the_extractor_declares_the_dxf_mime_type() {
    let extractor = DxfExtractor::new();
    assert_eq!(extractor.supported_mime_types(), &[DXF_MIME_TYPE]);
    assert_eq!(extractor.name(), "dxf-extractor");
}

const BINARY_SENTINEL: &[u8] = b"AutoCAD Binary DXF\r\n\x1a\x00";

/// Encodes `code`/`value` pairs as binary DXF; numeric values are written in the width the
/// group code implies, and R12 files use one-byte codes with a `0xFF` escape from 255.
fn binary_pairs(entries: &[(i32, &str)], wide: bool) -> Vec<u8> {
    let mut out = BINARY_SENTINEL.to_vec();
    for (code, value) in entries {
        if wide {
            out.extend_from_slice(&(*code as i16).to_le_bytes());
        } else if *code >= 255 {
            out.push(0xFF);
            out.extend_from_slice(&(*code as i16).to_le_bytes());
        } else {
            out.push(*code as u8);
        }
        match binary_value_kind(*code).expect("known code") {
            BinaryValue::Text => {
                out.extend_from_slice(value.as_bytes());
                out.push(0);
            }
            BinaryValue::Int16 => out.extend_from_slice(&value.parse::<i16>().unwrap().to_le_bytes()),
            BinaryValue::Int32 => out.extend_from_slice(&value.parse::<i32>().unwrap().to_le_bytes()),
            BinaryValue::Int64 => out.extend_from_slice(&value.parse::<i64>().unwrap().to_le_bytes()),
            BinaryValue::Double => out.extend_from_slice(&value.parse::<f64>().unwrap().to_le_bytes()),
            BinaryValue::Bool => out.push(value.parse().unwrap()),
            BinaryValue::Chunk => {
                let bytes: Vec<u8> = (0..value.len() / 2)
                    .map(|index| u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).unwrap())
                    .collect();
                out.push(bytes.len() as u8);
                out.extend_from_slice(&bytes);
            }
        }
    }
    out
}

#[test]
fn binary_dxf_yields_the_same_summary_as_ascii() {
    let ascii = parse_dxf(&drawing("\n"), &limits()).unwrap();
    for wide in [true, false] {
        let binary = parse_dxf(&binary_pairs(&drawing_entries(), wide), &limits()).unwrap();
        assert_eq!(binary.texts, expected_texts(), "wide={wide}");
        assert_eq!(binary.entity_types, ascii.entity_types, "wide={wide}");
        assert_eq!(binary.layers, ascii.layers, "wide={wide}");
        assert_eq!(binary.inserts, ascii.inserts, "wide={wide}");
        assert_eq!(binary.version.as_deref(), Some("AC1027"), "wide={wide}");
        assert_eq!(binary.units, Some(4), "wide={wide}");
        assert_eq!(binary.bounds, Some([0.0, 0.0, 100.5, 50.25]), "wide={wide}");
        assert_eq!(binary.warnings, Vec::<String>::new(), "wide={wide}");
    }
}

#[test]
fn binary_dxf_skips_chunks_and_wide_values_between_text_entities() {
    let content = binary_pairs(
        &[
            (0, "SECTION"),
            (2, "ENTITIES"),
            (0, "TEXT"),
            (5, "ABC"),
            (160, "123456789012"),
            (90, "70000"),
            (290, "1"),
            (310, "00ff10"),
            (1004, "0a0b0c"),
            (1071, "5"),
            (1, "After the chunk"),
            (0, "ENDSEC"),
            (0, "EOF"),
        ],
        true,
    );
    let summary = parse_dxf(&content, &limits()).unwrap();
    assert_eq!(
        summary.texts,
        vec![text_entity("TEXT", "0", None, None, "After the chunk")]
    );
    assert!(summary.warnings.is_empty(), "{:?}", summary.warnings);
}

#[test]
fn binary_dxf_decodes_a_pre_2007_code_page() {
    let mut content = binary_pairs(
        &[
            (0, "SECTION"),
            (2, "HEADER"),
            (9, "$ACADVER"),
            (1, "AC1015"),
            (9, "$DWGCODEPAGE"),
            (3, "ANSI_1252"),
        ],
        true,
    );
    content
        .extend_from_slice(&binary_pairs(&[(0, "ENDSEC"), (0, "SECTION"), (2, "ENTITIES"), (0, "TEXT")], true)[22..]);
    content.extend_from_slice(&[1, 0, b'C', b'a', b'f', 0xE9, 0]);
    content.extend_from_slice(&binary_pairs(&[(0, "ENDSEC"), (0, "EOF")], true)[22..]);
    let summary = parse_dxf(&content, &limits()).unwrap();
    assert_eq!(summary.texts, vec![text_entity("TEXT", "0", None, None, "Caf\u{e9}")]);
}

#[test]
fn every_truncation_of_a_binary_dxf_keeps_a_partial_result_without_panicking() {
    let full = binary_pairs(&drawing_entries(), true);
    for length in BINARY_DXF_PREAMBLE_BYTES..full.len() {
        let summary = parse_dxf(&full[..length], &limits()).unwrap();
        assert!(!summary.warnings.is_empty(), "length {length}");
    }
    let cut = parse_dxf(&full[..full.len() - 1], &limits()).unwrap();
    assert_eq!(
        cut.warnings,
        vec!["Binary DXF data ends inside a group code or its value".to_string()]
    );
}

#[test]
fn binary_dxf_stops_at_a_group_code_of_unknown_width() {
    let mut content = binary_pairs(&[(0, "SECTION"), (2, "ENTITIES"), (0, "TEXT"), (1, "Kept")], true);
    content.extend_from_slice(&900i16.to_le_bytes());
    content.extend_from_slice(&[1, 2, 3, 4]);
    let summary = parse_dxf(&content, &limits()).unwrap();
    assert_eq!(summary.texts, vec![text_entity("TEXT", "0", None, None, "Kept")]);
    assert_eq!(
        summary.warnings,
        vec!["Binary DXF holds group code 900, whose value size is unknown; reading stopped there".to_string()]
    );
}

#[test]
fn binary_dxf_counts_entities_past_the_cap() {
    let mut entries = vec![(0, "SECTION"), (2, "ENTITIES")];
    for _ in 0..5 {
        entries.extend_from_slice(&[(0, "LINE"), (8, "L")]);
    }
    entries.extend_from_slice(&[(0, "ENDSEC"), (0, "EOF")]);
    let mut capped = limits();
    capped.max_entities = 3;
    let summary = parse_dxf(&binary_pairs(&entries, true), &capped).unwrap();
    assert_eq!(summary.records_seen, 5);
    assert_eq!(summary.records_read, 3);
    assert_eq!(summary.entity_types, counts(&[("LINE", 3)]));
}

#[test]
fn arbitrary_bytes_after_the_binary_sentinel_never_panic() {
    for seed in 0u32..200 {
        let mut content = BINARY_SENTINEL.to_vec();
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        for _ in 0..64 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            content.push((state >> 24) as u8);
        }
        assert!(parse_dxf(&content, &limits()).is_ok(), "seed {seed}");
    }
}

#[test]
fn a_binary_dxf_with_an_incomplete_sentinel_is_rejected() {
    let mut content = b"AutoCAD Binary DXF".to_vec();
    content.extend_from_slice(&[b'x'; 40]);
    assert!(parse_dxf(&content, &limits()).is_err());
}

#[test]
fn binary_dxf_reads_extended_data_chunk_1004_by_its_length_byte() {
    let mut content = binary_pairs(&[(0, "SECTION"), (2, "ENTITIES"), (0, "TEXT")], true);
    content.extend_from_slice(&1004i16.to_le_bytes());
    content.extend_from_slice(&[3, 0x00, 0x41, 0x00]);
    content.extend_from_slice(&1i16.to_le_bytes());
    content.extend_from_slice(b"Kept\0");
    let summary = parse_dxf(&content, &limits()).unwrap();
    assert_eq!(summary.texts, vec![text_entity("TEXT", "0", None, None, "Kept")]);
}
