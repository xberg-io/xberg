//! Pins the exact output of the DOCX extractor, including the per-page content it prebuilds,
//! so moving rather than copying the rendered text and tables cannot change a document.

use crate::core::config::{ExtractionConfig, ImageExtractionConfig, OutputFormat};
use crate::extractors::docx::DocxExtractor;
use crate::plugins::InternalDocumentExtractor;
use crate::types::internal::InternalDocument;
use std::path::PathBuf;

const DOCX_MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

struct Case {
    fixture: &'static str,
    output_format: OutputFormat,
    extract_images: bool,
    elements: usize,
    images: usize,
    tables: usize,
    pages: usize,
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

fn config(case_format: &OutputFormat, extract_images: bool) -> ExtractionConfig {
    ExtractionConfig {
        output_format: case_format.clone(),
        images: extract_images.then(|| ImageExtractionConfig {
            extract_images: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

const CASES: &[Case] = &[
    Case {
        fixture: "docx/docx_tables.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 6,
        images: 0,
        tables: 3,
        pages: 1,
        digest: "c565a928cb2562f5ac0ee92defd451c80074e63cdc7aaddb08853c2c8fbb162e",
    },
    Case {
        fixture: "docx/docx_tables.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 6,
        images: 0,
        tables: 3,
        pages: 1,
        digest: "c565a928cb2562f5ac0ee92defd451c80074e63cdc7aaddb08853c2c8fbb162e",
    },
    Case {
        fixture: "docx/docx_tables.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 6,
        images: 0,
        tables: 3,
        pages: 1,
        digest: "9bb4e5d33a0a59ddeb0e6a64070517774e6fde26a40151eb675a31a35c3c8324",
    },
    Case {
        fixture: "docx/docx_tables.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 6,
        images: 0,
        tables: 3,
        pages: 1,
        digest: "c565a928cb2562f5ac0ee92defd451c80074e63cdc7aaddb08853c2c8fbb162e",
    },
    Case {
        fixture: "docx/word_tables.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 11,
        images: 0,
        tables: 5,
        pages: 1,
        digest: "6ff78cbb83700be32e6ae663005a7beb2606a19ee8da07c740aa73f175c18eb8",
    },
    Case {
        fixture: "docx/word_tables.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 11,
        images: 0,
        tables: 5,
        pages: 1,
        digest: "6ff78cbb83700be32e6ae663005a7beb2606a19ee8da07c740aa73f175c18eb8",
    },
    Case {
        fixture: "docx/word_tables.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 11,
        images: 0,
        tables: 5,
        pages: 1,
        digest: "576ab2248e250e53ebf68fe0a0dbb34ba9ae884501a0d04f946c81a5bb22be5b",
    },
    Case {
        fixture: "docx/word_tables.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 11,
        images: 0,
        tables: 5,
        pages: 1,
        digest: "6ff78cbb83700be32e6ae663005a7beb2606a19ee8da07c740aa73f175c18eb8",
    },
    Case {
        fixture: "docx/quarterly_operations_report.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 16,
        images: 0,
        tables: 1,
        pages: 1,
        digest: "99d146012047558ce095cfe71cdd9133f5eccd0fc04f9eddf155b7eb3df54f30",
    },
    Case {
        fixture: "docx/quarterly_operations_report.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 16,
        images: 0,
        tables: 1,
        pages: 1,
        digest: "99d146012047558ce095cfe71cdd9133f5eccd0fc04f9eddf155b7eb3df54f30",
    },
    Case {
        fixture: "docx/quarterly_operations_report.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 16,
        images: 0,
        tables: 1,
        pages: 1,
        digest: "a2cd759db2748ef05bc6c12fc5ef3eeed6d23603ae68409e3b78998f2761a7a7",
    },
    Case {
        fixture: "docx/quarterly_operations_report.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 16,
        images: 0,
        tables: 1,
        pages: 1,
        digest: "99d146012047558ce095cfe71cdd9133f5eccd0fc04f9eddf155b7eb3df54f30",
    },
    Case {
        fixture: "docx/budget_fy2027_memo.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 22,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "1321e7636b3aef707c2067b6d717d8ba8041da9b55e3320a8ad126f6310898ed",
    },
    Case {
        fixture: "docx/budget_fy2027_memo.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 22,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "1321e7636b3aef707c2067b6d717d8ba8041da9b55e3320a8ad126f6310898ed",
    },
    Case {
        fixture: "docx/budget_fy2027_memo.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 22,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "254eaa4a07d6b0389bea838c333c66eb877c55e836c7e3007c7701e52ba2bdc6",
    },
    Case {
        fixture: "docx/budget_fy2027_memo.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 22,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "1321e7636b3aef707c2067b6d717d8ba8041da9b55e3320a8ad126f6310898ed",
    },
    Case {
        fixture: "docx/sample_document.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 39,
        images: 1,
        tables: 1,
        pages: 2,
        digest: "d2bddbbc472eb962f0e74414cd71088fba26c916ddbd9b199eac13306925671e",
    },
    Case {
        fixture: "docx/sample_document.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 39,
        images: 1,
        tables: 1,
        pages: 2,
        digest: "6d6e134144261d1a4c22d1b6dc7d00df103673382757f19b61535992677becbb",
    },
    Case {
        fixture: "docx/sample_document.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 39,
        images: 1,
        tables: 1,
        pages: 2,
        digest: "0933e70156adf17a8c45c42b13eb8f9b6a76223be8ce55b1d9ab9032edf5e33b",
    },
    Case {
        fixture: "docx/sample_document.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 39,
        images: 1,
        tables: 1,
        pages: 2,
        digest: "6d6e134144261d1a4c22d1b6dc7d00df103673382757f19b61535992677becbb",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 7,
        images: 3,
        tables: 0,
        pages: 1,
        digest: "914fed0dc29381ef2ae2e87c9412d4f86388f6b93b15bdae8c59087be94b7a0e",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 7,
        images: 3,
        tables: 0,
        pages: 1,
        digest: "f48c17803fd6e160c530b9364d01612e4dad860af815d52dbfaa8069969f97b0",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 7,
        images: 3,
        tables: 0,
        pages: 1,
        digest: "62b24f386a93f9fc1f23cab0ac7336f237593c6c086d8766a34e7a800a30e71a",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 7,
        images: 3,
        tables: 0,
        pages: 1,
        digest: "f48c17803fd6e160c530b9364d01612e4dad860af815d52dbfaa8069969f97b0",
    },
    Case {
        fixture: "docx/extraction_test.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 20,
        images: 0,
        tables: 2,
        pages: 1,
        digest: "bad42ec3fb31fad553d2dbc5338fa8eb73836afef43c63043c7aae520a6520bb",
    },
    Case {
        fixture: "docx/extraction_test.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 20,
        images: 0,
        tables: 2,
        pages: 1,
        digest: "bad42ec3fb31fad553d2dbc5338fa8eb73836afef43c63043c7aae520a6520bb",
    },
    Case {
        fixture: "docx/extraction_test.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 20,
        images: 0,
        tables: 2,
        pages: 1,
        digest: "5279c24400e85e6ff0dfb5bdd436cfe2d02daefa71e9e57b65ab445a1737bdc7",
    },
    Case {
        fixture: "docx/extraction_test.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 20,
        images: 0,
        tables: 2,
        pages: 1,
        digest: "bad42ec3fb31fad553d2dbc5338fa8eb73836afef43c63043c7aae520a6520bb",
    },
    Case {
        fixture: "docx/lorem_ipsum.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 5,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "8530c9e65d3e5147c1f3909ff2a8eee68d8ea65c9c53acf9c77c49986e9b7ab1",
    },
    Case {
        fixture: "docx/lorem_ipsum.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 5,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "8530c9e65d3e5147c1f3909ff2a8eee68d8ea65c9c53acf9c77c49986e9b7ab1",
    },
    Case {
        fixture: "docx/lorem_ipsum.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 5,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "8530c9e65d3e5147c1f3909ff2a8eee68d8ea65c9c53acf9c77c49986e9b7ab1",
    },
    Case {
        fixture: "docx/lorem_ipsum.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 5,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "8530c9e65d3e5147c1f3909ff2a8eee68d8ea65c9c53acf9c77c49986e9b7ab1",
    },
    Case {
        fixture: "docx/unit_test_lists.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 59,
        images: 0,
        tables: 0,
        pages: 2,
        digest: "75394b56db5d5c7789c76f03c2957ce8fa4869e3948803e7f5850a8a0c6de2f1",
    },
    Case {
        fixture: "docx/unit_test_lists.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 59,
        images: 0,
        tables: 0,
        pages: 2,
        digest: "75394b56db5d5c7789c76f03c2957ce8fa4869e3948803e7f5850a8a0c6de2f1",
    },
    Case {
        fixture: "docx/unit_test_lists.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 59,
        images: 0,
        tables: 0,
        pages: 2,
        digest: "2b080e1a661c103ca92fdaa8b769e22e20f7e4508a1b74b5f5c8cc86b36b7d45",
    },
    Case {
        fixture: "docx/unit_test_lists.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 59,
        images: 0,
        tables: 0,
        pages: 2,
        digest: "75394b56db5d5c7789c76f03c2957ce8fa4869e3948803e7f5850a8a0c6de2f1",
    },
];

#[tokio::test]
async fn docx_documents_extract_to_pinned_output() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test_documents");
    let mut ran = 0usize;
    for case in CASES {
        let Ok(bytes) = std::fs::read(root.join(case.fixture)) else {
            eprintln!("skipping {}: fixture absent", case.fixture);
            continue;
        };
        let config = config(&case.output_format, case.extract_images);
        let document = DocxExtractor::new()
            .extract_content(&bytes, DOCX_MIME, &config)
            .await
            .unwrap();
        let context = format!(
            "{} {:?} images={}",
            case.fixture, case.output_format, case.extract_images
        );
        assert_eq!(document.elements.len(), case.elements, "{context}: elements");
        assert_eq!(document.images.len(), case.images, "{context}: images");
        assert_eq!(document.tables.len(), case.tables, "{context}: tables");
        assert_eq!(
            document.prebuilt_pages.as_ref().map_or(0, Vec::len),
            case.pages,
            "{context}: pages"
        );
        assert_eq!(digest(&document), case.digest, "{context}: serialized document");
        ran += 1;
    }
    if ran == 0 {
        eprintln!("no DOCX fixture present; nothing pinned");
    }
}
