use super::*;
use crate::types::metadata::format_json;

const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<gml:FeatureCollection xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app" gml:id="fc1">
  <gml:name>Road network</gml:name>
  <gml:description>Sample roads</gml:description>
  <gml:boundedBy>
    <gml:Envelope srsName="urn:ogc:def:crs:EPSG::4326">
      <gml:lowerCorner>47.0 8.0</gml:lowerCorner>
      <gml:upperCorner>48.5 9.5</gml:upperCorner>
    </gml:Envelope>
  </gml:boundedBy>
  <gml:featureMember>
    <app:Road gml:id="r1">
      <gml:name>Main Street</gml:name>
      <app:lanes>2</app:lanes>
      <app:surface>asphalt</app:surface>
      <app:geom><gml:LineString srsName="urn:ogc:def:crs:EPSG::4326"><gml:posList>47 8 48 9</gml:posList></gml:LineString></app:geom>
    </app:Road>
  </gml:featureMember>
  <gml:featureMember>
    <app:Road gml:id="r2"><app:lanes>4</app:lanes></app:Road>
  </gml:featureMember>
  <gml:featureMember>
    <app:Bridge gml:id="b1"><gml:description>Old bridge</gml:description>
      <app:location><gml:Point><gml:pos>47.5 8.5</gml:pos></gml:Point></app:location>
    </app:Bridge>
  </gml:featureMember>
</gml:FeatureCollection>"#;

async fn extract(content: &[u8]) -> Result<InternalDocument> {
    GmlExtractor::new()
        .extract_content(content, GML_MIME_TYPE, &ExtractionConfig::default())
        .await
}

fn all_text(doc: &InternalDocument) -> String {
    doc.elements
        .iter()
        .map(|element| element.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn warning_messages(doc: &InternalDocument) -> Vec<String> {
    doc.processing_warnings
        .iter()
        .filter(|warning| warning.source == WARNING_SOURCE)
        .map(|warning| warning.message.to_string())
        .collect()
}

#[tokio::test]
async fn feature_types_envelope_and_properties_are_reported() {
    let doc = extract(SAMPLE.as_bytes()).await.unwrap();
    let text = all_text(&doc);
    assert!(text.contains("Road network"), "{text}");

    let types = &doc.tables[0].cells;
    assert_eq!(types[1], ["Bridge", "1"]);
    assert_eq!(types[2], ["Road", "2"]);

    let features = doc.tables.last().unwrap().cells.as_slice();
    assert_eq!(features.len(), 4);
    assert_eq!(features[1][..5], ["Road", "r1", "Main Street", "", "LineString"]);
    assert_eq!(features[1][5], "lanes=2; surface=asphalt");
    assert_eq!(features[3][..5], ["Bridge", "b1", "", "Old bridge", "Point"]);

    let summary = &format_json(&doc.metadata);
    assert_eq!(summary["format_type"], "gml");
    assert_eq!(summary["feature_count"], 3);
    assert_eq!(summary["feature_types"]["Road"], 2);
    assert_eq!(summary["geometry_types"]["Point"], 1);
    assert_eq!(summary["bounds"], serde_json::json!([47.0, 8.0, 48.5, 9.5]));
    assert_eq!(summary["reference_systems"][0], "urn:ogc:def:crs:EPSG::4326");
    assert_eq!(doc.metadata.title.as_deref(), Some("Road network"));
}

#[tokio::test]
async fn gml_2_box_and_wfs_style_root_are_read() {
    let gml = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs" xmlns:gml="http://www.opengis.net/gml" xmlns:topp="http://example.com/topp">
  <gml:boundedBy><gml:Box srsName="EPSG:4326"><gml:coordinates>1.5,2.5 3.5,4.5</gml:coordinates></gml:Box></gml:boundedBy>
  <gml:featureMember><topp:city fid="c1"><topp:name>Zurich</topp:name><topp:pop>420000</topp:pop></topp:city></gml:featureMember>
</wfs:FeatureCollection>"#;
    let doc = extract(gml.as_bytes()).await.unwrap();
    let summary = &format_json(&doc.metadata);
    assert_eq!(summary["bounds"], serde_json::json!([1.5, 2.5, 3.5, 4.5]));
    assert_eq!(summary["feature_types"]["city"], 1);
    let features = doc.tables.last().unwrap().cells.as_slice();
    assert_eq!(features[1][5], "name=Zurich; pop=420000");
}

#[tokio::test]
async fn every_text_node_of_the_file_is_kept_beside_the_summary() {
    let doc = extract(SAMPLE.as_bytes()).await.unwrap();
    let text = all_text(&doc);
    let tail = text.split(FULL_TEXT_HEADING).nth(1).expect("full text section");
    assert!(tail.contains("asphalt"), "{tail}");
    assert!(tail.contains("Old bridge"), "{tail}");
}

#[tokio::test]
async fn feature_listing_is_capped_but_counted() {
    let mut gml = String::from(r#"<gml:FeatureCollection xmlns:gml="http://www.opengis.net/gml">"#);
    for index in 0..(MAX_LISTED_FEATURES + 5) {
        gml.push_str(&format!(
            r#"<gml:featureMember><a:F xmlns:a="urn:a" gml:id="f{index}"/></gml:featureMember>"#
        ));
    }
    gml.push_str("</gml:FeatureCollection>");
    let doc = extract(gml.as_bytes()).await.unwrap();
    assert_eq!(format_json(&doc.metadata)["feature_count"], MAX_LISTED_FEATURES + 5);
    assert_eq!(doc.tables.last().unwrap().cells.len(), MAX_LISTED_FEATURES + 1);
    assert!(
        warning_messages(&doc)
            .iter()
            .any(|message| message.contains(&format!("{} features", MAX_LISTED_FEATURES + 5)))
    );
}

#[tokio::test]
async fn oversized_property_text_is_clipped() {
    let gml = format!(
        r#"<gml:FeatureCollection xmlns:gml="http://www.opengis.net/gml" xmlns:a="urn:a"><gml:featureMember><a:F><a:note>{}</a:note></a:F></gml:featureMember></gml:FeatureCollection>"#,
        "x".repeat(MAX_TEXT_BYTES * 4)
    );
    let doc = extract(gml.as_bytes()).await.unwrap();
    let features = doc.tables.last().unwrap().cells.as_slice();
    assert_eq!(features[1][5].len(), "note=".len() + MAX_TEXT_BYTES);
}

#[tokio::test]
async fn a_feature_collection_without_members_reports_zero_features() {
    let doc = extract(br#"<gml:FeatureCollection xmlns:gml="http://www.opengis.net/gml"/>"#)
        .await
        .unwrap();
    assert_eq!(format_json(&doc.metadata)["feature_count"], 0);
}

#[tokio::test]
async fn malformed_and_truncated_xml_is_a_parsing_error() {
    assert!(
        extract(b"<gml:FeatureCollection xmlns:gml=\"http://www.opengis.net/gml\"><gml:featureMember>")
            .await
            .is_err()
    );
    assert!(extract(b"").await.is_err());
    assert!(extract(&[0xFF, 0x00, 0x3C]).await.is_err());
}

#[tokio::test]
async fn a_document_without_gml_elements_is_rejected() {
    assert!(extract(b"<kml><Placemark/></kml>").await.is_err());
    assert!(
        extract(br#"<root xmlns="http://example.com/other"><a/></root>"#)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_doctype_declaration_is_rejected() {
    let gml =
        r#"<?xml version="1.0"?><!DOCTYPE x [<!ENTITY a "b">]><gml:Point xmlns:gml="http://www.opengis.net/gml"/>"#;
    assert!(extract(gml.as_bytes()).await.is_err());
}

#[tokio::test]
async fn nesting_beyond_the_configured_depth_is_rejected() {
    let mut gml = String::from(r#"<gml:FeatureCollection xmlns:gml="http://www.opengis.net/gml">"#);
    for _ in 0..64 {
        gml.push_str("<a>");
    }
    for _ in 0..64 {
        gml.push_str("</a>");
    }
    gml.push_str("</gml:FeatureCollection>");
    let config = ExtractionConfig {
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_xml_depth: 8,
            ..Default::default()
        }),
        ..Default::default()
    };
    let result = GmlExtractor::new()
        .extract_content(gml.as_bytes(), GML_MIME_TYPE, &config)
        .await;
    assert!(result.is_err());
}

#[test]
fn plugin_interface_and_mime_types() {
    let extractor = GmlExtractor::new();
    assert_eq!(extractor.name(), "gml-extractor");
    assert_eq!(extractor.supported_mime_types(), &[GML_MIME_TYPE]);
}
