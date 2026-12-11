//! Pins the exact output of the office extractors that accept a file path, for the byte
//! input and the path input alike, so reading a path without an owned copy cannot change
//! what a document extracts to.

use crate::core::config::{ExtractionConfig, ImageExtractionConfig};
use crate::core::mime::{LEGACY_POWERPOINT_MIME_TYPE, LEGACY_WORD_MIME_TYPE, ODP_MIME_TYPE, ODT_MIME_TYPE};
use crate::extractors::{doc::DocExtractor, odp::OdpExtractor, odt::OdtExtractor, ppt::PptExtractor};
use crate::plugins::InternalDocumentExtractor;
use crate::types::internal::InternalDocument;
use std::path::PathBuf;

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

fn digest(document: &InternalDocument) -> String {
    let json = serde_json::to_vec(document).expect("an extracted document serializes");
    blake3::hash(&json).to_hex().to_string()
}

fn extractor_for(mime: &str) -> Box<dyn InternalDocumentExtractor> {
    match mime {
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
        digest: "cf5042253d6aef1eef24acc2969aa22c0b6b36171b03b70b409486e4cd9651c2",
    },
    Case {
        fixture: "odt/simple.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 11,
        images: 0,
        tables: 0,
        children: 0,
        digest: "cf5042253d6aef1eef24acc2969aa22c0b6b36171b03b70b409486e4cd9651c2",
    },
    Case {
        fixture: "odt/table.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: false,
        elements: 1,
        images: 0,
        tables: 1,
        children: 0,
        digest: "8ffabb95627e056dc741204c90b631fcaf55fef27cffa73df2ed4af2f8bdcaf2",
    },
    Case {
        fixture: "odt/table.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 1,
        images: 0,
        tables: 1,
        children: 0,
        digest: "8ffabb95627e056dc741204c90b631fcaf55fef27cffa73df2ed4af2f8bdcaf2",
    },
    Case {
        fixture: "odt/imageWithCaption.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: false,
        elements: 2,
        images: 1,
        tables: 0,
        children: 0,
        digest: "6eb338f873e4b7a2e63c209d4fb841fd2433915e79c623a1c9c457924baa3952",
    },
    Case {
        fixture: "odt/imageWithCaption.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 2,
        images: 1,
        tables: 0,
        children: 0,
        digest: "6eb338f873e4b7a2e63c209d4fb841fd2433915e79c623a1c9c457924baa3952",
    },
    Case {
        fixture: "odt/footnote.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: false,
        elements: 3,
        images: 0,
        tables: 0,
        children: 0,
        digest: "7be1f8f829b84ead54df605a3e9ee597ede07519a44001714de64573823651c3",
    },
    Case {
        fixture: "odt/footnote.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 3,
        images: 0,
        tables: 0,
        children: 0,
        digest: "7be1f8f829b84ead54df605a3e9ee597ede07519a44001714de64573823651c3",
    },
    Case {
        fixture: "odp/simple_text.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: false,
        elements: 2,
        images: 0,
        tables: 0,
        children: 0,
        digest: "f16d724ed23403792bf633b0299c8ed1c27a480d1d384215ef34c7161a3fec75",
    },
    Case {
        fixture: "odp/simple_text.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: true,
        elements: 2,
        images: 0,
        tables: 0,
        children: 0,
        digest: "f16d724ed23403792bf633b0299c8ed1c27a480d1d384215ef34c7161a3fec75",
    },
    Case {
        fixture: "odp/with_table.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: false,
        elements: 3,
        images: 1,
        tables: 1,
        children: 0,
        digest: "12ca17adbe4b6d786ca0a4e1108ccb03ef2c9ecb2ba071759373d99d1cb3273e",
    },
    Case {
        fixture: "odp/with_table.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: true,
        elements: 3,
        images: 1,
        tables: 1,
        children: 0,
        digest: "12ca17adbe4b6d786ca0a4e1108ccb03ef2c9ecb2ba071759373d99d1cb3273e",
    },
    Case {
        fixture: "odp/with_images.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: false,
        elements: 461,
        images: 7,
        tables: 0,
        children: 0,
        digest: "fde2388edb1be9bbed059351bdc269b4da0fc76c1a3c4d4181918c0f69c60d52",
    },
    Case {
        fixture: "odp/with_images.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: true,
        elements: 461,
        images: 7,
        tables: 0,
        children: 0,
        digest: "fde2388edb1be9bbed059351bdc269b4da0fc76c1a3c4d4181918c0f69c60d52",
    },
    Case {
        fixture: "doc/vendor_renewal_letter.doc",
        mime: "application/msword",
        extract_images: false,
        elements: 10,
        images: 0,
        tables: 0,
        children: 0,
        digest: "8884d0cb56f49620b41858ae7a7da7d4065ec3d9fe4748eb34310b99dea76a0b",
    },
    Case {
        fixture: "doc/vendor_renewal_letter.doc",
        mime: "application/msword",
        extract_images: true,
        elements: 10,
        images: 0,
        tables: 0,
        children: 0,
        digest: "8884d0cb56f49620b41858ae7a7da7d4065ec3d9fe4748eb34310b99dea76a0b",
    },
    Case {
        fixture: "doc/unit_test_lists.doc",
        mime: "application/msword",
        extract_images: false,
        elements: 58,
        images: 0,
        tables: 0,
        children: 0,
        digest: "626b89330e4c737b0234902cdad570992109fda1be6601f3ba73f72f4adf3d61",
    },
    Case {
        fixture: "doc/unit_test_lists.doc",
        mime: "application/msword",
        extract_images: true,
        elements: 58,
        images: 0,
        tables: 0,
        children: 0,
        digest: "626b89330e4c737b0234902cdad570992109fda1be6601f3ba73f72f4adf3d61",
    },
    Case {
        fixture: "ppt/simple.ppt",
        mime: "application/vnd.ms-powerpoint",
        extract_images: false,
        elements: 8,
        images: 0,
        tables: 0,
        children: 0,
        digest: "db17b8a3aca34577b7b614731ede79e23fa442c3273bc82ca46ac47021e2ca09",
    },
    Case {
        fixture: "ppt/simple.ppt",
        mime: "application/vnd.ms-powerpoint",
        extract_images: true,
        elements: 8,
        images: 0,
        tables: 0,
        children: 0,
        digest: "db17b8a3aca34577b7b614731ede79e23fa442c3273bc82ca46ac47021e2ca09",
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
