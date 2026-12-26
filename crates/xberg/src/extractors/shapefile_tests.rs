use super::*;
use crate::core::mime::SHAPEFILE_ZIP_MIME_TYPE;
use crate::extractors::security::SecurityLimits;
use crate::types::metadata::format_json;
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;

fn shp_file(shape_type: i32, bounds: [f64; 8], records: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for (index, record) in records.iter().enumerate() {
        body.extend_from_slice(&(index as u32 + 1).to_be_bytes());
        body.extend_from_slice(&((record.len() / 2) as u32).to_be_bytes());
        body.extend_from_slice(record);
    }
    let mut file = Vec::new();
    file.extend_from_slice(&SHP_FILE_CODE.to_be_bytes());
    file.extend_from_slice(&[0; 20]);
    file.extend_from_slice(&(((SHP_HEADER_LEN + body.len()) / 2) as u32).to_be_bytes());
    file.extend_from_slice(&SHP_VERSION.to_le_bytes());
    file.extend_from_slice(&shape_type.to_le_bytes());
    for value in bounds {
        file.extend_from_slice(&value.to_le_bytes());
    }
    file.extend_from_slice(&body);
    file
}

fn point_record(x: f64, y: f64) -> Vec<u8> {
    let mut record = 1_i32.to_le_bytes().to_vec();
    record.extend_from_slice(&x.to_le_bytes());
    record.extend_from_slice(&y.to_le_bytes());
    record
}

fn polygon_record(bounds: [f64; 4], points: &[(f64, f64)]) -> Vec<u8> {
    let mut record = 5_i32.to_le_bytes().to_vec();
    for value in bounds {
        record.extend_from_slice(&value.to_le_bytes());
    }
    record.extend_from_slice(&1_i32.to_le_bytes());
    record.extend_from_slice(&(points.len() as i32).to_le_bytes());
    record.extend_from_slice(&0_i32.to_le_bytes());
    for (x, y) in points {
        record.extend_from_slice(&x.to_le_bytes());
        record.extend_from_slice(&y.to_le_bytes());
    }
    record
}

fn points_shp() -> Vec<u8> {
    shp_file(
        1,
        [13.0, 48.0, 14.5, 52.5, 0.0, 0.0, 0.0, 0.0],
        &[point_record(13.0, 52.5), point_record(14.5, 48.0)],
    )
}

fn dbf_file(fields: &[(&str, u8, u8)], records: &[(&[&str], bool)]) -> Vec<u8> {
    let record_len = 1 + fields.iter().map(|field| field.2 as usize).sum::<usize>();
    let header_len = DBF_HEADER_LEN + fields.len() * DBF_FIELD_DESCRIPTOR_LEN + 1;
    let mut file = vec![0x03, 126, 12, 5];
    file.extend_from_slice(&(records.len() as u32).to_le_bytes());
    file.extend_from_slice(&(header_len as u16).to_le_bytes());
    file.extend_from_slice(&(record_len as u16).to_le_bytes());
    file.resize(DBF_HEADER_LEN, 0);
    for (name, type_code, length) in fields {
        let mut descriptor = [0_u8; DBF_FIELD_DESCRIPTOR_LEN];
        descriptor[..name.len()].copy_from_slice(name.as_bytes());
        descriptor[11] = *type_code;
        descriptor[16] = *length;
        file.extend_from_slice(&descriptor);
    }
    file.push(DBF_FIELD_TERMINATOR);
    for (values, deleted) in records {
        file.push(if *deleted { DBF_DELETED_FLAG } else { b' ' });
        for ((_, _, length), value) in fields.iter().zip(*values) {
            let mut cell = value.as_bytes().to_vec();
            cell.resize(*length as usize, b' ');
            file.extend_from_slice(&cell);
        }
    }
    file
}

fn bundle(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        writer.start_file(*name, SimpleFileOptions::default()).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

async fn extract_shp(content: &[u8]) -> Result<InternalDocument> {
    ShpExtractor::new()
        .extract_content(content, SHP_MIME_TYPE, &ExtractionConfig::default())
        .await
}

async fn extract_bundle_doc(content: &[u8]) -> Result<InternalDocument> {
    ShapefileBundleExtractor::new()
        .extract_content(content, SHAPEFILE_ZIP_MIME_TYPE, &ExtractionConfig::default())
        .await
}

fn geometry_block(doc: &InternalDocument) -> &str {
    doc.elements
        .iter()
        .find(|element| element.text.starts_with("Geometry type:"))
        .map(|element| element.text.as_str())
        .expect("geometry metadata block")
}

#[tokio::test]
async fn point_shapefile_reports_type_count_bounds_and_features() {
    let doc = extract_shp(&points_shp()).await.unwrap();
    let texts: Vec<&str> = doc.elements.iter().map(|element| element.text.as_str()).collect();
    assert!(
        texts.contains(&"Geometry type: Point\nFeatures: 2\nBounding box: X 13 to 14.5, Y 48 to 52.5"),
        "{texts:?}"
    );
    let rows = &doc.tables[0].cells;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1], ["1", "Point", "", "1", "13", "52.5", "13", "52.5"]);
    assert_eq!(rows[2], ["2", "Point", "", "1", "14.5", "48", "14.5", "48"]);

    assert_eq!(format_json(&doc.metadata)["format_type"], "shapefile");
    let summary = &format_json(&doc.metadata)["geometry"];
    assert_eq!(summary["geometry_type"], "Point");
    assert_eq!(summary["feature_count"], 2);
    assert_eq!(summary["point_count"], 2);
    assert_eq!(summary["bounds"]["x"], serde_json::json!([13.0, 14.5]));
    assert_eq!(summary["bounds"]["z"], serde_json::Value::Null);
    assert_eq!(doc.mime_type, SHP_MIME_TYPE);
}

#[tokio::test]
async fn polygon_record_reports_parts_points_and_record_bounds() {
    let ring = [(0.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.0, 0.0)];
    let file = shp_file(
        5,
        [0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0],
        &[
            polygon_record([0.0, 0.0, 1.0, 1.0], &ring),
            0_i32.to_le_bytes().to_vec(),
        ],
    );
    let doc = extract_shp(&file).await.unwrap();
    let rows = &doc.tables[0].cells;
    assert_eq!(rows[1], ["1", "Polygon", "1", "4", "0", "0", "1", "1"]);
    assert_eq!(rows[2], ["2", "Null", "", "", "", "", "", ""]);
    let summary = &format_json(&doc.metadata)["geometry"];
    assert_eq!(summary["feature_count"], 2);
    assert_eq!(summary["null_feature_count"], 1);
    assert_eq!(summary["point_count"], 4);
}

#[tokio::test]
async fn z_and_m_ranges_are_reported_and_m_no_data_is_omitted() {
    let with_m = shp_file(11, [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0], &[]);
    let doc = extract_shp(&with_m).await.unwrap();
    assert_eq!(
        geometry_block(&doc),
        "Geometry type: PointZ\nFeatures: 0\nBounding box: X 0 to 2, Y 1 to 3, Z 4 to 5, M 6 to 7"
    );

    let no_data = shp_file(21, [0.0, 1.0, 2.0, 3.0, 0.0, 0.0, -1e39, -1e39], &[]);
    let doc = extract_shp(&no_data).await.unwrap();
    assert_eq!(
        geometry_block(&doc),
        "Geometry type: PointM\nFeatures: 0\nBounding box: X 0 to 2, Y 1 to 3"
    );
}

#[tokio::test]
async fn every_feature_is_listed_and_counted() {
    let records: Vec<Vec<u8>> = (0..25).map(|i| point_record(i as f64, 0.0)).collect();
    let file = shp_file(1, [0.0; 8], &records);
    let doc = extract_shp(&file).await.unwrap();
    assert_eq!(doc.tables[0].cells.len(), 26);
    assert_eq!(format_json(&doc.metadata)["geometry"]["feature_count"], 25);
}

#[tokio::test]
async fn record_length_past_the_file_stops_the_walk_with_a_warning() {
    let mut file = points_shp();
    let second_header = SHP_HEADER_LEN + SHP_RECORD_HEADER_LEN + 20;
    file[second_header + 4..second_header + 8].copy_from_slice(&u32::MAX.to_be_bytes());
    let doc = extract_shp(&file).await.unwrap();
    assert_eq!(format_json(&doc.metadata)["geometry"]["feature_count"], 1);
    assert!(
        doc.processing_warnings
            .iter()
            .any(|warning| warning.source == WARNING_SOURCE
                && warning.message.contains("Stopped after 1 records")
                && warning.message.contains("extends past the end of the file"))
    );
}

#[tokio::test]
async fn oversized_point_counts_are_rejected_not_read() {
    let mut record = polygon_record([0.0; 4], &[(0.0, 0.0)]);
    record[40..44].copy_from_slice(&i32::MAX.to_le_bytes());
    let file = shp_file(5, [0.0; 8], &[record]);
    assert!(extract_shp(&file).await.is_err());
}

#[tokio::test]
async fn header_declaring_a_longer_file_warns_and_reads_what_is_present() {
    let mut file = points_shp();
    file[24..28].copy_from_slice(&1_000_000_u32.to_be_bytes());
    let doc = extract_shp(&file).await.unwrap();
    assert_eq!(format_json(&doc.metadata)["geometry"]["feature_count"], 2);
    assert!(
        doc.processing_warnings
            .iter()
            .any(|warning| warning.message.contains("Header declares 2000000 bytes"))
    );
}

#[tokio::test]
async fn invalid_headers_are_errors() {
    assert!(extract_shp(&[0; 10]).await.is_err());
    let mut bad_code = points_shp();
    bad_code[3] = 0;
    assert!(extract_shp(&bad_code).await.is_err());
    let mut bad_version = points_shp();
    bad_version[28] = 0;
    assert!(extract_shp(&bad_version).await.is_err());
    let mut bad_type = points_shp();
    bad_type[32] = 99;
    assert!(extract_shp(&bad_type).await.is_err());
}

#[tokio::test]
async fn a_record_of_the_wrong_shape_type_first_is_an_error() {
    let file = shp_file(5, [0.0; 8], &[point_record(1.0, 2.0)]);
    assert!(extract_shp(&file).await.is_err());
}

#[tokio::test]
async fn bundle_reports_geometry_fields_and_rows() {
    let dbf = dbf_file(
        &[("NAME", b'C', 8), ("POP", b'N', 6)],
        &[
            (&["Berlin", "3700"], false),
            (&["Gone", "1"], true),
            (&["Paris", "2100"], false),
        ],
    );
    let archive = bundle(&[
        ("cities.shx", b"x"),
        ("Cities.SHP", &points_shp()),
        ("cities.dbf", &dbf),
    ]);
    let doc = extract_bundle_doc(&archive).await.unwrap();

    let fields = &doc.tables[1].cells;
    assert_eq!(fields[0], ["Field", "Type", "Length", "Decimals"]);
    assert_eq!(fields[1], ["NAME", "Character", "8", "0"]);
    assert_eq!(fields[2], ["POP", "Numeric", "6", "0"]);
    let rows = &doc.tables[2].cells;
    assert_eq!(
        rows,
        &[vec!["NAME", "POP"], vec!["Berlin", "3700"], vec!["Paris", "2100"]]
    );

    let layer = &format_json(&doc.metadata)["layers"][0];
    assert_eq!(layer["geometry"]["feature_count"], 2);
    assert_eq!(layer["attributes"]["record_count"], 2);
    assert_eq!(layer["attributes"]["deleted_record_count"], 1);
    assert_eq!(layer["shp"], "Cities.SHP");
    assert_eq!(layer["dbf"], "cities.dbf");
    assert_eq!(doc.mime_type, SHAPEFILE_ZIP_MIME_TYPE);
}

#[tokio::test]
async fn bundle_without_a_dbf_still_summarises_the_geometry() {
    let archive = bundle(&[("a.shp", &points_shp())]);
    let doc = extract_bundle_doc(&archive).await.unwrap();
    let layer = &format_json(&doc.metadata)["layers"][0];
    assert_eq!(layer["geometry"]["feature_count"], 2);
    assert_eq!(layer["dbf"], serde_json::Value::Null);
}

#[tokio::test]
async fn bundle_ignores_a_dbf_with_a_different_stem_and_nested_shp() {
    let dbf = dbf_file(&[("A", b'C', 1)], &[(&["x"], false)]);
    let archive = bundle(&[
        ("sub/a.shp", &points_shp()),
        ("b.shp", &points_shp()),
        ("other.dbf", &dbf),
    ]);
    let doc = extract_bundle_doc(&archive).await.unwrap();
    let format = format_json(&doc.metadata);
    let layers = format["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0]["shp"], "b.shp");
    assert_eq!(layers[0]["dbf"], serde_json::Value::Null);

    let nested_only = bundle(&[("sub/a.shp", &points_shp())]);
    assert!(extract_bundle_doc(&nested_only).await.is_err());
}

#[tokio::test]
async fn bundle_keeps_every_record() {
    const RECORDS: usize = 300;
    let points: Vec<Vec<u8>> = (0..RECORDS).map(|i| point_record(i as f64, 1.0)).collect();
    let names: Vec<String> = (0..RECORDS).map(|i| format!("road {i}")).collect();
    let records: Vec<(Vec<&str>, bool)> = names.iter().map(|name| (vec![name.as_str()], false)).collect();
    let borrowed: Vec<(&[&str], bool)> = records
        .iter()
        .map(|(row, deleted)| (row.as_slice(), *deleted))
        .collect();
    let dbf = dbf_file(&[("NAME", b'C', 12)], &borrowed);
    let archive = bundle(&[
        ("roads.shp", &shp_file(1, [0.0; 8], &points)),
        ("roads.shx", &[0, 0, 0x27, 0x0A, 0, 0, 0, 0]),
        ("roads.dbf", &dbf),
    ]);
    let doc = extract_bundle_doc(&archive).await.unwrap();

    assert_eq!(doc.tables[0].cells.len(), RECORDS + 1);
    assert_eq!(doc.tables[0].cells[RECORDS][0], RECORDS.to_string());
    let rows = &doc.tables[2].cells;
    assert_eq!(rows.len(), RECORDS + 1);
    assert_eq!(rows[RECORDS], ["road 299"]);
    assert!(doc.processing_warnings.is_empty(), "{:?}", doc.processing_warnings);
}

#[cfg(feature = "archives")]
#[tokio::test]
async fn bundle_text_sidecars_are_extracted_and_index_files_skipped() {
    let sidecar =
        "<?xml version='1.0'?>\n<metadata><abstract>The quiet harbor road crosses the mill</abstract></metadata>\n";
    let projection = "GEOGCS[\"GCS_WGS_1984\"]";
    let archive = bundle(&[
        ("roads.shp", &points_shp()),
        ("roads.shx", &[0, 0, 0x27, 0x0A, 0, 0, 0, 0]),
        ("roads.xml", sidecar.as_bytes()),
        ("roads.prj", projection.as_bytes()),
    ]);
    let doc = extract_bundle_doc(&archive).await.unwrap();

    let texts: Vec<&str> = doc.elements.iter().map(|element| element.text.as_str()).collect();
    assert!(texts.contains(&"roads.xml"), "{texts:?}");
    assert!(
        texts
            .iter()
            .any(|text| text.contains("<abstract>The quiet harbor road crosses the mill</abstract>")),
        "XML sidecar text missing: {texts:?}"
    );
    let children = doc.children.as_ref().expect("archive children");
    let paths: Vec<&str> = children.iter().map(|child| child.path.as_str()).collect();
    assert!(paths.contains(&"roads.prj"), "{paths:?}");
    let prj = children.iter().find(|child| child.path == "roads.prj").unwrap();
    assert!(prj.result.content.contains("GCS_WGS_1984"), "{}", prj.result.content);
    assert!(!paths.contains(&"roads.shx") && !paths.contains(&"roads.shp"));
    assert!(
        !doc.processing_warnings
            .iter()
            .any(|warning| warning.message.contains("roads.sh")),
        "{:?}",
        doc.processing_warnings
    );
}

#[cfg(not(feature = "archives"))]
#[tokio::test]
async fn without_archives_the_other_members_are_named() {
    let archive = bundle(&[
        ("a.shp", &points_shp()),
        ("a.shx", &[0, 0, 0x27, 0x0A]),
        ("a.xml", b"<metadata/>"),
    ]);
    let doc = extract_bundle_doc(&archive).await.unwrap();
    let messages: Vec<&str> = doc
        .processing_warnings
        .iter()
        .map(|warning| warning.message.as_ref())
        .collect();
    assert_eq!(
        messages,
        ["1 archive member(s) not extracted, built without the `archives` feature: a.xml"]
    );
}

fn unlimited() -> SecurityBudget {
    SecurityBudget::from_limits(&SecurityLimits::default())
}

fn config_with_cells(max_table_cells: usize) -> ExtractionConfig {
    ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_table_cells,
            ..SecurityLimits::default()
        }),
        ..ExtractionConfig::default()
    }
}

#[tokio::test]
async fn zero_width_dbf_fields_stop_listing_at_the_table_cell_limit() {
    let fields: Vec<(String, u8, u8)> = (0..MAX_DBF_FIELDS).map(|i| (format!("F{i}"), b'C', 0)).collect();
    let borrowed_fields: Vec<(&str, u8, u8)> = fields
        .iter()
        .map(|(name, code, length)| (name.as_str(), *code, *length))
        .collect();
    let empty: Vec<&str> = Vec::new();
    let records: Vec<(&[&str], bool)> = (0..100).map(|_| (empty.as_slice(), false)).collect();
    let dbf = dbf_file(&borrowed_fields, &records);
    let archive = bundle(&[("a.shp", &points_shp()), ("a.dbf", &dbf)]);
    let doc = ShapefileBundleExtractor::new()
        .extract_content(&archive, SHAPEFILE_ZIP_MIME_TYPE, &config_with_cells(10_000))
        .await
        .unwrap();
    let rows = doc.tables.last().unwrap();
    assert_eq!(rows.cells.len(), 4, "header plus the three rows that fit");
    assert_eq!(
        format_json(&doc.metadata)["layers"][0]["attributes"]["record_count"],
        100
    );
    assert_eq!(
        warning_messages(&doc),
        ["Listed 3 of 100 attribute rows; security_limits.max_table_cells reached"]
    );
}

#[tokio::test]
async fn a_bundle_cut_at_the_table_cell_limit_succeeds_through_the_registry() {
    let records: Vec<(&[&str], bool)> = (0..100).map(|_| (&["x"][..], false)).collect();
    let dbf = dbf_file(&[("N", b'C', 1)], &records);
    let archive = bundle(&[("a.shp", &points_shp()), ("a.dbf", &dbf)]);
    let mut registry = crate::plugins::registry::DocumentExtractorRegistry::new();
    crate::extractors::register_built_ins(&mut registry).unwrap();

    // The feature table takes 24 cells, which leaves 16 for the header and 15 attribute rows.
    let doc = registry
        .get_registered(SHAPEFILE_ZIP_MIME_TYPE)
        .unwrap()
        .extract_content(&archive, SHAPEFILE_ZIP_MIME_TYPE, &config_with_cells(40))
        .await
        .unwrap();

    assert_eq!(doc.tables.last().unwrap().cells.len(), 16);
    assert_eq!(
        warning_messages(&doc),
        ["Listed 15 of 100 attribute rows; security_limits.max_table_cells reached"]
    );
}

fn warning_messages(doc: &InternalDocument) -> Vec<&str> {
    doc.processing_warnings
        .iter()
        .map(|warning| warning.message.as_ref())
        .collect()
}

#[tokio::test]
async fn shp_features_stop_listing_at_the_table_cell_limit() {
    let records: Vec<Vec<u8>> = (0..25).map(|i| point_record(i as f64, 0.0)).collect();
    let file = shp_file(1, [0.0; 8], &records);
    let doc = ShpExtractor::new()
        .extract_content(&file, SHP_MIME_TYPE, &config_with_cells(100))
        .await
        .unwrap();
    assert_eq!(doc.tables[0].cells.len(), 12);
    assert_eq!(format_json(&doc.metadata)["geometry"]["feature_count"], 25);
    assert_eq!(
        warning_messages(&doc),
        ["Listed 11 of 25 features; security_limits.max_table_cells reached"]
    );
}

#[tokio::test]
async fn a_large_ordinary_shapefile_is_summarised_with_a_truncation_warning() {
    let records: Vec<Vec<u8>> = (0..13_000).map(|i| point_record(i as f64, 0.0)).collect();
    let file = shp_file(1, [0.0; 8], &records);
    let doc = extract_shp(&file).await.unwrap();
    assert_eq!(doc.tables[0].cells.len(), 12_500);
    assert_eq!(format_json(&doc.metadata)["geometry"]["feature_count"], 13_000);
    assert_eq!(
        warning_messages(&doc),
        ["Listed 12499 of 13000 features; security_limits.max_table_cells reached"]
    );
}

#[tokio::test]
async fn a_corrupt_dbf_keeps_the_layer_geometry() {
    let archive = bundle(&[("a.shp", &points_shp()), ("a.dbf", b"not a dbase file")]);
    let doc = extract_bundle_doc(&archive).await.unwrap();
    let layer = &format_json(&doc.metadata)["layers"][0];
    assert_eq!(layer["geometry"]["feature_count"], 2);
    assert_eq!(layer["attributes"], serde_json::Value::Null);
    let messages = warning_messages(&doc);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].starts_with("Skipped attribute table `a.dbf`:"),
        "{messages:?}"
    );
}

#[tokio::test]
async fn bundle_reads_every_root_layer() {
    let dbf_a = dbf_file(&[("NAME", b'C', 6)], &[(&["alpha"], false)]);
    let dbf_b = dbf_file(&[("NAME", b'C', 6)], &[(&["beta"], false), (&["gamma"], false)]);
    let one_point = shp_file(1, [0.0; 8], &[point_record(1.0, 1.0)]);
    let archive = bundle(&[
        ("a.shp", &one_point),
        ("a.dbf", &dbf_a),
        ("b.shp", &points_shp()),
        ("b.dbf", &dbf_b),
    ]);
    let doc = extract_bundle_doc(&archive).await.unwrap();
    let layers = &format_json(&doc.metadata)["layers"];
    assert_eq!(layers[0]["shp"], "a.shp");
    assert_eq!(layers[0]["dbf"], "a.dbf");
    assert_eq!(layers[0]["geometry"]["feature_count"], 1);
    assert_eq!(layers[1]["shp"], "b.shp");
    assert_eq!(layers[1]["attributes"]["record_count"], 2);
    let cells: Vec<&str> = doc
        .tables
        .iter()
        .flat_map(|table| table.cells.iter().flatten())
        .map(String::as_str)
        .collect();
    assert!(cells.contains(&"alpha") && cells.contains(&"gamma"), "{cells:?}");
}

#[cfg(feature = "archives")]
fn stored_bundle(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in entries {
        writer.start_file(*name, options).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[cfg(feature = "archives")]
#[tokio::test]
async fn bundle_extracts_other_members_like_a_zip_archive() {
    let rtf = br"{\rtf1\ansi The orchard ferry joins the quarry road.}";
    let archive = bundle(&[
        ("a.shp", &points_shp()),
        ("a.shx", &[0, 0, 0x27, 0x0A]),
        ("notes.rtf", rtf),
    ]);
    let doc = extract_bundle_doc(&archive).await.unwrap();
    let children = doc.children.as_ref().expect("archive children");
    let paths: Vec<&str> = children.iter().map(|child| child.path.as_str()).collect();
    assert_eq!(paths, ["notes.rtf"]);
    assert!(
        children[0]
            .result
            .content
            .contains("The orchard ferry joins the quarry road."),
        "{}",
        children[0].result.content
    );
}

#[cfg(feature = "archives")]
#[tokio::test]
async fn bundle_member_decompression_is_charged_to_the_shared_archive_budget() {
    let limits = SecurityLimits::default();
    let budget = std::sync::Arc::new(crate::extractors::security::ArchiveBudget::new(&limits));
    let before = budget.remaining_decompressed();
    let shp = points_shp();
    let note = b"plain sidecar text";
    let archive = bundle(&[("a.shp", &shp), ("readme.txt", note)]);
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            archive_budget: Some(std::sync::Arc::clone(&budget)),
            ..Default::default()
        },
        ..ExtractionConfig::default()
    };
    ShapefileBundleExtractor::new()
        .extract_content(&archive, SHAPEFILE_ZIP_MIME_TYPE, &config)
        .await
        .unwrap();
    assert_eq!(before - budget.remaining_decompressed(), shp.len() + note.len());
}

#[cfg(feature = "archives")]
#[tokio::test]
async fn a_layer_whose_shp_cannot_be_read_is_skipped_with_a_warning() {
    let corrupt = shp_file(1, [0.0; 8], &[point_record(7.0, 7.0)]);
    let mut archive = stored_bundle(&[("a.shp", &corrupt), ("b.shp", &points_shp())]);
    let at = archive
        .windows(corrupt.len())
        .position(|window| window == corrupt.as_slice())
        .expect("stored shp bytes");
    archive[at + corrupt.len() - 1] ^= 0xFF;
    let doc = extract_bundle_doc(&archive).await.unwrap();
    let format = format_json(&doc.metadata);
    let layers = format["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0]["shp"], "b.shp");
    let messages = warning_messages(&doc);
    assert!(
        messages
            .iter()
            .any(|message| message.starts_with("Skipped shapefile layer `a.shp`:")),
        "{messages:?}"
    );
}

#[cfg(feature = "archives")]
#[tokio::test]
async fn a_corrupt_sidecar_is_a_warning_not_a_failed_bundle() {
    let sidecar = b"<metadata>survey remark</metadata>";
    let mut archive = stored_bundle(&[("a.shp", &points_shp()), ("a.xml", sidecar)]);
    let at = archive
        .windows(sidecar.len())
        .position(|window| window == sidecar)
        .expect("stored sidecar bytes");
    archive[at] ^= 0xFF;
    let doc = extract_bundle_doc(&archive).await.unwrap();
    assert_eq!(format_json(&doc.metadata)["layers"][0]["geometry"]["feature_count"], 2);
    assert!(
        doc.processing_warnings
            .iter()
            .any(|warning| warning.message.contains("could not be read") && warning.message.contains("a.xml")),
        "{:?}",
        doc.processing_warnings
    );
}

#[test]
fn every_dbf_row_is_kept_and_declared_record_count_is_not_a_read_bound() {
    let values: Vec<String> = (0..23).map(|i| format!("v{i}")).collect();
    let records: Vec<(Vec<&str>, bool)> = values.iter().map(|value| (vec![value.as_str()], false)).collect();
    let borrowed: Vec<(&[&str], bool)> = records
        .iter()
        .map(|(row, deleted)| (row.as_slice(), *deleted))
        .collect();
    let mut file = dbf_file(&[("V", b'C', 4)], &borrowed);
    let summary = parse_dbf(&file, &mut unlimited()).unwrap();
    assert_eq!(summary.rows.len(), 23);
    assert_eq!(summary.rows[22], ["v22"]);
    assert_eq!(summary.available_records, 23);

    file[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    let lying = parse_dbf(&file, &mut unlimited()).unwrap();
    assert_eq!(lying.declared_records, u32::MAX as usize);
    assert_eq!(lying.available_records, 23);
}

#[test]
fn dbf_header_defects_are_errors() {
    let good = dbf_file(&[("V", b'C', 4)], &[(&["a"], false)]);
    assert!(parse_dbf(&good[..20], &mut unlimited()).is_err());

    let mut zero_record_len = good.clone();
    zero_record_len[10..12].copy_from_slice(&0_u16.to_le_bytes());
    assert!(parse_dbf(&zero_record_len, &mut unlimited()).is_err());

    let mut header_past_file = good.clone();
    header_past_file[8..10].copy_from_slice(&60000_u16.to_le_bytes());
    assert!(parse_dbf(&header_past_file, &mut unlimited()).is_err());

    let mut fields_too_long = good.clone();
    fields_too_long[DBF_HEADER_LEN + 16] = 200;
    assert!(parse_dbf(&fields_too_long, &mut unlimited()).is_err());

    let mut unterminated = good.clone();
    unterminated[DBF_HEADER_LEN + DBF_FIELD_DESCRIPTOR_LEN] = 0;
    assert!(parse_dbf(&unterminated, &mut unlimited()).is_err());
}

#[test]
fn dbf_latin1_text_is_decoded_and_flagged() {
    let mut file = dbf_file(&[("V", b'C', 4)], &[(&["abcd"], false)]);
    let record_start = file.len() - 4;
    file[record_start..].copy_from_slice(&[b'c', b'a', b'f', 0xE9]);
    let summary = parse_dbf(&file, &mut unlimited()).unwrap();
    assert_eq!(summary.rows[0][0], "caf\u{e9}");
    assert!(summary.lossy_text);
}

#[test]
fn extractors_expose_their_mime_types() {
    assert_eq!(ShpExtractor::new().supported_mime_types(), &[SHP_MIME_TYPE]);
    assert_eq!(
        ShapefileBundleExtractor::new().supported_mime_types(),
        &[SHAPEFILE_ZIP_MIME_TYPE]
    );
    assert_eq!(ShpExtractor::new().name(), "shp-extractor");
}

const UTM_PRJ: &str = "PROJCS[\"WGS_1984_UTM_Zone_33N\",GEOGCS[\"GCS_WGS_1984\",DATUM[\"D_WGS_1984\",SPHEROID[\"WGS_1984\",6378137.0,298.257223563]],PRIMEM[\"Greenwich\",0.0],UNIT[\"Degree\",0.0174532925199433]],PROJECTION[\"Transverse_Mercator\"],UNIT[\"Meter\",1.0]]";

#[tokio::test]
async fn bundle_records_each_layer_crs_from_its_prj() {
    let ogc = "GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",AUTHORITY[\"EPSG\",\"6326\"]],AUTHORITY[\"EPSG\",\"4326\"]]";
    let archive = bundle(&[
        ("a.shp", &points_shp()),
        ("A.PRJ", UTM_PRJ.as_bytes()),
        ("b.shp", &points_shp()),
        ("b.prj", ogc.as_bytes()),
        ("c.shp", &points_shp()),
    ]);
    let doc = extract_bundle_doc(&archive).await.unwrap();
    let layers = &format_json(&doc.metadata)["layers"];
    assert_eq!(
        layers[0]["crs"],
        serde_json::json!({ "type": "projected", "name": "WGS_1984_UTM_Zone_33N" })
    );
    assert_eq!(
        layers[1]["crs"],
        serde_json::json!({ "type": "geographic", "name": "WGS 84", "epsg": 4326 })
    );
    assert_eq!(layers[2]["crs"], serde_json::Value::Null);
    let blocks: Vec<&str> = doc
        .elements
        .iter()
        .filter(|element| element.text.starts_with("Geometry type:"))
        .map(|element| element.text.as_str())
        .collect();
    assert!(blocks[0].ends_with("\nCRS: WGS_1984_UTM_Zone_33N"), "{blocks:?}");
    assert!(blocks[1].ends_with("\nCRS: WGS 84 (EPSG:4326)"), "{blocks:?}");
    assert!(!blocks[2].contains("CRS"), "{blocks:?}");
}

#[tokio::test]
async fn a_prj_that_is_not_well_known_text_warns_and_keeps_the_layer() {
    let oversized = format!("GEOGCS[\"x\"]{}", " ".repeat(70_000));
    for bad in ["not a projection", "GEOGCS[\"unterminated", oversized.as_str()] {
        let archive = bundle(&[("a.shp", &points_shp()), ("a.prj", bad.as_bytes())]);
        let doc = extract_bundle_doc(&archive).await.unwrap();
        let layer = &format_json(&doc.metadata)["layers"][0];
        assert_eq!(layer["geometry"]["feature_count"], 2);
        assert_eq!(layer["crs"], serde_json::Value::Null);
        assert!(
            doc.processing_warnings
                .iter()
                .any(|warning| warning.message.starts_with("Skipped projection file `a.prj`:")),
            "{:?}",
            doc.processing_warnings
        );
    }
}

#[tokio::test]
async fn bundle_reads_the_epsg_code_of_a_wkt2_projected_crs() {
    let wkt2 = "PROJCRS[\"WGS 84 / UTM zone 33N\",BASEGEOGCRS[\"WGS 84\",ID[\"EPSG\",4326]],ID[\"EPSG\",32633]]";
    let archive = bundle(&[("a.shp", &points_shp()), ("a.prj", wkt2.as_bytes())]);
    let doc = extract_bundle_doc(&archive).await.unwrap();
    assert_eq!(
        format_json(&doc.metadata)["layers"][0]["crs"],
        serde_json::json!({ "type": "projected", "name": "WGS 84 / UTM zone 33N", "epsg": 32633 })
    );
}

#[tokio::test]
async fn bundle_pairs_sidecars_that_differ_only_in_case_with_their_own_shp() {
    let ogc = "GEOGCS[\"WGS 84\",AUTHORITY[\"EPSG\",\"4326\"]]";
    let archive = bundle(&[
        ("a.shp", &points_shp()),
        ("a.prj", UTM_PRJ.as_bytes()),
        ("A.shp", &points_shp()),
        ("A.prj", ogc.as_bytes()),
    ]);
    let doc = extract_bundle_doc(&archive).await.unwrap();
    let layers = &format_json(&doc.metadata)["layers"];
    assert_eq!(layers[0]["crs"]["name"], "WGS_1984_UTM_Zone_33N");
    assert_eq!(layers[1]["crs"]["name"], "WGS 84");
}

#[tokio::test]
async fn bundle_decodes_doubled_quotes_in_a_crs_name() {
    let wkt = "PROJCS[\"Local \"\"grid\"\"\",UNIT[\"Meter\",1.0]]";
    let archive = bundle(&[("a.shp", &points_shp()), ("a.prj", wkt.as_bytes())]);
    let doc = extract_bundle_doc(&archive).await.unwrap();
    assert_eq!(format_json(&doc.metadata)["layers"][0]["crs"]["name"], "Local \"grid\"");
}
