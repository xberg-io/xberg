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
        digest: "695f53c0cc1c05048565393e36f1c21897f4d3cd20cdcc8dc2c71f2d0f1ad2ff",
    },
    Case {
        fixture: "docx/docx_tables.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 6,
        images: 0,
        tables: 3,
        pages: 1,
        digest: "695f53c0cc1c05048565393e36f1c21897f4d3cd20cdcc8dc2c71f2d0f1ad2ff",
    },
    Case {
        fixture: "docx/docx_tables.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 6,
        images: 0,
        tables: 3,
        pages: 1,
        digest: "8da8cbc7e29d91cca691acd7a2d7eadfec21353941feb9f0d60fa36812f963f3",
    },
    Case {
        fixture: "docx/docx_tables.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 6,
        images: 0,
        tables: 3,
        pages: 1,
        digest: "695f53c0cc1c05048565393e36f1c21897f4d3cd20cdcc8dc2c71f2d0f1ad2ff",
    },
    Case {
        fixture: "docx/word_tables.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 11,
        images: 0,
        tables: 5,
        pages: 1,
        digest: "dfc19887d6da41099ea53551e22190ad2d759522f82a41b968c344516d744e02",
    },
    Case {
        fixture: "docx/word_tables.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 11,
        images: 0,
        tables: 5,
        pages: 1,
        digest: "dfc19887d6da41099ea53551e22190ad2d759522f82a41b968c344516d744e02",
    },
    Case {
        fixture: "docx/word_tables.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 11,
        images: 0,
        tables: 5,
        pages: 1,
        digest: "1483c671e6bc398e47f6d7fdfd921bbdcb70849f1bf638c9bd6a6a03f28c4157",
    },
    Case {
        fixture: "docx/word_tables.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 11,
        images: 0,
        tables: 5,
        pages: 1,
        digest: "dfc19887d6da41099ea53551e22190ad2d759522f82a41b968c344516d744e02",
    },
    Case {
        fixture: "docx/quarterly_operations_report.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 16,
        images: 0,
        tables: 1,
        pages: 1,
        digest: "56eecc0396d11ac0a5bf278afe0c697f4df41ee39ac186d1f281d387f9282148",
    },
    Case {
        fixture: "docx/quarterly_operations_report.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 16,
        images: 0,
        tables: 1,
        pages: 1,
        digest: "56eecc0396d11ac0a5bf278afe0c697f4df41ee39ac186d1f281d387f9282148",
    },
    Case {
        fixture: "docx/quarterly_operations_report.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 16,
        images: 0,
        tables: 1,
        pages: 1,
        digest: "43f122baafe5fe7ec4e71ffe626a26f3f20a9778ce0782c244759e7840a75e5e",
    },
    Case {
        fixture: "docx/quarterly_operations_report.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 16,
        images: 0,
        tables: 1,
        pages: 1,
        digest: "56eecc0396d11ac0a5bf278afe0c697f4df41ee39ac186d1f281d387f9282148",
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
        digest: "ab0a64228e674e17a026a6360282871ef5f96f9854de10862051daeba295db18",
    },
    Case {
        fixture: "docx/sample_document.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 39,
        images: 1,
        tables: 1,
        pages: 2,
        digest: "1f78e00b7d9e8066b4f604ff02dd5315692147b2e182884e6ab76865e37c5d28",
    },
    Case {
        fixture: "docx/sample_document.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 39,
        images: 1,
        tables: 1,
        pages: 2,
        digest: "8d016a6d02ff47658936cdf2d111227c83456d957d59a5492d60ebe4115428d2",
    },
    Case {
        fixture: "docx/sample_document.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 39,
        images: 1,
        tables: 1,
        pages: 2,
        digest: "1f78e00b7d9e8066b4f604ff02dd5315692147b2e182884e6ab76865e37c5d28",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 7,
        images: 3,
        tables: 0,
        pages: 1,
        digest: "4dfef86639df42e13abb71dfab82e5fb5d49eddca1a1cacf54a31b2c8892a685",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 7,
        images: 3,
        tables: 0,
        pages: 1,
        digest: "94fb1d255ea1ee29e0b69bcbdd01dd16b4d9574964ba4dfe0984a9dacbeff4a6",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 7,
        images: 3,
        tables: 0,
        pages: 1,
        digest: "2320010a9bc5b2185a1d2a13be0ebe8da978a3ef63f7354e1985842010b4b3a5",
    },
    Case {
        fixture: "docx/word_image_anchors.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 7,
        images: 3,
        tables: 0,
        pages: 1,
        digest: "94fb1d255ea1ee29e0b69bcbdd01dd16b4d9574964ba4dfe0984a9dacbeff4a6",
    },
    Case {
        fixture: "docx/extraction_test.docx",
        output_format: OutputFormat::Markdown,
        extract_images: false,
        elements: 20,
        images: 0,
        tables: 2,
        pages: 1,
        digest: "6c0feeadbe1c497db592fceab02091608f849bdf227960548499fd62b2128e75",
    },
    Case {
        fixture: "docx/extraction_test.docx",
        output_format: OutputFormat::Markdown,
        extract_images: true,
        elements: 20,
        images: 0,
        tables: 2,
        pages: 1,
        digest: "6c0feeadbe1c497db592fceab02091608f849bdf227960548499fd62b2128e75",
    },
    Case {
        fixture: "docx/extraction_test.docx",
        output_format: OutputFormat::Plain,
        extract_images: false,
        elements: 20,
        images: 0,
        tables: 2,
        pages: 1,
        digest: "135523e67f3d60dd11d52c08f6ec2969698386a739061c5c278b96c7dd3aa44b",
    },
    Case {
        fixture: "docx/extraction_test.docx",
        output_format: OutputFormat::Plain,
        extract_images: true,
        elements: 20,
        images: 0,
        tables: 2,
        pages: 1,
        digest: "6c0feeadbe1c497db592fceab02091608f849bdf227960548499fd62b2128e75",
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
