use super::*;
use crate::types::metadata::format_json;

const IFC_SAMPLE: &str = "ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('house.ifc','2026-01-02T03:04:05',('Ada Lovelace'),('Acme'),'Preproc 1.0','CAD 2026','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
/* a comment between instances */
#1=IFCPROJECT('0YvctVUKr0kugbFTf53O9L',#2,'Demo House',$,$,$,$,(#3),#4);
#10=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#11=IFCBUILDING('1kTvXnbbzCWw8lcMd1dR4o',$,'Main Building','The main \\X2\\00E4\\X0\\ block',$,$,$,$,.ELEMENT.,$,$,$);
#12=IFCBUILDINGSTOREY('2FCjUwMIXAMwQ0xqxJwcHd',$,'Level 1',$,$,$,$,$,.ELEMENT.,0.);
#20=IFCWALL('3cUkl32yn9qRSPvBJVyWYp',$,'Wall A',$,$,$,$,'W-1',.NOTDEFINED.);
#21=IFCWALL('0LV8Pid0X3IA3jIdQ3_Kcl',$,'Wall B',$,$,$,$,$,$);
#30=IFCPROPERTYSINGLEVALUE('FireRating',$,IFCLABEL('2HR'),$);
#31=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.T.),$);
#32=IFCPROPERTYSINGLEVALUE('Width',$,IFCLENGTHMEASURE(200.5),$);
#33=IFCPROPERTYSET('3Nv2o8P7vC3eLQb5Oq0yWn',$,'Pset_WallCommon','Common',(#30,#31,#32));
#34=IFCRELDEFINESBYPROPERTIES('1x0b5zW0H9ZwZ1YJ2s2D0m',$,$,$,(#20,#21),#33);
ENDSEC;
END-ISO-10303-21;
";

const STEP_SAMPLE: &str = "ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('Assembly'),'2;1');
FILE_NAME('bracket.stp','2026-02-03T00:00:00',('Bob'),(''),'','Tool','');
FILE_SCHEMA(('AUTOMOTIVE_DESIGN { 1 0 10303 214 3 1 1 }'));
ENDSEC;
DATA;
#1=PRODUCT('P-1','Bracket','Mounting bracket',(#9));
#2=PRODUCT('P-2','Bolt $5','',(#9));
#3=PRODUCT_DEFINITION_FORMATION('1','',#1);
#4=PRODUCT_DEFINITION_FORMATION('1','',#2);
#5=PRODUCT_DEFINITION('d1','',#3,#8);
#6=PRODUCT_DEFINITION('d2','',#4,#8);
#7=NEXT_ASSEMBLY_USAGE_OCCURRENCE('n1','Bolt in bracket','',#5,#6,$);
ENDSEC;
END-ISO-10303-21;
";

fn limits() -> IfcLimits {
    IfcLimits::with_content_limit(10 * 1024 * 1024)
}

async fn extract(content: &[u8], mime_type: &str) -> Result<InternalDocument> {
    IfcExtractor::new()
        .extract_content(content, mime_type, &ExtractionConfig::default())
        .await
}

fn table_starting_with<'a>(doc: &'a InternalDocument, first_cell: &str) -> &'a [Vec<String>] {
    doc.tables
        .iter()
        .find(|table| table.cells.first().and_then(|row| row.first()).map(String::as_str) == Some(first_cell))
        .unwrap_or_else(|| panic!("no table starting with {first_cell:?}"))
        .cells
        .as_slice()
}

fn warning_messages(doc: &InternalDocument) -> Vec<String> {
    doc.processing_warnings
        .iter()
        .filter(|warning| warning.source == WARNING_SOURCE)
        .map(|warning| warning.message.to_string())
        .collect()
}

#[tokio::test]
async fn header_time_stamp_is_reported_as_rfc3339_or_kept_as_source_text() {
    let cases = [
        ("2026-01-02T03:04:05+01:00", Some("2026-01-02T03:04:05+01:00"), None),
        ("2026-01-02", Some("2026-01-02T00:00:00Z"), None),
        ("unknown", None, Some("unknown")),
    ];
    for (stamp, created_at, source_date) in cases {
        let content = IFC_SAMPLE.replace("2026-01-02T03:04:05", stamp);
        let doc = extract(content.as_bytes(), IFC_MIME_TYPE).await.unwrap();
        assert_eq!(doc.metadata.created_at.as_deref(), created_at, "{stamp}");
        assert_eq!(
            doc.metadata
                .additional
                .get("source_date")
                .and_then(serde_json::Value::as_str),
            source_date,
            "{stamp}"
        );
    }
}

#[tokio::test]
async fn ifc_header_names_units_and_property_sets_are_read() {
    let doc = extract(IFC_SAMPLE.as_bytes(), IFC_MIME_TYPE).await.unwrap();
    assert_eq!(doc.metadata.title.as_deref(), Some("Demo House"));
    assert_eq!(doc.metadata.authors, Some(vec!["Ada Lovelace".to_string()]));
    assert_eq!(doc.metadata.created_at.as_deref(), Some("2026-01-02T03:04:05Z"));

    let spatial = table_starting_with(&doc, "Type");
    assert_eq!(spatial[1], ["IFCPROJECT", "Demo House", ""]);
    assert_eq!(spatial[2], ["IFCBUILDING", "Main Building", "The main \u{e4} block"]);
    assert_eq!(spatial[3][..2], ["IFCBUILDINGSTOREY", "Level 1"]);

    let properties = table_starting_with(&doc, "Element");
    assert_eq!(properties.len(), 4);
    assert_eq!(
        properties[1],
        ["Wall A, Wall B", "Pset_WallCommon", "FireRating", "2HR"]
    );
    assert_eq!(properties[2][2..], ["IsExternal", "true"]);
    assert_eq!(properties[3][2..], ["Width", "200.5"]);

    let summary = &format_json(&doc.metadata);
    assert_eq!(summary["format_type"], "ifc");
    assert_eq!(summary["schemas"][0], "IFC4");
    assert_eq!(summary["units"][0], "LENGTHUNIT: MILLIMETRE");
    assert_eq!(summary["element_count"], 2);
    assert_eq!(summary["property_count"], 3);
    assert_eq!(summary["entity_types"]["IFCWALL"], 2);
    assert!(warning_messages(&doc).is_empty(), "{:?}", warning_messages(&doc));
}

#[tokio::test]
async fn step_products_and_assemblies_are_read() {
    let doc = extract(STEP_SAMPLE.as_bytes(), STEP_MIME_TYPE).await.unwrap();
    assert_eq!(doc.metadata.title.as_deref(), Some("bracket.stp"));
    let products = table_starting_with(&doc, "Id");
    assert_eq!(products[1], ["#1", "Bracket", "Mounting bracket"]);
    assert_eq!(products[2][..2], ["#2", "Bolt $5"]);
    let assemblies = table_starting_with(&doc, "Relation");
    assert_eq!(assemblies[1], ["Bolt in bracket", "Bracket", "Bolt $5"]);
    let summary = &format_json(&doc.metadata);
    assert_eq!(summary["format_type"], "step");
    assert_eq!(summary["product_count"], 2);
    assert_eq!(summary["assembly_count"], 1);
    assert!(warning_messages(&doc).is_empty(), "{:?}", warning_messages(&doc));
}

#[test]
fn string_escapes_are_decoded() {
    assert_eq!(decode_step_escapes(r"\X2\00E400F6\X0\x"), "\u{e4}\u{f6}x");
    assert_eq!(decode_step_escapes(r"\X\E4"), "\u{e4}");
    assert_eq!(decode_step_escapes(r"\S\d"), "\u{e4}");
    assert_eq!(decode_step_escapes(r"a\\b"), "a\\b");
    assert_eq!(decode_step_escapes(r"\X4\0001F600\X0\"), "\u{1F600}");
    assert_eq!(decode_step_escapes(r"\PB\abc"), "abc");
    assert_eq!(decode_step_escapes(r"\X2\00E4"), "\u{e4}");
    assert_eq!(decode_step_escapes(r"\X2\ZZZZ\X0\!"), "!");
    assert_eq!(decode_step_escapes("plain"), "plain");
    assert_eq!(decode_step_escapes("trailing \\"), "trailing \\");
}

#[test]
fn doubled_quotes_and_comments_are_lexed() {
    let mut lexer = Lexer::new(b"/* c */ 'it''s' /* d */ #12 .T. 1.5E-2 $ *", MAX_STRING_BYTES);
    assert_eq!(lexer.next(), Token::Str("it's".to_string()));
    assert_eq!(lexer.next(), Token::Ref(12));
    assert_eq!(lexer.next(), Token::Enum("T".to_string()));
    assert_eq!(lexer.next(), Token::Number("1.5E-2".to_string()));
    assert_eq!(lexer.next(), Token::Null);
    assert_eq!(lexer.next(), Token::Derived);
    assert_eq!(lexer.next(), Token::Eof);
}

#[test]
fn a_file_without_the_part_21_start_is_rejected() {
    assert!(parse_part21(b"", &limits()).is_err());
    assert!(parse_part21(b"HEADER;", &limits()).is_err());
    assert!(parse_part21(b"ISO-10303-21", &limits()).is_err());
    assert!(parse_part21(&[0xFF, 0xFE, 0x00], &limits()).is_err());
}

#[test]
fn input_above_the_content_limit_is_rejected() {
    let small = IfcLimits::with_content_limit(IFC_SAMPLE.len() - 1);
    assert!(parse_part21(IFC_SAMPLE.as_bytes(), &small).is_err());
    assert!(parse_part21(IFC_SAMPLE.as_bytes(), &IfcLimits::with_content_limit(IFC_SAMPLE.len())).is_ok());
}

#[test]
fn every_truncation_of_a_file_is_read_without_panicking() {
    for sample in [IFC_SAMPLE, STEP_SAMPLE] {
        let end_marker = sample.find("END-ISO-10303-21").unwrap();
        for end in 0..sample.len() {
            let result = parse_part21(&sample.as_bytes()[..end], &limits());
            if let (Ok(model), true) = (result, end < end_marker) {
                assert!(!model.ended, "a truncated file at {end} reports an end");
            }
        }
    }
}

#[test]
fn arbitrary_bytes_never_panic() {
    let mut seed = 0x2545_F491_4F6C_DD1D_u64;
    let alphabet = b"#=().,;'$*/ \n\\X2S0123456789ABCDEFIFCWALL.-+";
    for round in 0..200 {
        let mut content = b"ISO-10303-21;\nDATA;\n".to_vec();
        for _ in 0..(round * 5) {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            content.push(alphabet[(seed % alphabet.len() as u64) as usize]);
        }
        let _ = parse_part21(&content, &limits());
    }
}

#[tokio::test]
async fn a_truncated_file_keeps_what_was_read_with_a_warning() {
    let cut = IFC_SAMPLE.find("#30=").unwrap();
    let doc = extract(&IFC_SAMPLE.as_bytes()[..cut], IFC_MIME_TYPE).await.unwrap();
    assert!(table_starting_with(&doc, "Type").len() > 1);
    assert!(
        warning_messages(&doc)
            .iter()
            .any(|message| message.contains("END-ISO-10303-21"))
    );
}

#[test]
fn nesting_beyond_the_cap_skips_the_instance_and_reads_the_next() {
    let deep = format!("{}{}", "(".repeat(500), ")".repeat(500));
    let content = format!(
        "ISO-10303-21;\nDATA;\n#1=IFCX({deep});\n#2=IFCWALL('3cUkl32yn9qRSPvBJVyWYp',$,'Wall',$);\nENDSEC;\nEND-ISO-10303-21;\n"
    );
    let model = parse_part21(content.as_bytes(), &limits()).unwrap();
    assert_eq!(model.malformed, 1);
    assert_eq!(model.entity_total, 1);
    assert_eq!(model.elements[0].name, "Wall");
}

#[test]
fn nesting_up_to_the_cap_is_read_and_one_past_it_is_not() {
    let nested = |depth: usize| {
        format!(
            "ISO-10303-21;\nDATA;\n#1=A({}{});\nENDSEC;\n",
            "(".repeat(depth),
            ")".repeat(depth)
        )
    };
    assert_eq!(
        parse_part21(nested(MAX_NESTING - 1).as_bytes(), &limits())
            .unwrap()
            .malformed,
        0
    );
    assert_eq!(
        parse_part21(nested(MAX_NESTING + 1).as_bytes(), &limits())
            .unwrap()
            .malformed,
        1
    );
}

#[test]
fn an_oversized_string_is_cut_and_counted() {
    let content = format!(
        "ISO-10303-21;\nDATA;\n#1=IFCWALL('3cUkl32yn9qRSPvBJVyWYp',$,'{}',$);\nENDSEC;\nEND-ISO-10303-21;\n",
        "n".repeat(100_000)
    );
    let model = parse_part21(content.as_bytes(), &limits()).unwrap();
    assert_eq!(model.elements[0].name.len(), MAX_TEXT_BYTES);
    assert_eq!(model.cut_strings, 1);
    assert!(
        warnings_for(&model, &limits())
            .iter()
            .any(|message| message.contains("were cut"))
    );
}

#[test]
fn an_unterminated_string_ends_the_read_without_panicking() {
    let model = parse_part21(b"ISO-10303-21;\nDATA;\n#1=A('never closed);\n#2=B();\n", &limits()).unwrap();
    assert_eq!(model.entity_total, 0);
    assert!(!model.ended);
}

#[test]
fn instances_past_the_entity_cap_are_counted_but_not_read() {
    let mut content = String::from("ISO-10303-21;\nDATA;\n");
    for id in 1..=5 {
        content.push_str(&format!("#{id}=IFCWALL('3cUkl32yn9qRSPvBJVyWYp',$,'W{id}',$);\n"));
    }
    content.push_str("ENDSEC;\nEND-ISO-10303-21;\n");
    let capped = IfcLimits {
        max_entities: 2,
        ..limits()
    };
    let model = parse_part21(content.as_bytes(), &capped).unwrap();
    assert!(model.entity_cap_reached);
    assert_eq!(model.entity_total, 5);
    assert_eq!(model.elements.len(), 2);
    assert!(
        warnings_for(&model, &capped)
            .iter()
            .any(|message| message.contains("first 2"))
    );

    let uncapped = parse_part21(content.as_bytes(), &limits()).unwrap();
    assert!(!uncapped.entity_cap_reached);
    assert_eq!(uncapped.elements.len(), 5);
}

#[test]
fn an_instance_past_the_value_budget_is_skipped() {
    let values = vec!["1"; 50].join(",");
    let content = format!("ISO-10303-21;\nDATA;\n#1=A(({values}));\n#2=B(1);\nENDSEC;\nEND-ISO-10303-21;\n");
    let budget = IfcLimits {
        max_values_per_entity: 10,
        ..limits()
    };
    let model = parse_part21(content.as_bytes(), &budget).unwrap();
    assert_eq!(model.malformed, 1);
    assert_eq!(model.entity_total, 1);
}

#[test]
fn stored_names_are_capped_and_reported() {
    let mut content = String::from("ISO-10303-21;\nDATA;\n");
    for id in 1..=4 {
        content.push_str(&format!("#{id}=IFCWALL('3cUkl32yn9qRSPvBJVyWYp',$,'W{id}',$);\n"));
    }
    content.push_str("ENDSEC;\nEND-ISO-10303-21;\n");
    let capped = IfcLimits {
        max_stored_entities: 1,
        ..limits()
    };
    let model = parse_part21(content.as_bytes(), &capped).unwrap();
    assert_eq!(model.names.len(), 1);
    assert_eq!(model.store_overflow, 3);
    assert!(
        warnings_for(&model, &capped)
            .iter()
            .any(|message| message.contains("were dropped"))
    );
}

#[test]
fn malformed_instances_are_skipped_with_a_count() {
    let content = "ISO-10303-21;\nDATA;\n#1 IFCWALL();\n#2=(A() B());\n#3=IFCWALL('3cUkl32yn9qRSPvBJVyWYp',$,'Ok',$);\n#4=X(;\nENDSEC;\nEND-ISO-10303-21;\n";
    let model = parse_part21(content.as_bytes(), &limits()).unwrap();
    assert_eq!(model.malformed, 3);
    assert_eq!(model.elements.len(), 1);
    assert!(model.ended);
}

#[test]
fn a_truncated_instance_does_not_swallow_the_next_one() {
    for broken in ["#1;", "#1=;"] {
        let content =
            format!("ISO-10303-21;\nDATA;\n{broken}\n#2=IFCWALL('3cUkl32yn9qRSPvBJVyWYp',$,'Ok',$);\nENDSEC;\n");
        let model = parse_part21(content.as_bytes(), &limits()).unwrap();
        assert_eq!(model.malformed, 1, "{broken}");
        assert_eq!(model.elements.len(), 1, "{broken}");
    }
}

#[test]
fn plugin_interface_and_mime_types() {
    let extractor = IfcExtractor::new();
    assert_eq!(extractor.name(), "ifc-extractor");
    assert_eq!(extractor.supported_mime_types(), &[IFC_MIME_TYPE, STEP_MIME_TYPE]);
}
