use super::*;
use crate::types::metadata::format_json;

fn limits() -> IgesLimits {
    IgesLimits::with_content_limit(10 * 1024 * 1024)
}

fn record(payload: &str, section: char, sequence: u32) -> String {
    format!("{payload:<72}{section}{sequence:>7}")
}

fn chunked(data: &str, width: usize) -> Vec<String> {
    data.as_bytes()
        .chunks(width)
        .map(|chunk| String::from_utf8(chunk.to_vec()).unwrap())
        .collect()
}

fn directory_pair(kind: u32, pointer: u32, lines: u32, form: u32, label: &str, sequence: u32) -> [String; 2] {
    let first = format!(
        "{kind:>8}{pointer:>8}{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}",
        0, 0, 0, 0, 0, 0, "00000000"
    );
    let second = format!(
        "{kind:>8}{:>8}{:>8}{lines:>8}{form:>8}{:>8}{:>8}{label:<8}{:>8}",
        0, 0, 0, 0, 0
    );
    [record(&first, 'D', sequence), record(&second, 'D', sequence + 1)]
}

const GLOBAL: &str = "1H,,1H;,4HPART,8Hpart.igs,5HTestC,3H1.0,32,38,6,308,15,4HPART,1.0,2,2HMM,1,0.5,13H20260101.1200,0.001,1000.0,3HAda,3HOrg,11,0,13H20250101.0900,;";

struct Entity {
    kind: u32,
    form: u32,
    label: &'static str,
    parameters: &'static str,
}

fn entities() -> Vec<Entity> {
    vec![
        Entity {
            kind: 110,
            form: 0,
            label: "",
            parameters: "110,0.0,0.0,0.0,1.0,1.0,0.0;",
        },
        Entity {
            kind: 212,
            form: 0,
            label: "",
            parameters: "212,1,11,5.0,2.0,1,0.0,0.0,0,0,0.0,0.0,0.0,11HHello world;",
        },
        Entity {
            kind: 212,
            form: 0,
            label: "NOTE2",
            parameters: "212,2,11,5.0,2.0,1,0.0,0.0,0,0,0.0,0.0,0.0,11HDim 3,5; ok,6,5.0,2.0,1,0.0,0.0,0,0,0.0,0.0,0.0,6Hsecond;",
        },
        Entity {
            kind: 406,
            form: 15,
            label: "WALL",
            parameters: "406,1,4HWall;",
        },
        Entity {
            kind: 312,
            form: 0,
            label: "",
            parameters: "312,1.0,1.0,1,0.0,0.0,0,0,0.0,0.0,0.0;",
        },
    ]
}

fn build_records(entities: &[Entity], start: &[&str], global: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (index, line) in start.iter().enumerate() {
        out.push(record(line, 'S', index as u32 + 1));
    }
    let global_records = chunked(global, 72);
    for (index, line) in global_records.iter().enumerate() {
        out.push(record(line, 'G', index as u32 + 1));
    }
    let mut directory = Vec::new();
    let mut parameter = Vec::new();
    let mut next_parameter = 1u32;
    for (index, entity) in entities.iter().enumerate() {
        let entry = index as u32 * 2 + 1;
        let lines = chunked(entity.parameters, 64);
        let pair = directory_pair(
            entity.kind,
            next_parameter,
            lines.len() as u32,
            entity.form,
            entity.label,
            entry,
        );
        directory.extend(pair);
        for line in lines {
            parameter.push(record(&format!("{line:<64}{entry:>8}"), 'P', next_parameter));
            next_parameter += 1;
        }
    }
    let terminate = format!(
        "S{:07}G{:07}D{:07}P{:07}",
        start.len(),
        global_records.len(),
        directory.len(),
        parameter.len()
    );
    out.extend(directory);
    out.extend(parameter);
    out.push(record(&terminate, 'T', 1));
    out
}

fn sample() -> Vec<String> {
    build_records(&entities(), &["Bracket drawing", "second line"], GLOBAL)
}

fn sample_bytes(newline: &str) -> Vec<u8> {
    let mut text = sample().join(newline);
    text.push_str(newline);
    text.into_bytes()
}

fn text_row(kind: &str, label: &str, text: &str) -> TextRow {
    TextRow {
        kind: kind.to_string(),
        label: label.to_string(),
        text: text.to_string(),
    }
}

#[test]
fn reads_the_header_entity_counts_and_note_text() {
    let summary = parse_iges(&sample_bytes("\n"), &limits()).unwrap();
    assert_eq!(summary.start, vec!["Bracket drawing", "second line"]);
    let global = &summary.global;
    assert_eq!(global.field(3), Some("PART"));
    assert_eq!(global.field(4), Some("part.igs"));
    assert_eq!(global.field(5), Some("TestC"));
    assert_eq!(global.field(14), Some("2"));
    assert_eq!(global.field(15), Some("MM"));
    assert_eq!(global.field(18), Some("20260101.1200"));
    assert_eq!(global.field(21), Some("Ada"));
    assert_eq!(global.field(22), Some("Org"));
    assert_eq!(global.field(25), Some("20250101.0900"));
    assert_eq!(global.field(26), None);
    assert_eq!(
        summary.entity_types,
        BTreeMap::from([(110, 1), (212, 2), (312, 1), (406, 1)])
    );
    assert_eq!(summary.entity_total, 5);
    assert_eq!(
        summary.texts,
        vec![
            text_row("General Note", "", "Hello world"),
            text_row("General Note", "NOTE2", "Dim 3,5; ok second"),
            text_row("Property Name", "WALL", "Wall"),
        ]
    );
    assert_eq!(summary.text_total, 3);
    assert_eq!(summary.warnings, Vec::<String>::new());
}

#[test]
fn line_endings_and_fixed_length_records_give_the_same_result() {
    let reference = parse_iges(&sample_bytes("\n"), &limits()).unwrap();
    for newline in ["\r\n", "\r", ""] {
        let other = parse_iges(&sample_bytes(newline), &limits()).unwrap();
        assert_eq!(other.texts, reference.texts, "{newline:?}");
        assert_eq!(other.entity_types, reference.entity_types, "{newline:?}");
        assert_eq!(other.global, reference.global, "{newline:?}");
        assert!(other.warnings.is_empty(), "{newline:?} {:?}", other.warnings);
    }
}

#[test]
fn a_custom_parameter_and_record_delimiter_is_honoured() {
    let global = "1H//1H#/4HPART/8Hpart.igs/5HTestC/3H1.0/32/38/6/308/15/4HPART/1.0/2/2HMM/1/0.5/13H20260101.1200/0.001/1000.0/3HAda/3HOrg/11/0/13H20250101.0900/#";
    let note = Entity {
        kind: 212,
        form: 0,
        label: "",
        parameters: "212/1/4/5.0/2.0/1/0.0/0.0/0/0/0.0/0.0/0.0/4HA,B;#",
    };
    let content = build_records(&[note], &["x"], global).join("\n");
    let summary = parse_iges(content.as_bytes(), &limits()).unwrap();
    assert_eq!(summary.global.field(3), Some("PART"));
    assert_eq!(summary.global.field(21), Some("Ada"));
    assert_eq!(summary.texts, vec![text_row("General Note", "", "A,B;")]);
}

#[test]
fn a_hollerith_length_past_the_data_ends_at_the_record_delimiter() {
    let note = Entity {
        kind: 212,
        form: 0,
        label: "",
        parameters: "212,1,4,5.0,2.0,1,0.0,0.0,0,0,0.0,0.0,0.0,999999999Hshort;",
    };
    let content = build_records(&[note], &["x"], GLOBAL).join("\n");
    let summary = parse_iges(content.as_bytes(), &limits()).unwrap();
    assert_eq!(summary.texts, vec![text_row("General Note", "", "short")]);
}

#[test]
fn units_come_from_the_flag_or_the_name_for_flag_three() {
    let summary = parse_iges(&sample_bytes("\n"), &limits()).unwrap();
    let entries = header_entries(&summary);
    assert!(entries.contains(&("Units".to_string(), "millimeters".to_string())));
    assert!(entries.contains(&("Entities".to_string(), "5".to_string())));

    let custom = GLOBAL.replace(",2,2HMM,", ",3,6HFURLOG,");
    let content = build_records(&entities(), &["x"], &custom).join("\n");
    let summary = parse_iges(content.as_bytes(), &limits()).unwrap();
    assert!(header_entries(&summary).contains(&("Units".to_string(), "FURLOG".to_string())));
}

#[test]
fn mismatched_terminate_counts_warn() {
    let mut records = sample();
    let terminate = records.pop().unwrap();
    records.push(terminate.replace("D0000010", "D0000012"));
    let summary = parse_iges(records.join("\n").as_bytes(), &limits()).unwrap();
    assert_eq!(
        summary.warnings,
        vec!["IGES Terminate record counts S2 G2 D12 P6 but the file holds S2 G2 D10 P6"]
    );
    assert_eq!(summary.texts.len(), 3);
}

#[test]
fn directory_entries_past_the_cap_are_counted_not_read() {
    let mut capped = limits();
    capped.max_entities = 2;
    let summary = parse_iges(&sample_bytes("\n"), &capped).unwrap();
    assert_eq!(summary.entity_total, 5);
    assert_eq!(summary.entities_read, 2);
    assert_eq!(summary.entity_types, BTreeMap::from([(110, 1), (212, 1)]));
    assert!(
        summary
            .warnings
            .contains(&"IGES holds 5 directory entries; only the first 2 were read".to_string()),
        "{:?}",
        summary.warnings
    );
}

#[test]
fn listed_text_and_text_size_are_capped() {
    let mut capped = limits();
    capped.max_listed_texts = 1;
    capped.max_text_bytes = 4;
    let summary = parse_iges(&sample_bytes("\n"), &capped).unwrap();
    assert_eq!(summary.texts, vec![text_row("General Note", "", "Hell")]);
    assert_eq!(summary.text_total, 3);
    assert_eq!(
        summary.warnings,
        vec!["IGES holds 3 text entities; only the first 1 are listed"]
    );

    let mut few = limits();
    few.max_text_candidates = 2;
    let summary = parse_iges(&sample_bytes("\n"), &few).unwrap();
    assert_eq!(summary.text_total, 2);
    assert!(
        summary
            .warnings
            .contains(&"IGES holds 3 text entities; only the first 2 were read".to_string()),
        "{:?}",
        summary.warnings
    );
}

#[test]
fn parameter_records_out_of_order_skip_the_text_with_a_warning() {
    let mut records = sample();
    let first_parameter = records.iter().position(|line| line.as_bytes()[72] == b'P').unwrap();
    records.swap(first_parameter, first_parameter + 1);
    let summary = parse_iges(records.join("\n").as_bytes(), &limits()).unwrap();
    assert!(summary.texts.is_empty());
    assert_eq!(
        summary.warnings,
        vec!["IGES parameter records are not in sequence order; note text was skipped"]
    );
}

#[test]
fn short_records_and_unknown_sections_are_skipped_with_warnings() {
    let mut records = sample();
    records.insert(3, "too short".to_string());
    records.insert(3, record("odd", 'Q', 1));
    let summary = parse_iges(records.join("\n").as_bytes(), &limits()).unwrap();
    assert_eq!(summary.texts.len(), 3);
    assert_eq!(
        summary.warnings,
        vec![
            "1 malformed IGES records were skipped",
            "1 IGES records name an unknown section and were skipped"
        ]
    );
}

#[test]
fn every_truncation_of_an_iges_file_keeps_a_partial_result_with_a_warning() {
    for newline in ["\n", ""] {
        let full = sample_bytes(newline);
        let terminate_letter = full.trim_ascii_end().len() - RECORD_BYTES + SECTION_COLUMN;
        for length in 0..full.len() {
            let result = parse_iges(&full[..length], &limits());
            if length <= SECTION_COLUMN {
                assert!(result.is_err(), "{newline:?} {length}");
                continue;
            }
            let summary = result.unwrap_or_else(|error| panic!("{newline:?} {length}: {error}"));
            if length <= terminate_letter {
                assert!(!summary.warnings.is_empty(), "{newline:?} {length}");
            }
        }
    }
}

#[test]
fn a_non_ascii_byte_in_the_start_section_is_a_warning_not_an_error() {
    let mut records = sample();
    records[0] = record("Bracket \u{1}", 'S', 1);
    let mut content = records.join("\n").into_bytes();
    let at = content.iter().position(|byte| *byte == 0x01).unwrap();
    content[at] = 0xE9;
    let summary = parse_iges(&content, &limits()).unwrap();
    assert_eq!(summary.texts.len(), 3);
    assert!(
        summary.warnings.iter().any(|warning| warning.contains("non-ASCII")),
        "{:?}",
        summary.warnings
    );
}

#[test]
fn a_missing_terminate_record_and_nul_padding_are_warnings() {
    let mut records = sample();
    records.pop();
    let summary = parse_iges(records.join("\n").as_bytes(), &limits()).unwrap();
    assert!(summary.warnings.iter().any(|warning| warning.contains("no Terminate")));

    let mut padded = sample_bytes("");
    padded.extend_from_slice(&[0; 16]);
    let summary = parse_iges(&padded, &limits()).unwrap();
    assert_eq!(summary.entity_total, 5);
    assert!(
        summary.warnings.iter().any(|warning| warning.contains("whole number")),
        "{:?}",
        summary.warnings
    );
}

#[test]
fn a_fixed_layout_file_with_a_trailing_newline_is_read_as_fixed_layout() {
    let mut bytes = sample_bytes("");
    bytes.push(b'\n');
    let summary = parse_iges(&bytes, &limits()).unwrap();
    assert_eq!(summary.entity_total, 5);
    assert!(summary.warnings.is_empty(), "{:?}", summary.warnings);
}

#[test]
fn a_long_first_record_is_read_with_a_warning() {
    let mut records = sample();
    records[0].push_str("trailing junk");
    let summary = parse_iges(records.join("\n").as_bytes(), &limits()).unwrap();
    assert_eq!(summary.entity_total, 5);
    assert!(
        summary.warnings.iter().any(|warning| warning.contains("longer than")),
        "{:?}",
        summary.warnings
    );
}

#[test]
fn arbitrary_bytes_in_a_valid_frame_never_panic() {
    let sections = *b"SGDP";
    for seed in 0u32..300 {
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        let mut next = move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        let mut content = Vec::new();
        let mut counts = [0u32; 4];
        for index in 0..60 {
            let section = if index == 0 { 0 } else { usize::from(next() % 4) };
            counts[section] += 1;
            for _ in 0..PAYLOAD_BYTES {
                let byte = next();
                content.push(if byte == b'\n' || byte == b'\r' { b' ' } else { byte });
            }
            content.extend_from_slice(format!("{}{:>7}", sections[section] as char, counts[section]).as_bytes());
            content.push(b'\n');
        }
        let terminate = format!("S{:07}G{:07}D{:07}P{:07}", counts[0], counts[1], counts[2], counts[3]);
        content.extend_from_slice(record(&terminate, 'T', 1).as_bytes());
        assert!(parse_iges(&content, &limits()).is_ok(), "seed {seed}");
    }
}

#[test]
fn input_that_is_not_iges_or_is_too_large_is_rejected() {
    assert!(parse_iges(b"hello world\n", &limits()).is_err());
    assert!(parse_iges(b"", &limits()).is_err());
    let content = sample_bytes("\n");
    let small = IgesLimits::with_content_limit(content.len() - 1);
    let error = parse_iges(&content, &small).unwrap_err();
    assert!(error.to_string().contains("content limit"), "{error}");
}

#[tokio::test]
async fn the_extractor_renders_the_summary_tables_and_metadata() {
    let doc = IgesExtractor::new()
        .extract_content(&sample_bytes("\r\n"), IGES_MIME_TYPE, &ExtractionConfig::default())
        .await
        .unwrap();
    assert_eq!(doc.mime_type, IGES_MIME_TYPE);
    assert!(doc.processing_warnings.is_empty());

    let texts: Vec<&str> = doc.elements.iter().map(|element| element.text.as_str()).collect();
    assert!(texts.contains(&"Bracket drawing\nsecond line"), "{texts:?}");
    assert!(
        texts.contains(&"Product: PART\nFile name: part.igs\nSystem: TestC\nPreprocessor: 1.0\nReceiver product: PART\nModel scale: 1.0\nUnits: millimeters\nAuthor: Ada\nOrganization: Org\nSpecification version: 11\nDrafting standard: 0\nCreated: 20260101.1200\nModel date: 20250101.0900\nEntities: 5\nText entities: 3"),
        "{texts:?}"
    );
    assert_eq!(doc.tables[0].cells[0], ["Type", "Name", "Count"]);
    assert_eq!(doc.tables[0].cells[1], ["110", "Line", "1"]);
    assert_eq!(doc.tables[0].cells[4], ["406", "Property", "1"]);
    assert_eq!(doc.tables[1].cells[2], ["General Note", "NOTE2", "Dim 3,5; ok second"]);

    let summary = &format_json(&doc.metadata);
    assert_eq!(summary["format_type"], "iges");
    assert_eq!(summary["product"], "PART");
    assert_eq!(summary["entity_count"], 5);
    assert_eq!(summary["entity_types"]["212 General Note"], 2);
    assert_eq!(summary["text_entity_count"], 3);
    assert_eq!(summary["units_name"], "millimeters");
    assert_eq!(doc.metadata.created_at.as_deref(), Some("2025-01-01T09:00:00Z"));
    assert_eq!(doc.metadata.title.as_deref(), Some("PART"));
    assert_eq!(doc.metadata.authors, Some(vec!["Ada".to_string()]));
}

#[test]
fn the_extractor_declares_the_iges_mime_type() {
    let extractor = IgesExtractor::new();
    assert_eq!(extractor.supported_mime_types(), &[IGES_MIME_TYPE]);
    assert_eq!(extractor.name(), "iges-extractor");
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn roomy() -> IgesLimits {
    IgesLimits {
        max_text_bytes: 1 << 20,
        ..limits()
    }
}

fn directory_indexes(records: &[String]) -> Vec<usize> {
    records
        .iter()
        .enumerate()
        .filter(|(_, record)| record.as_bytes()[SECTION_COLUMN] == b'D')
        .map(|(index, _)| index)
        .collect()
}

#[test]
fn entity_types_past_the_cap_share_one_warning() {
    let many: Vec<Entity> = (1..=MAX_ENTITY_TYPES as u32 + 1)
        .map(|kind| Entity {
            kind,
            form: 0,
            label: "",
            parameters: "1,0;",
        })
        .collect();
    let content = build_records(&many, &["x"], GLOBAL).join("\n");
    let summary = parse_iges(content.as_bytes(), &limits()).unwrap();
    assert_eq!(summary.entity_types.len(), MAX_ENTITY_TYPES);
    assert_eq!(summary.other_types, 1);
    assert_eq!(summary.entity_total, MAX_ENTITY_TYPES + 1);
    assert_eq!(
        summary.warnings,
        vec![format!(
            "1 entities of further types are not tabulated after {MAX_ENTITY_TYPES} types"
        )]
    );
}

#[test]
fn start_and_global_sections_are_capped_by_bytes() {
    let start = vec!["x"; 1000];
    let global = format!("{GLOBAL}{}", " ".repeat(66_000));
    let content = build_records(&[], &start, &global).join("\n");
    let summary = parse_iges(content.as_bytes(), &limits()).unwrap();
    assert_eq!(summary.start.len(), MAX_SECTION_BYTES.div_ceil(PAYLOAD_BYTES));
    assert_eq!(summary.global.field(3), Some("PART"));
    assert_eq!(
        summary.warnings,
        vec![format!(
            "IGES start or global section exceeds {MAX_SECTION_BYTES} bytes; the rest was skipped"
        )]
    );
}

#[test]
fn parameter_records_past_the_cap_are_counted_not_read() {
    let mut capped = limits();
    capped.max_parameter_records = 2;
    let summary = parse_iges(&sample_bytes("\n"), &capped).unwrap();
    assert_eq!(summary.texts, vec![text_row("General Note", "", "Hello world")]);
    assert_eq!(
        summary.warnings,
        vec!["4 parameter records were not read after the limit of 2"]
    );
}

#[test]
fn a_note_reads_at_most_the_per_entity_line_cap() {
    let header = "212,1,5000,5.0,2.0,1,0.0,0.0,0,0,0.0,0.0,0.0,5000H";
    let note = Entity {
        kind: 212,
        form: 0,
        label: "",
        parameters: leak(format!("{header}{};", "a".repeat(5000))),
    };
    let content = build_records(&[note], &["x"], GLOBAL).join("\n");
    let summary = parse_iges(content.as_bytes(), &roomy()).unwrap();
    assert_eq!(summary.texts.len(), 1);
    assert_eq!(
        summary.texts[0].text,
        "a".repeat(MAX_PARAMETER_LINES_PER_ENTITY * PARAMETER_DATA_BYTES - header.len())
    );
}

#[test]
fn a_note_reads_at_most_the_strings_per_note_cap() {
    let mut parameters = String::from("212,70");
    for index in 0..70u8 {
        parameters.push_str(&format!(
            ",1,5.0,2.0,1,0.0,0.0,0,0,0.0,0.0,0.0,1H{}",
            char::from(b'a' + index % 26)
        ));
    }
    parameters.push(';');
    let note = Entity {
        kind: 212,
        form: 0,
        label: "",
        parameters: leak(parameters),
    };
    let content = build_records(&[note], &["x"], GLOBAL).join("\n");
    let summary = parse_iges(content.as_bytes(), &roomy()).unwrap();
    let expected: Vec<String> = (0..MAX_STRINGS_PER_NOTE as u8)
        .map(|index| char::from(b'a' + index % 26).to_string())
        .collect();
    assert_eq!(summary.texts, vec![text_row("General Note", "", &expected.join(" "))]);
}

#[test]
fn a_global_field_is_capped_and_cut_on_a_character_boundary() {
    let global = format!("1H,,1H;,300H{},8Hpart.igs;", "x".repeat(300));
    let content = build_records(&[], &["x"], &global).join("\n");
    let summary = parse_iges(content.as_bytes(), &limits()).unwrap();
    assert_eq!(summary.global.field(3).map(str::len), Some(MAX_FIELD_TEXT_BYTES));
    assert_eq!(summary.global.field(4), Some("part.igs"));

    let mut bytes = b"a".to_vec();
    bytes.extend("\u{e9}".repeat(128).as_bytes());
    assert_eq!(bytes.len(), MAX_FIELD_TEXT_BYTES + 1);
    let field = decode_field(&bytes);
    assert_eq!(field.len(), MAX_FIELD_TEXT_BYTES - 1);
    assert!(field.ends_with('\u{e9}'));
}

#[test]
fn truncate_at_boundary_never_splits_a_multibyte_character() {
    let mut text = "\u{e9}\u{e9}".to_string();
    assert!(truncate_at_boundary(&mut text, 3));
    assert_eq!(text, "\u{e9}");
    assert!(!truncate_at_boundary(&mut text, 2));
    assert!(truncate_at_boundary(&mut text, 1));
    assert_eq!(text, "");
}

#[test]
fn an_unknown_entity_kind_is_named_by_its_number() {
    let summary = IgesSummary {
        entity_types: BTreeMap::from([(999, 1), (110, 2)]),
        ..Default::default()
    };
    assert_eq!(
        entity_type_rows(&summary),
        vec![
            vec!["Type", "Name", "Count"],
            vec!["110", "Line", "2"],
            vec!["999", "Entity 999", "1"],
        ]
    );
    let document = build_document(&summary);
    assert_eq!(format_json(&document.metadata)["entity_types"]["999"], 1);
    assert_eq!(format_json(&document.metadata)["entity_types"]["110 Line"], 2);
}

#[test]
fn every_units_flag_resolves_to_its_name_in_the_header_and_the_summary() {
    let flags = [
        (1, "inches"),
        (2, "millimeters"),
        (4, "feet"),
        (5, "miles"),
        (6, "meters"),
        (7, "kilometers"),
        (8, "mils"),
        (9, "microns"),
        (10, "centimeters"),
        (11, "microinches"),
    ];
    for (flag, name) in flags {
        assert_eq!(units_name(flag), Some(name));
        let global = GLOBAL.replace(",2,2HMM,", &format!(",{flag},2HXX,"));
        let content = build_records(&entities(), &["x"], &global).join("\n");
        let summary = parse_iges(content.as_bytes(), &limits()).unwrap();
        assert!(
            header_entries(&summary).contains(&("Units".to_string(), name.to_string())),
            "{flag}"
        );
        let document = build_document(&summary);
        assert_eq!(format_json(&document.metadata)["units_name"], name, "{flag}");
    }
    for flag in [0, 3, 12] {
        assert_eq!(units_name(flag), None);
    }
    let custom = GLOBAL.replace(",2,2HMM,", ",3,6HFURLOG,");
    let content = build_records(&entities(), &["x"], &custom).join("\n");
    let summary = parse_iges(content.as_bytes(), &limits()).unwrap();
    assert_eq!(format_json(&build_document(&summary).metadata)["units_name"], "FURLOG");
}

#[test]
fn a_global_section_that_omits_the_delimiter_fields_uses_the_defaults() {
    let content = build_records(&entities(), &["x"], ",,4HPART,8Hpart.igs,5HTestC;").join("\n");
    let summary = parse_iges(content.as_bytes(), &limits()).unwrap();
    assert_eq!(summary.global.field(3), Some("PART"));
    assert_eq!(summary.global.field(4), Some("part.igs"));
    assert_eq!(summary.global.field(5), Some("TestC"));
    assert_eq!(summary.texts.len(), 3);
}

#[test]
fn a_text_pointer_that_no_parameter_record_holds_drops_that_text() {
    let mut records = sample();
    let first_note = directory_indexes(&records)[2];
    records[first_note] = records[first_note].replacen("       2", "    9999", 1);
    let summary = parse_iges(records.join("\n").as_bytes(), &limits()).unwrap();
    assert_eq!(
        summary.texts,
        vec![
            text_row("General Note", "NOTE2", "Dim 3,5; ok second"),
            text_row("Property Name", "WALL", "Wall"),
        ]
    );
    assert_eq!(summary.entity_total, 5);
}

#[test]
fn a_missing_directory_record_does_not_shift_the_pairing_of_later_entries() {
    let mut records = sample();
    let dropped = directory_indexes(&records)[2];
    records.remove(dropped);
    let summary = parse_iges(records.join("\n").as_bytes(), &limits()).unwrap();
    assert_eq!(summary.entity_total, 4);
    assert_eq!(
        summary.entity_types,
        BTreeMap::from([(110, 1), (212, 1), (312, 1), (406, 1)])
    );
    assert_eq!(
        summary.texts,
        vec![
            text_row("General Note", "NOTE2", "Dim 3,5; ok second"),
            text_row("Property Name", "WALL", "Wall"),
        ]
    );
    assert!(
        summary
            .warnings
            .contains(&"1 malformed IGES records were skipped".to_string()),
        "{:?}",
        summary.warnings
    );
}

#[test]
fn a_directory_pair_whose_second_record_names_another_entity_type_is_skipped() {
    let mut records = sample();
    let second = directory_indexes(&records)[3];
    records[second] = records[second].replacen("     212", "     213", 1);
    let summary = parse_iges(records.join("\n").as_bytes(), &limits()).unwrap();
    assert_eq!(summary.entity_total, 4);
    assert_eq!(summary.entity_types.get(&213), None);
    assert_eq!(summary.texts.len(), 2);
    assert_eq!(summary.warnings, vec!["1 malformed IGES records were skipped"]);
}

#[test]
fn a_trailing_dos_end_of_file_byte_is_not_a_malformed_record() {
    let reference = parse_iges(&sample_bytes("\n"), &limits()).unwrap();
    for (newline, tail) in [
        ("\n", &b"\x1a"[..]),
        ("\r\n", b"\x1a"),
        ("", b"\x1a"),
        ("\n", b"\x1a\r\n"),
    ] {
        let mut bytes = sample_bytes(newline);
        bytes.extend_from_slice(tail);
        let summary = parse_iges(&bytes, &limits()).unwrap();
        assert_eq!(summary.warnings, Vec::<String>::new(), "{newline:?} {tail:?}");
        assert_eq!(summary.texts, reference.texts, "{newline:?} {tail:?}");
        assert_eq!(summary.entity_total, 5, "{newline:?} {tail:?}");
    }
}

#[test]
fn iges_dates_become_iso_dates() {
    assert_eq!(iges_date("20250101.0900").as_deref(), Some("2025-01-01T09:00:00"));
    assert_eq!(iges_date("250101.090507").as_deref(), Some("2025-01-01T09:05:07"));
    assert_eq!(iges_date("851231.2359").as_deref(), Some("1985-12-31T23:59:00"));
    assert_eq!(iges_date("250101").as_deref(), Some("2025-01-01"));
    assert_eq!(iges_date("20240229").as_deref(), Some("2024-02-29"));
    assert_eq!(iges_date("20000229").as_deref(), Some("2000-02-29"));
    assert_eq!(iges_date("20250430").as_deref(), Some("2025-04-30"));
    assert_eq!(iges_date("20250101.").as_deref(), Some("2025-01-01"));
    for invalid in [
        "",
        "garbage",
        "20251301.0900",
        "20250132",
        "20250231.0900",
        "20250431",
        "250229",
        "21000229",
        "20250101.2500",
        "20250101.09",
        "2025010.0900",
    ] {
        assert_eq!(iges_date(invalid), None, "{invalid:?}");
    }
}

#[test]
fn a_global_date_that_is_not_a_date_leaves_the_created_date_empty() {
    let global = GLOBAL
        .replace("13H20250101.0900", "13Hnot a date...")
        .replace("13H20260101.1200", "13Hnot a date...");
    let content = build_records(&entities(), &["x"], &global).join("\n");
    let summary = parse_iges(content.as_bytes(), &limits()).unwrap();
    assert_eq!(summary.global.field(25), Some("not a date..."));
    let metadata = build_document(&summary).metadata;
    assert_eq!(metadata.created_at, None);
    assert_eq!(
        metadata.additional.get("source_date"),
        Some(&serde_json::json!("not a date..."))
    );
}

#[test]
fn global_dates_are_reported_as_rfc3339() {
    for (date, expected) in [
        ("13H20250101.0900", "2025-01-01T09:00:00Z"),
        ("13H250101.090507", "2025-01-01T09:05:07Z"),
    ] {
        let global = GLOBAL.replace("13H20250101.0900", date);
        let content = build_records(&entities(), &["x"], &global).join("\n");
        let summary = parse_iges(content.as_bytes(), &limits()).unwrap();
        assert_eq!(
            build_document(&summary).metadata.created_at.as_deref(),
            Some(expected),
            "{date}"
        );
    }
}

#[tokio::test]
async fn the_extractor_reports_processing_warnings_and_rejects_other_input() {
    let mut records = sample();
    let terminate = records.pop().unwrap();
    records.push(terminate.replace("D0000010", "D0000012"));
    let doc = IgesExtractor::new()
        .extract_content(
            records.join("\n").as_bytes(),
            IGES_MIME_TYPE,
            &ExtractionConfig::default(),
        )
        .await
        .unwrap();
    assert_eq!(doc.processing_warnings.len(), 1);
    assert_eq!(doc.processing_warnings[0].source, "iges");
    assert!(doc.processing_warnings[0].message.contains("Terminate record counts"));

    let error = IgesExtractor::new()
        .extract_content(b"hello world\n", IGES_MIME_TYPE, &ExtractionConfig::default())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Not an IGES file"), "{error}");
}

fn parse_modified(modify: impl FnOnce(&mut Vec<Entity>)) -> IgesSummary {
    let mut list = entities();
    modify(&mut list);
    let records = build_records(&list, &["Bracket drawing", "second line"], GLOBAL);
    parse_iges(records.join("\n").as_bytes(), &limits()).unwrap()
}

fn notes_only() -> Vec<TextRow> {
    vec![
        text_row("General Note", "", "Hello world"),
        text_row("General Note", "NOTE2", "Dim 3,5; ok second"),
    ]
}

#[test]
fn a_property_entity_is_read_as_text_only_in_the_name_form() {
    for form in [0, 1, 14, 16] {
        let summary = parse_modified(|list| list[3].form = form);
        assert_eq!(summary.texts, notes_only(), "form {form}");
        assert_eq!(summary.text_total, 2, "form {form}");
        assert_eq!(summary.entity_total, 5, "form {form}");
    }
    let summary = parse_modified(|_| {});
    assert_eq!(summary.text_total, 3);
}

#[test]
fn a_property_entity_with_a_blank_form_field_is_not_read_as_text() {
    let mut records = sample();
    let second = directory_indexes(&records)[7];
    records[second].replace_range(32..40, "        ");
    let summary = parse_iges(records.join("\n").as_bytes(), &limits()).unwrap();
    assert_eq!(summary.texts, notes_only());
    assert_eq!(summary.text_total, 2);
}

#[test]
fn name_form_15_on_another_entity_type_is_not_read_as_text() {
    let summary = parse_modified(|list| {
        list[0].form = 15;
        list[0].parameters = "110,1,1,2,3,4,5,6,7,8,9,10,11,5HWrong;";
        list[4].form = 15;
        list[4].parameters = "312,1,1,2,3,4,5,6,7,8,9,10,11,5HWrong;";
    });
    assert_eq!(
        summary.texts,
        vec![
            text_row("General Note", "", "Hello world"),
            text_row("General Note", "NOTE2", "Dim 3,5; ok second"),
            text_row("Property Name", "WALL", "Wall"),
        ]
    );
    assert_eq!(summary.text_total, 3);
}

#[test]
fn a_directory_record_whose_partner_is_missing_does_not_pair_with_the_next_odd_record() {
    let mut records = sample();
    let partner = directory_indexes(&records)[3];
    records.remove(partner);
    let summary = parse_iges(records.join("\n").as_bytes(), &limits()).unwrap();
    assert_eq!(summary.entity_total, 4);
    assert_eq!(
        summary.entity_types,
        BTreeMap::from([(110, 1), (212, 1), (312, 1), (406, 1)])
    );
    assert_eq!(
        summary.texts,
        vec![
            text_row("General Note", "NOTE2", "Dim 3,5; ok second"),
            text_row("Property Name", "WALL", "Wall"),
        ]
    );
    assert!(
        summary
            .warnings
            .contains(&"1 malformed IGES records were skipped".to_string()),
        "{:?}",
        summary.warnings
    );
}

#[test]
fn a_dropped_odd_record_followed_by_an_even_one_counts_both_as_malformed() {
    let mut records = sample();
    let indexes = directory_indexes(&records);
    records.remove(indexes[2]);
    records.remove(indexes[1]);
    let summary = parse_iges(records.join("\n").as_bytes(), &limits()).unwrap();
    assert_eq!(summary.entity_total, 3);
    assert_eq!(summary.entity_types, BTreeMap::from([(212, 1), (312, 1), (406, 1)]));
    assert_eq!(
        summary.texts,
        vec![
            text_row("General Note", "NOTE2", "Dim 3,5; ok second"),
            text_row("Property Name", "WALL", "Wall"),
        ]
    );
    assert!(
        summary
            .warnings
            .contains(&"2 malformed IGES records were skipped".to_string()),
        "{:?}",
        summary.warnings
    );
}
