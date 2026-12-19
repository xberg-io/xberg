use super::*;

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
fn a_hollerith_length_past_the_data_is_clamped() {
    let note = Entity {
        kind: 212,
        form: 0,
        label: "",
        parameters: "212,1,4,5.0,2.0,1,0.0,0.0,0,0,0.0,0.0,0.0,999999999Hshort;",
    };
    let content = build_records(&[note], &["x"], GLOBAL).join("\n");
    let summary = parse_iges(content.as_bytes(), &limits()).unwrap();
    assert_eq!(summary.texts.len(), 1);
    assert!(summary.texts[0].text.starts_with("short"), "{:?}", summary.texts);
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
fn every_truncation_of_an_iges_file_is_handled_without_panicking() {
    let full = sample_bytes("\n");
    for length in 0..full.len() {
        let _ = parse_iges(&full[..length], &limits());
    }
    let fixed = sample_bytes("");
    for length in 0..fixed.len() {
        let _ = parse_iges(&fixed[..length], &limits());
    }
}

#[test]
fn arbitrary_bytes_in_a_valid_frame_never_panic() {
    let head = record("start", 'S', 1);
    let tail = record("S0000001G0000001D0000000P0000000", 'T', 1);
    for seed in 0u32..200 {
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        let mut body = Vec::new();
        for _ in 0..400 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let byte = (state >> 24) as u8;
            body.push(if byte == b'\n' || byte == b'\r' { b' ' } else { byte });
        }
        let mut content = head.clone().into_bytes();
        content.push(b'\n');
        content.extend_from_slice(&body);
        content.push(b'\n');
        content.extend_from_slice(tail.as_bytes());
        let _ = parse_iges(&content, &limits());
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

    let summary = &doc.metadata.additional["iges_summary"];
    assert_eq!(summary["product"], "PART");
    assert_eq!(summary["entity_count"], 5);
    assert_eq!(summary["entity_types"]["212 General Note"], 2);
    assert_eq!(summary["text_entity_count"], 3);
    assert_eq!(doc.metadata.title.as_deref(), Some("PART"));
    assert_eq!(doc.metadata.authors, Some(vec!["Ada".to_string()]));
}

#[test]
fn the_extractor_declares_the_iges_mime_type() {
    let extractor = IgesExtractor::new();
    assert_eq!(extractor.supported_mime_types(), &[IGES_MIME_TYPE]);
    assert_eq!(extractor.name(), "iges-extractor");
}
