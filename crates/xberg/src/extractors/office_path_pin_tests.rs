//! Pins the exact output of the office extractors that accept a file path, for the byte
//! input and the path input alike, so reading a path without an owned copy cannot change
//! what a document extracts to.

use crate::core::config::{ExtractionConfig, ImageExtractionConfig};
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
        digest: "7aa5edb3f3ef69684023ece7eaf89940e9e9631b71e740d5ce0bfb8122d6b468",
    },
    Case {
        fixture: "odt/table.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 1,
        images: 0,
        tables: 1,
        children: 0,
        digest: "7aa5edb3f3ef69684023ece7eaf89940e9e9631b71e740d5ce0bfb8122d6b468",
    },
    Case {
        fixture: "odt/imageWithCaption.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: false,
        elements: 2,
        images: 1,
        tables: 0,
        children: 0,
        digest: "2e0a54c64331dea6556f863141adf33eabb24cd034662d0dbeaac6b0e0e2469e",
    },
    Case {
        fixture: "odt/imageWithCaption.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 2,
        images: 1,
        tables: 0,
        children: 0,
        digest: "6129020537f67eb7241cfbbc80d12bd533dc972810f939b631ac7312d2d99650",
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
        digest: "5723ceb43c05619050cba2fa909280c9d2e19dd07477fea5c6e730dec6ed488b",
    },
    Case {
        fixture: "odp/with_table.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: true,
        elements: 3,
        images: 1,
        tables: 1,
        children: 0,
        digest: "0eae1b53d2fdc79e8fee1e8f4f4e8319a0c191d06135b350297dcb9e6ce5141b",
    },
    Case {
        fixture: "odp/with_images.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: false,
        elements: 461,
        images: 7,
        tables: 0,
        children: 0,
        digest: "ce35d232a320741e8e2f1f035945959f17bd883580e8e6a3476ba2da270a73ac",
    },
    Case {
        fixture: "odp/with_images.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: true,
        elements: 461,
        images: 7,
        tables: 0,
        children: 0,
        digest: "ea494b387e606a4e6d9e03cef4897c24d9eb9aef5b1e2da449d05a8655fc5794",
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
        digest: "167ae18f7ec845fecd8ddf617095948790adcecee798c94e185f6c40e334ad6d",
    },
    Case {
        fixture: "docx/word_tables.docx",
        mime: DOCX,
        extract_images: true,
        elements: 11,
        images: 0,
        tables: 5,
        children: 0,
        digest: "46349feea6c010efa465ee600437f55cab04f4493dce98bc8d3afc6e7f404f7e",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        mime: DOCX,
        extract_images: false,
        elements: 7,
        images: 3,
        tables: 0,
        children: 0,
        digest: "62b24f386a93f9fc1f23cab0ac7336f237593c6c086d8766a34e7a800a30e71a",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        mime: DOCX,
        extract_images: true,
        elements: 7,
        images: 3,
        tables: 0,
        children: 0,
        digest: "f48c17803fd6e160c530b9364d01612e4dad860af815d52dbfaa8069969f97b0",
    },
    Case {
        fixture: "docx/test_emf_docx.docx",
        mime: DOCX,
        extract_images: false,
        elements: 7,
        images: 3,
        tables: 0,
        children: 0,
        digest: "2cf6518809067c26e2a58e93db7eda9608da679419b308cf16812e1940f7679a",
    },
    Case {
        fixture: "docx/test_emf_docx.docx",
        mime: DOCX,
        extract_images: true,
        elements: 7,
        images: 3,
        tables: 0,
        children: 0,
        digest: "2c1d72170a1aa6b251e07ec74c200e7e6913e5621ba6072f12a940e7595d49f3",
    },
    Case {
        fixture: "docx/textbox.docx",
        mime: DOCX,
        extract_images: false,
        elements: 18,
        images: 27,
        tables: 0,
        children: 0,
        digest: "55beccae98fc6bd3f41e12f708f44def62e6f93a9831976d1f39a7ba3f8a89f8",
    },
    Case {
        fixture: "docx/textbox.docx",
        mime: DOCX,
        extract_images: true,
        elements: 18,
        images: 27,
        tables: 0,
        children: 0,
        digest: "4e6813e8db7ff4331cf98df09e520237c61ccf165bb92012f6c0f3af7fb5b10a",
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
            assert_eq!(digest(document), case.digest, "{context}: serialized document");
        }
        ran += 1;
    }
    if ran == 0 {
        eprintln!("no office fixture present; nothing pinned");
    }
}
