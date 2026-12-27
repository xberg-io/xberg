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
        digest: "ea3b9ac31abf263d8e6c60a1e6f9154762c31e315102e2b0e0af0536142dc2c5",
    },
    Case {
        fixture: "docx/docx_tables.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 6,
        images: 0,
        tables: 3,
        pages: 1,
        digest: "ea3b9ac31abf263d8e6c60a1e6f9154762c31e315102e2b0e0af0536142dc2c5",
    },
    Case {
        fixture: "docx/docx_tables.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 6,
        images: 0,
        tables: 3,
        pages: 1,
        digest: "621140e9c28d0d09314071d8e2813ab40515e9b4a7c9b61f088c4f34ff57d998",
    },
    Case {
        fixture: "docx/docx_tables.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 6,
        images: 0,
        tables: 3,
        pages: 1,
        digest: "ea3b9ac31abf263d8e6c60a1e6f9154762c31e315102e2b0e0af0536142dc2c5",
    },
    Case {
        fixture: "docx/word_tables.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 11,
        images: 0,
        tables: 5,
        pages: 1,
        digest: "1c50bbd7e9c57db3f36ded4abc5f5ffa36c027ac876704a7e609a4cb1fc68302",
    },
    Case {
        fixture: "docx/word_tables.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 11,
        images: 0,
        tables: 5,
        pages: 1,
        digest: "1c50bbd7e9c57db3f36ded4abc5f5ffa36c027ac876704a7e609a4cb1fc68302",
    },
    Case {
        fixture: "docx/word_tables.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 11,
        images: 0,
        tables: 5,
        pages: 1,
        digest: "0cb0b226a855a12f3c40c762f30310b404597e6d3e66bf2cca1bfb7b7c6fc834",
    },
    Case {
        fixture: "docx/word_tables.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 11,
        images: 0,
        tables: 5,
        pages: 1,
        digest: "1c50bbd7e9c57db3f36ded4abc5f5ffa36c027ac876704a7e609a4cb1fc68302",
    },
    Case {
        fixture: "docx/quarterly_operations_report.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 16,
        images: 0,
        tables: 1,
        pages: 1,
        digest: "a1e5868c11bb6d230a5a1ffac8c452742beafc5505eed1d36de630c1cb55bb22",
    },
    Case {
        fixture: "docx/quarterly_operations_report.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 16,
        images: 0,
        tables: 1,
        pages: 1,
        digest: "a1e5868c11bb6d230a5a1ffac8c452742beafc5505eed1d36de630c1cb55bb22",
    },
    Case {
        fixture: "docx/quarterly_operations_report.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 16,
        images: 0,
        tables: 1,
        pages: 1,
        digest: "015fd00642c06600af08ccf8ebd1db36d1faa1be0018e312bd620ee7d6dfa309",
    },
    Case {
        fixture: "docx/quarterly_operations_report.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 16,
        images: 0,
        tables: 1,
        pages: 1,
        digest: "a1e5868c11bb6d230a5a1ffac8c452742beafc5505eed1d36de630c1cb55bb22",
    },
    Case {
        fixture: "docx/budget_fy2027_memo.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 22,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "4b180839087dd6e04b2fe9ede87db0d6e580d9e0395cabc22a0e4246eb3fac6f",
    },
    Case {
        fixture: "docx/budget_fy2027_memo.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 22,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "4b180839087dd6e04b2fe9ede87db0d6e580d9e0395cabc22a0e4246eb3fac6f",
    },
    Case {
        fixture: "docx/budget_fy2027_memo.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 22,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "a78b6b27e017017eff11a00c263198737a81a0371e6273aee895327f0c361ac2",
    },
    Case {
        fixture: "docx/budget_fy2027_memo.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 22,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "4b180839087dd6e04b2fe9ede87db0d6e580d9e0395cabc22a0e4246eb3fac6f",
    },
    Case {
        fixture: "docx/sample_document.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 39,
        images: 1,
        tables: 1,
        pages: 2,
        digest: "8f2a5f661f5a50c7e44482a8b777a71dba92e62ec8c5a97942976b04551cc9bc",
    },
    Case {
        fixture: "docx/sample_document.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 39,
        images: 1,
        tables: 1,
        pages: 2,
        digest: "7ed31dff16de10c111ff553d35b80285ad23564f4bfadac503ccd181c22886cd",
    },
    Case {
        fixture: "docx/sample_document.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 39,
        images: 1,
        tables: 1,
        pages: 2,
        digest: "24e5aba4642c28d57758d7893d4f2ffb299a4d671099becd7377d63acdeed62b",
    },
    Case {
        fixture: "docx/sample_document.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 39,
        images: 1,
        tables: 1,
        pages: 2,
        digest: "7ed31dff16de10c111ff553d35b80285ad23564f4bfadac503ccd181c22886cd",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 7,
        images: 3,
        tables: 0,
        pages: 1,
        digest: "6905e91e811c960ca46fc5a938f7670762962a7068cb7afd67eeb422d5eeeadf",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 7,
        images: 3,
        tables: 0,
        pages: 1,
        digest: "ad06b9eb4e32fd3d6b5ab70b44c8b0e12bee483f248ce69b5117a050381cd6fd",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 7,
        images: 3,
        tables: 0,
        pages: 1,
        digest: "05d324c88f6430f263bc4034d1cc50de90ed77fe91c6449aaea9928c1ca218fc",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 7,
        images: 3,
        tables: 0,
        pages: 1,
        digest: "ad06b9eb4e32fd3d6b5ab70b44c8b0e12bee483f248ce69b5117a050381cd6fd",
    },
    Case {
        fixture: "docx/extraction_test.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 20,
        images: 0,
        tables: 2,
        pages: 1,
        digest: "7d94103c436cd407900a64e87eb539426c393d6eabe94163ca93eae7a0f44002",
    },
    Case {
        fixture: "docx/extraction_test.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 20,
        images: 0,
        tables: 2,
        pages: 1,
        digest: "7d94103c436cd407900a64e87eb539426c393d6eabe94163ca93eae7a0f44002",
    },
    Case {
        fixture: "docx/extraction_test.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 20,
        images: 0,
        tables: 2,
        pages: 1,
        digest: "4fb28341b965e4e8aa67b400b3e773511fecb42e0165043523c11f4d1a19ea4c",
    },
    Case {
        fixture: "docx/extraction_test.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 20,
        images: 0,
        tables: 2,
        pages: 1,
        digest: "7d94103c436cd407900a64e87eb539426c393d6eabe94163ca93eae7a0f44002",
    },
    Case {
        fixture: "docx/lorem_ipsum.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 5,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "3ac49398e74e7041172d63d78952473fe46db7211c99cc7e4915414745e11134",
    },
    Case {
        fixture: "docx/lorem_ipsum.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 5,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "3ac49398e74e7041172d63d78952473fe46db7211c99cc7e4915414745e11134",
    },
    Case {
        fixture: "docx/lorem_ipsum.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 5,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "3ac49398e74e7041172d63d78952473fe46db7211c99cc7e4915414745e11134",
    },
    Case {
        fixture: "docx/lorem_ipsum.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 5,
        images: 0,
        tables: 0,
        pages: 1,
        digest: "3ac49398e74e7041172d63d78952473fe46db7211c99cc7e4915414745e11134",
    },
    Case {
        fixture: "docx/unit_test_lists.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 59,
        images: 0,
        tables: 0,
        pages: 2,
        digest: "744bcb6c372a9492511cd6599d0a9bf66cfcb24d2d3733378c23caccde81830c",
    },
    Case {
        fixture: "docx/unit_test_lists.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 59,
        images: 0,
        tables: 0,
        pages: 2,
        digest: "744bcb6c372a9492511cd6599d0a9bf66cfcb24d2d3733378c23caccde81830c",
    },
    Case {
        fixture: "docx/unit_test_lists.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 59,
        images: 0,
        tables: 0,
        pages: 2,
        digest: "9dfcfc0bd40c8915f37d36e7cd4e853f2a8d00b9b6617dcfb617e28cb2c1e320",
    },
    Case {
        fixture: "docx/unit_test_lists.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 59,
        images: 0,
        tables: 0,
        pages: 2,
        digest: "744bcb6c372a9492511cd6599d0a9bf66cfcb24d2d3733378c23caccde81830c",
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
        ran += 1;
        if std::env::var_os("PIN_PRINT").is_some() {
            eprintln!("PIN {context} => {}", digest(&document));
            continue;
        }
        assert_eq!(digest(&document), case.digest, "{context}: serialized document");
    }
    if ran == 0 {
        eprintln!("no DOCX fixture present; nothing pinned");
    }
}
