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
        digest: "408419fc35ff1f1953e34293f81ac393aa349d7902e5935ce29d6476be4e7870",
    },
    Case {
        fixture: "odt/simple.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 11,
        images: 0,
        tables: 0,
        children: 0,
        digest: "408419fc35ff1f1953e34293f81ac393aa349d7902e5935ce29d6476be4e7870",
    },
    Case {
        fixture: "odt/table.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: false,
        elements: 1,
        images: 0,
        tables: 1,
        children: 0,
        digest: "1fb0608f700f293e8a2b687a7b0ccb2039044b69701f1af20129990596bd3595",
    },
    Case {
        fixture: "odt/table.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 1,
        images: 0,
        tables: 1,
        children: 0,
        digest: "1fb0608f700f293e8a2b687a7b0ccb2039044b69701f1af20129990596bd3595",
    },
    Case {
        fixture: "odt/imageWithCaption.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: false,
        elements: 2,
        images: 1,
        tables: 0,
        children: 0,
        digest: "611a5e23b81bca04e742a677f1e4b0e31906206bec7929633e618ca61f8f54f7",
    },
    Case {
        fixture: "odt/imageWithCaption.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 2,
        images: 1,
        tables: 0,
        children: 0,
        digest: "71f08c4977e680c07033d31952ef8245d599d26fc78f93002dd67c162897cbeb",
    },
    Case {
        fixture: "odt/footnote.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: false,
        elements: 3,
        images: 0,
        tables: 0,
        children: 0,
        digest: "413f86481ebe4b49b36760ff4247d77f19b400a60c778ec8dc8cf4f0ecb4d89f",
    },
    Case {
        fixture: "odt/footnote.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 3,
        images: 0,
        tables: 0,
        children: 0,
        digest: "413f86481ebe4b49b36760ff4247d77f19b400a60c778ec8dc8cf4f0ecb4d89f",
    },
    Case {
        fixture: "odp/simple_text.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: false,
        elements: 2,
        images: 0,
        tables: 0,
        children: 0,
        digest: "417d8fc25cc29ff18cc5dbb5da053a24077a5c7e7b2752f73c1a64d0642698dd",
    },
    Case {
        fixture: "odp/simple_text.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: true,
        elements: 2,
        images: 0,
        tables: 0,
        children: 0,
        digest: "417d8fc25cc29ff18cc5dbb5da053a24077a5c7e7b2752f73c1a64d0642698dd",
    },
    Case {
        fixture: "odp/with_table.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: false,
        elements: 3,
        images: 1,
        tables: 1,
        children: 0,
        digest: "c95aeebb0008fc8986a1628715d2c7e3b19f74f842e3bf25fc12e3e497ea35bf",
    },
    Case {
        fixture: "odp/with_table.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: true,
        elements: 3,
        images: 1,
        tables: 1,
        children: 0,
        digest: "5da77a43946702487293b6e99e73aad714ed514358b5b893972f087d83207c0f",
    },
    Case {
        fixture: "odp/with_images.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: false,
        elements: 461,
        images: 7,
        tables: 0,
        children: 0,
        digest: "ab941f30a01c38f395ba1ff5f813556a9bd63a4bd4c69d6d4358290316fc7470",
    },
    Case {
        fixture: "odp/with_images.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: true,
        elements: 461,
        images: 7,
        tables: 0,
        children: 0,
        digest: "e9b99bdf198d76aa6f05f1d127efa97ec58e5e46b7d514ed41dd3de5e5406286",
    },
    Case {
        fixture: "doc/vendor_renewal_letter.doc",
        mime: "application/msword",
        extract_images: false,
        elements: 10,
        images: 0,
        tables: 0,
        children: 0,
        digest: "6cf4a4efb7c10d3fb209e6d442a31669a0f566e222a015e4cc8b26d4dd43b3bc",
    },
    Case {
        fixture: "doc/vendor_renewal_letter.doc",
        mime: "application/msword",
        extract_images: true,
        elements: 10,
        images: 0,
        tables: 0,
        children: 0,
        digest: "6cf4a4efb7c10d3fb209e6d442a31669a0f566e222a015e4cc8b26d4dd43b3bc",
    },
    Case {
        fixture: "doc/unit_test_lists.doc",
        mime: "application/msword",
        extract_images: false,
        elements: 58,
        images: 0,
        tables: 0,
        children: 0,
        digest: "dd1d688b1af7690efd0f8bb59f926d88e378c26b345826ee92f68e2b0c152281",
    },
    Case {
        fixture: "doc/unit_test_lists.doc",
        mime: "application/msword",
        extract_images: true,
        elements: 58,
        images: 0,
        tables: 0,
        children: 0,
        digest: "dd1d688b1af7690efd0f8bb59f926d88e378c26b345826ee92f68e2b0c152281",
    },
    Case {
        fixture: "ppt/simple.ppt",
        mime: "application/vnd.ms-powerpoint",
        extract_images: false,
        elements: 8,
        images: 0,
        tables: 0,
        children: 0,
        digest: "e04f265535ab43199ce6239db91c3c6100658c64ba11c66d0160418c93614527",
    },
    Case {
        fixture: "ppt/simple.ppt",
        mime: "application/vnd.ms-powerpoint",
        extract_images: true,
        elements: 8,
        images: 0,
        tables: 0,
        children: 0,
        digest: "e04f265535ab43199ce6239db91c3c6100658c64ba11c66d0160418c93614527",
    },
    Case {
        fixture: "docx/unit_test_headers.docx",
        mime: DOCX,
        extract_images: false,
        elements: 23,
        images: 0,
        tables: 0,
        children: 0,
        digest: "639130b7b1c39d8078fd65e8899d7dfad30336dd09807e11e961fcbfc9866dee",
    },
    Case {
        fixture: "docx/unit_test_headers.docx",
        mime: DOCX,
        extract_images: true,
        elements: 23,
        images: 0,
        tables: 0,
        children: 0,
        digest: "b3ae44921cd6923c5e7232a37cebbb79c2bd16f05d0527acf1c24a04c8a1b388",
    },
    Case {
        fixture: "docx/word_tables.docx",
        mime: DOCX,
        extract_images: false,
        elements: 11,
        images: 0,
        tables: 5,
        children: 0,
        digest: "1483c671e6bc398e47f6d7fdfd921bbdcb70849f1bf638c9bd6a6a03f28c4157",
    },
    Case {
        fixture: "docx/word_tables.docx",
        mime: DOCX,
        extract_images: true,
        elements: 11,
        images: 0,
        tables: 5,
        children: 0,
        digest: "dfc19887d6da41099ea53551e22190ad2d759522f82a41b968c344516d744e02",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        mime: DOCX,
        extract_images: false,
        elements: 7,
        images: 3,
        tables: 0,
        children: 0,
        digest: "36940f8fe011674f88c1e3aa1a01fa582bd38dfa310a97a270c4def8137db864",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        mime: DOCX,
        extract_images: true,
        elements: 7,
        images: 3,
        tables: 0,
        children: 0,
        digest: "94fb1d255ea1ee29e0b69bcbdd01dd16b4d9574964ba4dfe0984a9dacbeff4a6",
    },
    Case {
        fixture: "docx/test_emf_docx.docx",
        mime: DOCX,
        extract_images: false,
        elements: 7,
        images: 3,
        tables: 0,
        children: 0,
        digest: "f6956a71f51af20cf0d49294b83b4db06c201e64987c99b409a7dd7218fa3589",
    },
    Case {
        fixture: "docx/test_emf_docx.docx",
        mime: DOCX,
        extract_images: true,
        elements: 7,
        images: 3,
        tables: 0,
        children: 0,
        digest: "605b05beb9d6a15d14f7287613367d2fa46a667f7e0c5af35ed561aff0cdecaf",
    },
    Case {
        fixture: "docx/textbox.docx",
        mime: DOCX,
        extract_images: false,
        elements: 18,
        images: 27,
        tables: 0,
        children: 0,
        digest: "0e21360c40cdec4dc4317c407d4f768c31e90fb355d4b73b3f7ccca15f823623",
    },
    Case {
        fixture: "docx/textbox.docx",
        mime: DOCX,
        extract_images: true,
        elements: 18,
        images: 27,
        tables: 0,
        children: 0,
        digest: "4e0cf8aab6e62fda77d299a93389d644e8ca60c070ee29e8cdde9cab30ac2153",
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
