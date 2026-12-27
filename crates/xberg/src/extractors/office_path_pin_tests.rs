//! Pins the exact output of the office extractors that accept a file path, for the byte
//! input and the path input alike, so reading a path without an owned copy cannot change
//! what a document extracts to.

use crate::core::config::{ExtractionConfig, ImageExtractionConfig, OutputFormat};
use crate::core::mime::{LEGACY_POWERPOINT_MIME_TYPE, LEGACY_WORD_MIME_TYPE, ODP_MIME_TYPE, ODT_MIME_TYPE};
use crate::extractors::{
    doc::DocExtractor, docx::DocxExtractor, odp::OdpExtractor, odt::OdtExtractor, ppt::PptExtractor,
};
use crate::plugins::InternalDocumentExtractor;
use crate::types::internal::InternalDocument;
use std::path::PathBuf;

const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

struct Case {
    fixture: &'static str,
    mime: &'static str,
    extract_images: bool,
    elements: usize,
    images: usize,
    tables: usize,
    children: usize,
    digest: &'static str,
}

/// `value` with every object's keys in sorted order, so maps that hash per process digest the same.
fn sorted_keys(value: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(key, value)| (key, sorted_keys(value)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sorted_keys).collect()),
        other => other,
    }
}

fn digest(document: &InternalDocument) -> String {
    let value = sorted_keys(serde_json::to_value(document).expect("an extracted document serializes"));
    blake3::hash(&serde_json::to_vec(&value).expect("a JSON value serializes"))
        .to_hex()
        .to_string()
}

fn extractor_for(mime: &str) -> Box<dyn InternalDocumentExtractor> {
    match mime {
        DOCX => Box::new(DocxExtractor::new()),
        ODT_MIME_TYPE => Box::new(OdtExtractor::new()),
        ODP_MIME_TYPE => Box::new(OdpExtractor::new()),
        LEGACY_WORD_MIME_TYPE => Box::new(DocExtractor::new()),
        LEGACY_POWERPOINT_MIME_TYPE => Box::new(PptExtractor::new()),
        other => panic!("no extractor for {other}"),
    }
}

fn config(extract_images: bool) -> ExtractionConfig {
    ExtractionConfig {
        output_format: OutputFormat::Plain,
        images: extract_images.then(|| ImageExtractionConfig {
            extract_images: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

const CASES: &[Case] = &[
    Case {
        fixture: "odt/simple.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: false,
        elements: 11,
        images: 0,
        tables: 0,
        children: 0,
        digest: "0307600e88fd089a7933841dd028330a23cdaf40c3f651fad3fa3e5ec558524e",
    },
    Case {
        fixture: "odt/simple.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 11,
        images: 0,
        tables: 0,
        children: 0,
        digest: "0307600e88fd089a7933841dd028330a23cdaf40c3f651fad3fa3e5ec558524e",
    },
    Case {
        fixture: "odt/table.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: false,
        elements: 1,
        images: 0,
        tables: 1,
        children: 0,
        digest: "8676c2f790ca43b9f8d0621532948845965ab6e77baf7880bf071bf50b87ba81",
    },
    Case {
        fixture: "odt/table.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 1,
        images: 0,
        tables: 1,
        children: 0,
        digest: "8676c2f790ca43b9f8d0621532948845965ab6e77baf7880bf071bf50b87ba81",
    },
    Case {
        fixture: "odt/imageWithCaption.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: false,
        elements: 2,
        images: 1,
        tables: 0,
        children: 0,
        digest: "899b576b037e3cdfc35c68aebe39e184051a6b3839015cf04d834069c5e09ab7",
    },
    Case {
        fixture: "odt/imageWithCaption.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 2,
        images: 1,
        tables: 0,
        children: 0,
        digest: "e627abfa33fd21f5769fdbcbaee0aa2f0cdf97c79f5cf2017227f84f680c886a",
    },
    Case {
        fixture: "odt/footnote.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: false,
        elements: 3,
        images: 0,
        tables: 0,
        children: 0,
        digest: "529a902f304f4ccd6481c7da85c4aef0e733f76e226602fee7c5112e54dcafdb",
    },
    Case {
        fixture: "odt/footnote.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 3,
        images: 0,
        tables: 0,
        children: 0,
        digest: "529a902f304f4ccd6481c7da85c4aef0e733f76e226602fee7c5112e54dcafdb",
    },
    Case {
        fixture: "odp/simple_text.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: false,
        elements: 2,
        images: 0,
        tables: 0,
        children: 0,
        digest: "df4a072fbb9e6aaaea231e53484e03f6222dd1536ec38aa6d67ae2a72c57253c",
    },
    Case {
        fixture: "odp/simple_text.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: true,
        elements: 2,
        images: 0,
        tables: 0,
        children: 0,
        digest: "df4a072fbb9e6aaaea231e53484e03f6222dd1536ec38aa6d67ae2a72c57253c",
    },
    Case {
        fixture: "odp/with_table.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: false,
        elements: 3,
        images: 1,
        tables: 1,
        children: 0,
        digest: "3ae0ab38c07778fef78b66a2b178c137e78a22c89910d5f920d2ae9cff79124b",
    },
    Case {
        fixture: "odp/with_table.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: true,
        elements: 3,
        images: 1,
        tables: 1,
        children: 0,
        digest: "bb35a39d1251a7d081fcd83b2af1a10808d3625fe2b6a58f495a0fd807b4b474",
    },
    Case {
        fixture: "odp/with_images.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: false,
        elements: 581,
        images: 7,
        tables: 0,
        children: 0,
        digest: "7ad28aefc4c7476b60f66c216355523305cbc73acc49ab3c04ec4d4112ed5a60",
    },
    Case {
        fixture: "odp/with_images.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: true,
        elements: 581,
        images: 7,
        tables: 0,
        children: 0,
        digest: "8e1f68d654c5a634de7331af94970a82e97102a3088d98bf75d440f25ac13485",
    },
    Case {
        fixture: "doc/vendor_renewal_letter.doc",
        mime: "application/msword",
        extract_images: false,
        elements: 10,
        images: 0,
        tables: 0,
        children: 0,
        digest: "3840f713b93fc749f47332bf07fc6375049fe3d2c848b213b20da1e10409196c",
    },
    Case {
        fixture: "doc/vendor_renewal_letter.doc",
        mime: "application/msword",
        extract_images: true,
        elements: 10,
        images: 0,
        tables: 0,
        children: 0,
        digest: "3840f713b93fc749f47332bf07fc6375049fe3d2c848b213b20da1e10409196c",
    },
    Case {
        fixture: "doc/unit_test_lists.doc",
        mime: "application/msword",
        extract_images: false,
        elements: 58,
        images: 0,
        tables: 0,
        children: 0,
        digest: "27c15c5231fe2e3dd45f3460a576aa522f2952da9a16e56f6e62f73bcce861ae",
    },
    Case {
        fixture: "doc/unit_test_lists.doc",
        mime: "application/msword",
        extract_images: true,
        elements: 58,
        images: 0,
        tables: 0,
        children: 0,
        digest: "27c15c5231fe2e3dd45f3460a576aa522f2952da9a16e56f6e62f73bcce861ae",
    },
    Case {
        fixture: "ppt/simple.ppt",
        mime: "application/vnd.ms-powerpoint",
        extract_images: false,
        elements: 8,
        images: 0,
        tables: 0,
        children: 0,
        digest: "0aa495ca7299895f371a70df8ad63425b8b891f8d0fad733cbd58a637138ff92",
    },
    Case {
        fixture: "ppt/simple.ppt",
        mime: "application/vnd.ms-powerpoint",
        extract_images: true,
        elements: 8,
        images: 0,
        tables: 0,
        children: 0,
        digest: "0aa495ca7299895f371a70df8ad63425b8b891f8d0fad733cbd58a637138ff92",
    },
    Case {
        fixture: "docx/unit_test_headers.docx",
        mime: DOCX,
        extract_images: false,
        elements: 23,
        images: 0,
        tables: 0,
        children: 0,
        digest: "6f2a9df06e3a70e0ee5e677baa92d75b36f2a5d3eff2624df9a3b03b49218451",
    },
    Case {
        fixture: "docx/unit_test_headers.docx",
        mime: DOCX,
        extract_images: true,
        elements: 23,
        images: 0,
        tables: 0,
        children: 0,
        digest: "132feaf4dfb48f00bcba07855845278f64d3b6c0567d84f156de67b577089cfa",
    },
    Case {
        fixture: "docx/word_tables.docx",
        mime: DOCX,
        extract_images: false,
        elements: 11,
        images: 0,
        tables: 5,
        children: 0,
        digest: "0cb0b226a855a12f3c40c762f30310b404597e6d3e66bf2cca1bfb7b7c6fc834",
    },
    Case {
        fixture: "docx/word_tables.docx",
        mime: DOCX,
        extract_images: true,
        elements: 11,
        images: 0,
        tables: 5,
        children: 0,
        digest: "1c50bbd7e9c57db3f36ded4abc5f5ffa36c027ac876704a7e609a4cb1fc68302",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        mime: DOCX,
        extract_images: false,
        elements: 7,
        images: 3,
        tables: 0,
        children: 0,
        digest: "05d324c88f6430f263bc4034d1cc50de90ed77fe91c6449aaea9928c1ca218fc",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        mime: DOCX,
        extract_images: true,
        elements: 7,
        images: 3,
        tables: 0,
        children: 0,
        digest: "ad06b9eb4e32fd3d6b5ab70b44c8b0e12bee483f248ce69b5117a050381cd6fd",
    },
    Case {
        fixture: "docx/test_emf_docx.docx",
        mime: DOCX,
        extract_images: false,
        elements: 7,
        images: 3,
        tables: 0,
        children: 0,
        digest: "c900dc6dbc00279db7ff9d613734b068bcd60b0624c9748e495bfc8be766cc18",
    },
    Case {
        fixture: "docx/test_emf_docx.docx",
        mime: DOCX,
        extract_images: true,
        elements: 7,
        images: 3,
        tables: 0,
        children: 0,
        digest: "ca98da49f182c59b82ea70b3bad5e3550ce1d4fdf76194d510bd4cc1cfb4ebb9",
    },
    Case {
        fixture: "docx/textbox.docx",
        mime: DOCX,
        extract_images: false,
        elements: 18,
        images: 27,
        tables: 0,
        children: 0,
        digest: "0b215810f71b93d3a35e6d64fa05324df287bb105a8f65d532ba4839a6b4cc56",
    },
    Case {
        fixture: "docx/textbox.docx",
        mime: DOCX,
        extract_images: true,
        elements: 18,
        images: 27,
        tables: 0,
        children: 0,
        digest: "5703344126854a7e32438f818d5f4ff2c68f0f0854dbcf23ccb72524d59f3c6c",
    },
];

#[tokio::test]
async fn office_documents_extract_identically_from_bytes_and_from_a_path() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test_documents");
    let mut ran = 0usize;
    for case in CASES {
        let path = root.join(case.fixture);
        let Ok(bytes) = std::fs::read(&path) else {
            eprintln!("skipping {}: fixture absent", case.fixture);
            continue;
        };
        let extractor = extractor_for(case.mime);
        let config = config(case.extract_images);
        let from_bytes = extractor.extract_content(&bytes, case.mime, &config).await.unwrap();
        let from_batch_bytes =
            crate::core::batch_mode::with_batch_mode(extractor.extract_content(&bytes, case.mime, &config))
                .await
                .unwrap();
        let from_path = extractor.extract_path(&path, case.mime, &config).await.unwrap();
        let from_batch_path =
            crate::core::batch_mode::with_batch_mode(extractor.extract_path(&path, case.mime, &config))
                .await
                .unwrap();

        for (label, document) in [
            ("bytes", &from_bytes),
            ("batch bytes", &from_batch_bytes),
            ("path", &from_path),
            ("batch path", &from_batch_path),
        ] {
            let context = format!("{} images={} via {label}", case.fixture, case.extract_images);
            assert_eq!(document.elements.len(), case.elements, "{context}: elements");
            assert_eq!(document.images.len(), case.images, "{context}: images");
            assert_eq!(document.tables.len(), case.tables, "{context}: tables");
            assert_eq!(
                document.children.as_ref().map_or(0, Vec::len),
                case.children,
                "{context}: children"
            );
            if std::env::var_os("PIN_PRINT").is_some() {
                eprintln!("PIN {context} => {}", digest(document));
                continue;
            }
            assert_eq!(digest(document), case.digest, "{context}: serialized document");
        }
        ran += 1;
    }
    if ran == 0 {
        eprintln!("no office fixture present; nothing pinned");
    }
}
