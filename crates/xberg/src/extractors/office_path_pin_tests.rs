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
        digest: "463242f024a2c94ff696ec10adf7f63738e8995e9f2228abe00da58fab6990f5",
    },
    Case {
        fixture: "odt/table.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 1,
        images: 0,
        tables: 1,
        children: 0,
        digest: "463242f024a2c94ff696ec10adf7f63738e8995e9f2228abe00da58fab6990f5",
    },
    Case {
        fixture: "odt/imageWithCaption.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: false,
        elements: 2,
        images: 1,
        tables: 0,
        children: 0,
        digest: "f2fc3aac0b497aabec13eab302bfadbaa6baef32b14637e9bab27111a300e90d",
    },
    Case {
        fixture: "odt/imageWithCaption.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 2,
        images: 1,
        tables: 0,
        children: 0,
        digest: "fcb071ba220abef5dc0e386052c7586117f35cf550abc2b1b7fbfc8903e5bbaf",
    },
    Case {
        fixture: "odt/footnote.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: false,
        elements: 3,
        images: 0,
        tables: 0,
        children: 0,
        digest: "bd4b16266b8045e013f8a7ab10bdf85dd5d8d825f80df964a36d50820fb721e1",
    },
    Case {
        fixture: "odt/footnote.odt",
        mime: "application/vnd.oasis.opendocument.text",
        extract_images: true,
        elements: 3,
        images: 0,
        tables: 0,
        children: 0,
        digest: "bd4b16266b8045e013f8a7ab10bdf85dd5d8d825f80df964a36d50820fb721e1",
    },
    Case {
        fixture: "odp/simple_text.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: false,
        elements: 2,
        images: 0,
        tables: 0,
        children: 0,
        digest: "e6cd6a76bac2cad3f6e17933a6f713ff17e530a6dbdf14824978828d29d56b34",
    },
    Case {
        fixture: "odp/simple_text.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: true,
        elements: 2,
        images: 0,
        tables: 0,
        children: 0,
        digest: "e6cd6a76bac2cad3f6e17933a6f713ff17e530a6dbdf14824978828d29d56b34",
    },
    Case {
        fixture: "odp/with_table.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: false,
        elements: 3,
        images: 1,
        tables: 1,
        children: 0,
        digest: "88faa0b1f8c1750d3a037234fe2a10cad7b47c10a98618c72c57edc7677ef115",
    },
    Case {
        fixture: "odp/with_table.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: true,
        elements: 3,
        images: 1,
        tables: 1,
        children: 0,
        digest: "7a088a05cc7d8645435fd81267b682b9e1b169e37b1de95e66111f3b8887f5b2",
    },
    Case {
        fixture: "odp/with_images.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: false,
        elements: 461,
        images: 7,
        tables: 0,
        children: 0,
        digest: "d16324880b16dd54af2f3f0312bae7dba50fff33ac5445b4e9246880f7ba8076",
    },
    Case {
        fixture: "odp/with_images.odp",
        mime: "application/vnd.oasis.opendocument.presentation",
        extract_images: true,
        elements: 461,
        images: 7,
        tables: 0,
        children: 0,
        digest: "7109a85d8e18a3ab390517916b8155ce1c09bb60baaadbe89dd5de49f39711eb",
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
        digest: "2320010a9bc5b2185a1d2a13be0ebe8da978a3ef63f7354e1985842010b4b3a5",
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
        digest: "1dcdbd68e9f21486a35e4f98b5fbc7c0aa1d52fd6f5c99aedb353374d4136c31",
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
        digest: "de13f1d7a254286a613a8bb4575f18f49c6408b59d508a6bc96cbef3a0018793",
    },
    Case {
        fixture: "docx/textbox.docx",
        mime: DOCX,
        extract_images: true,
        elements: 18,
        images: 27,
        tables: 0,
        children: 0,
        digest: "8c62edaad0596c99e88452ed4ad0b8ebcdf3a267c7daed2e2e487692912a5cc2",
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
