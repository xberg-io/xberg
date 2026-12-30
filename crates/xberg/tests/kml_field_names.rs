//! A KML file keeps the name of each data field in the `name` attribute of `Data`, `SimpleData`
//! and `SimpleField`. The structured text formats write that name beside the value.

#![cfg(feature = "xml")]

mod helpers;

use helpers::extract_bytes_document;
use xberg::{ExtractionConfig, OutputFormat};

const KML_MIME: &str = "application/vnd.google-earth.kml+xml";

const KML_NAMESPACES: [&str; 4] = [
    "http://www.opengis.net/kml/2.2",
    "http://earth.google.com/kml/2.0",
    "http://earth.google.com/kml/2.1",
    "http://earth.google.com/kml/2.2",
];

const STRUCTURED_FORMATS: [OutputFormat; 5] = [
    OutputFormat::Markdown,
    OutputFormat::Djot,
    OutputFormat::Html,
    OutputFormat::Json,
    OutputFormat::DocTags,
];

fn parcel(namespace: &str) -> String {
    format!(
        "<kml xmlns=\"{namespace}\"><Document><Schema name=\"Parcels\" id=\"s1\">\
         <SimpleField type=\"string\" name=\"OWNER\"/><SimpleField type=\"string\" name=\"ZONING\"/></Schema>\
         <Placemark><name>Lot 1</name><ExtendedData><SchemaData schemaUrl=\"#s1\">\
         <SimpleData name=\"OWNER\">Harbor Trust</SimpleData><SimpleData name=\"ZONING\">R2</SimpleData></SchemaData>\
         <Data name=\"ACRES\"><value>1.4</value></Data></ExtendedData></Placemark></Document></kml>"
    )
}

async fn extract(content: &[u8], mime_type: &str, output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        output_format,
        use_cache: false,
        ..ExtractionConfig::default()
    };
    extract_bytes_document(content, mime_type, &config)
        .await
        .expect("extraction must succeed")
        .content
}

async fn markdown(xml: &str) -> String {
    extract(xml.as_bytes(), "application/xml", OutputFormat::Markdown).await
}

fn assert_field_names(rendered: &str, context: &str) {
    for heading in [
        "SimpleField OWNER",
        "SimpleField ZONING",
        "SimpleData OWNER",
        "SimpleData ZONING",
        "Data ACRES",
    ] {
        assert!(
            rendered.contains(heading),
            "{context}: missing {heading:?} in:\n{rendered}"
        );
    }
    // Attributes that are not field names stay out: the schema name and id, its reference and the types.
    for absent in ["Parcels", "s1", "string"] {
        assert!(
            !rendered.contains(absent),
            "{context}: {absent:?} leaked into:\n{rendered}"
        );
    }
}

#[tokio::test]
async fn markdown_writes_each_field_name_beside_its_value() {
    for namespace in KML_NAMESPACES {
        let rendered = extract(parcel(namespace).as_bytes(), KML_MIME, OutputFormat::Markdown).await;
        assert_field_names(&rendered, namespace);
        for pair in [
            "SimpleData OWNER\n\nHarbor Trust\n",
            "SimpleData ZONING\n\nR2\n",
            "Data ACRES\n\n###### value\n\n1.4",
        ] {
            assert!(rendered.contains(pair), "{namespace}: missing {pair:?} in:\n{rendered}");
        }
    }
}

#[tokio::test]
async fn every_structured_format_writes_the_field_names() {
    let kml = parcel(KML_NAMESPACES[0]);
    for format in STRUCTURED_FORMATS {
        let rendered = extract(kml.as_bytes(), KML_MIME, format.clone()).await;
        assert_field_names(&rendered, &format.to_string());
    }
}

#[cfg(feature = "archives")]
#[tokio::test]
async fn kmz_writes_the_field_names() {
    use std::io::Write;

    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer
        .start_file("doc.kml", zip::write::SimpleFileOptions::default())
        .expect("start entry");
    writer
        .write_all(parcel(KML_NAMESPACES[0]).as_bytes())
        .expect("write entry");
    let kmz = writer.finish().expect("finish archive").into_inner();

    let rendered = extract(&kmz, "application/vnd.google-earth.kmz", OutputFormat::Markdown).await;
    assert_field_names(&rendered, "kmz");
}

#[cfg(feature = "archives")]
#[tokio::test]
async fn kmz_reads_features_in_a_gdal_style_linked_layer() {
    use std::io::Write;

    let index = r#"<?xml version="1.0" encoding="UTF-8"?>
        <kml xmlns="http://www.opengis.net/kml/2.2"><Document>
            <NetworkLink><Link><href>layers/<!-- Survey layer -->sample.kml</href></Link></NetworkLink>
        </Document></kml>"#;
    let layer = r#"<?xml version="1.0" encoding="UTF-8"?>
        <kml xmlns="http://www.opengis.net/kml/2.2"><Document><Placemark>
            <name>harbour tide report</name>
            <description>The quiet crew measured 3.75 metres at the harbour before sunrise.</description>
            <Point><coordinates>1,2</coordinates></Point>
        </Placemark></Document></kml>"#;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, kml) in [("doc.kml", index), ("layers/sample.kml", layer)] {
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .expect("start entry");
        writer.write_all(kml.as_bytes()).expect("write entry");
    }
    let kmz = writer.finish().expect("finish archive").into_inner();
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let rendered = extract(&kmz, "application/vnd.google-earth.kmz", format).await;
        assert_eq!(rendered.matches("harbour tide report").count(), 1);
        assert_eq!(
            rendered
                .matches("The quiet crew measured 3.75 metres at the harbour before sunrise.")
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn a_prefixed_kml_element_is_a_field() {
    let rendered = markdown(
        "<k:kml xmlns:k=\"http://www.opengis.net/kml/2.2\"><k:Data name=\"ACRES\"/>\
         <k:SimpleData name=\"ZONING\">R2</k:SimpleData></k:kml>",
    )
    .await;
    assert!(rendered.contains("k:Data ACRES"), "{rendered}");
    assert!(rendered.contains("k:SimpleData ZONING"), "{rendered}");
}

#[tokio::test]
async fn the_same_element_names_outside_kml_stay_as_they_are() {
    let fields = "<Data name=\"ACRES\"/><SimpleData name=\"ZONING\">R2</SimpleData><SimpleField name=\"OWNER\"/>";
    for xml in [
        format!("<kml>{fields}</kml>"),
        format!("<root>{fields}</root>"),
        format!("<kml xmlns=\"urn:example:survey\">{fields}</kml>"),
        format!("<kml xmlns:k=\"http://www.opengis.net/kml/2.2\">{fields}</kml>"),
        format!(
            "<kml xmlns=\"http://www.opengis.net/kml/2.2\"><other xmlns=\"urn:example:survey\">{fields}</other></kml>"
        ),
    ] {
        let rendered = markdown(&xml).await;
        for name in ["ACRES", "ZONING", "OWNER"] {
            assert!(!rendered.contains(name), "{xml}\n{name:?} leaked into:\n{rendered}");
        }
    }
}

#[tokio::test]
async fn a_namespace_declaration_ends_with_its_element() {
    for foreign in [
        "<other xmlns=\"urn:example:survey\"><item/></other>",
        "<other xmlns=\"urn:example:survey\"/>",
    ] {
        let rendered = markdown(&format!(
            "<kml xmlns=\"http://www.opengis.net/kml/2.2\">{foreign}<Data name=\"ACRES\"/></kml>"
        ))
        .await;
        assert!(rendered.contains("Data ACRES"), "after {foreign}:\n{rendered}");
    }
    // A KML namespace declared by one element does not reach its sibling.
    for kml_element in [
        "<a xmlns=\"http://www.opengis.net/kml/2.2\"><b/></a>",
        "<a xmlns=\"http://www.opengis.net/kml/2.2\"/>",
    ] {
        let rendered = markdown(&format!("<root>{kml_element}<Data name=\"ACRES\"/></root>")).await;
        assert!(!rendered.contains("ACRES"), "after {kml_element}:\n{rendered}");
    }
}

#[tokio::test]
async fn only_the_name_of_the_three_field_elements_is_added() {
    let rendered = markdown(
        "<kml xmlns=\"http://www.opengis.net/kml/2.2\"><Schema name=\"Parcels\" id=\"sch1\">\
         <SimpleField name=\"OWNER\" type=\"string\" uom=\"urn:m\" id=\"f1\"/></Schema>\
         <Style id=\"st1\" targetId=\"t9\"/><gx name=\"Track9\"/>\
         <Data name=\"ACRES\" id=\"d7\"><displayName>Lot area</displayName></Data></kml>",
    )
    .await;
    assert!(rendered.contains("SimpleField OWNER\n"), "{rendered}");
    assert!(rendered.contains("Data ACRES\n"), "{rendered}");
    for absent in ["Parcels", "sch1", "string", "urn:m", "f1", "st1", "t9", "Track9", "d7"] {
        assert!(!rendered.contains(absent), "{absent:?} leaked into:\n{rendered}");
    }
}

#[tokio::test]
async fn plain_output_and_document_structure_do_not_change() {
    let kml = parcel(KML_NAMESPACES[0]);
    let plain = extract(kml.as_bytes(), KML_MIME, OutputFormat::Plain).await;
    for line in [
        "SimpleData (name: OWNER)",
        "Data (name: ACRES)",
        "SimpleField (name: ZONING, type: string)",
    ] {
        assert!(plain.contains(line), "plain output lost {line:?}:\n{plain}");
    }
    assert!(!plain.contains("xberg:"), "{plain}");

    let config = ExtractionConfig {
        include_document_structure: true,
        use_cache: false,
        ..ExtractionConfig::default()
    };
    let result = extract_bytes_document(kml.as_bytes(), KML_MIME, &config)
        .await
        .expect("extraction with structure must succeed");
    let structure = result.document.as_ref().expect("document structure");
    let keys = structure
        .nodes
        .iter()
        .filter_map(|node| node.attributes.as_ref())
        .flat_map(|attributes| attributes.keys())
        .collect::<Vec<_>>();
    assert!(keys.iter().any(|key| key.as_str() == "name"), "{keys:?}");
    assert!(keys.iter().all(|key| !key.starts_with("xberg:")), "{keys:?}");
}
