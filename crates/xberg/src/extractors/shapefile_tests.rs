use super::*;
use std::io::Write;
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
async fn point_shapefile_reports_type_count_bounds_and_sample() {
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

    let summary = &doc.metadata.additional["shapefile_summary"]["geometry"];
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
    let summary = &doc.metadata.additional["shapefile_summary"]["geometry"];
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
async fn sample_is_capped_but_every_record_is_counted() {
    let records: Vec<Vec<u8>> = (0..MAX_SAMPLE_FEATURES + 5)
        .map(|i| point_record(i as f64, 0.0))
        .collect();
    let file = shp_file(1, [0.0; 8], &records);
    let doc = extract_shp(&file).await.unwrap();
    assert_eq!(doc.tables[0].cells.len(), MAX_SAMPLE_FEATURES + 1);
    assert_eq!(
        doc.metadata.additional["shapefile_summary"]["geometry"]["feature_count"],
        25
    );
}

#[tokio::test]
async fn record_length_past_the_file_stops_the_walk_with_a_warning() {
    let mut file = points_shp();
    let second_header = SHP_HEADER_LEN + SHP_RECORD_HEADER_LEN + 20;
    file[second_header + 4..second_header + 8].copy_from_slice(&u32::MAX.to_be_bytes());
    let doc = extract_shp(&file).await.unwrap();
    assert_eq!(
        doc.metadata.additional["shapefile_summary"]["geometry"]["feature_count"],
        1
    );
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
    assert_eq!(
        doc.metadata.additional["shapefile_summary"]["geometry"]["feature_count"],
        2
    );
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
async fn bundle_reports_geometry_fields_and_sample_rows() {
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

    let summary = &doc.metadata.additional["shapefile_summary"];
    assert_eq!(summary["geometry"]["feature_count"], 2);
    assert_eq!(summary["attributes"]["record_count"], 2);
    assert_eq!(summary["attributes"]["deleted_record_count"], 1);
    assert_eq!(summary["members"]["shp"], "Cities.SHP");
    assert_eq!(summary["members"]["dbf"], "cities.dbf");
    assert_eq!(doc.mime_type, SHAPEFILE_ZIP_MIME_TYPE);
}

#[tokio::test]
async fn bundle_without_a_dbf_still_summarises_the_geometry() {
    let archive = bundle(&[("a.shp", &points_shp())]);
    let doc = extract_bundle_doc(&archive).await.unwrap();
    assert_eq!(
        doc.metadata.additional["shapefile_summary"]["geometry"]["feature_count"],
        2
    );
    assert_eq!(
        doc.metadata.additional["shapefile_summary"]["members"]["dbf"],
        serde_json::Value::Null
    );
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
    assert_eq!(doc.metadata.additional["shapefile_summary"]["members"]["shp"], "b.shp");
    assert_eq!(
        doc.metadata.additional["shapefile_summary"]["members"]["dbf"],
        serde_json::Value::Null
    );

    let nested_only = bundle(&[("sub/a.shp", &points_shp())]);
    assert!(extract_bundle_doc(&nested_only).await.is_err());
}

#[test]
fn dbf_sample_is_capped_and_declared_record_count_is_not_a_read_bound() {
    let values: Vec<String> = (0..MAX_SAMPLE_ROWS + 3).map(|i| format!("v{i}")).collect();
    let records: Vec<(Vec<&str>, bool)> = values.iter().map(|value| (vec![value.as_str()], false)).collect();
    let borrowed: Vec<(&[&str], bool)> = records
        .iter()
        .map(|(row, deleted)| (row.as_slice(), *deleted))
        .collect();
    let mut file = dbf_file(&[("V", b'C', 4)], &borrowed);
    let summary = parse_dbf(&file).unwrap();
    assert_eq!(summary.rows.len(), MAX_SAMPLE_ROWS);
    assert_eq!(summary.available_records, MAX_SAMPLE_ROWS + 3);

    file[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    let lying = parse_dbf(&file).unwrap();
    assert_eq!(lying.declared_records, u32::MAX as usize);
    assert_eq!(lying.available_records, MAX_SAMPLE_ROWS + 3);
}

#[test]
fn dbf_header_defects_are_errors() {
    let good = dbf_file(&[("V", b'C', 4)], &[(&["a"], false)]);
    assert!(parse_dbf(&good[..20]).is_err());

    let mut zero_record_len = good.clone();
    zero_record_len[10..12].copy_from_slice(&0_u16.to_le_bytes());
    assert!(parse_dbf(&zero_record_len).is_err());

    let mut header_past_file = good.clone();
    header_past_file[8..10].copy_from_slice(&60000_u16.to_le_bytes());
    assert!(parse_dbf(&header_past_file).is_err());

    let mut fields_too_long = good.clone();
    fields_too_long[DBF_HEADER_LEN + 16] = 200;
    assert!(parse_dbf(&fields_too_long).is_err());

    let mut unterminated = good.clone();
    unterminated[DBF_HEADER_LEN + DBF_FIELD_DESCRIPTOR_LEN] = 0;
    assert!(parse_dbf(&unterminated).is_err());
}

#[test]
fn dbf_latin1_text_is_decoded_and_flagged() {
    let mut file = dbf_file(&[("V", b'C', 4)], &[(&["abcd"], false)]);
    let record_start = file.len() - 4;
    file[record_start..].copy_from_slice(&[b'c', b'a', b'f', 0xE9]);
    let summary = parse_dbf(&file).unwrap();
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
