//! Public dispatch for the Publisher Quill text reader.

#![cfg(all(feature = "office", feature = "tokio-runtime", not(target_arch = "wasm32")))]

use sha2::{Digest, Sha256};
use std::io::{Cursor, Write};
use xberg::core::config::{ExtractionErrorType, MimeDetectionPolicy};
use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, OutputFormat};

const PUBLISHER: &str = "application/x-mspublisher";
const TEXT_START: usize = 0x38;

fn text_stream(text: &[u16]) -> Vec<u8> {
    let mut quill = vec![0; TEXT_START];
    quill[..8].copy_from_slice(b"CHNKINK ");
    quill[0x1a..0x1c].copy_from_slice(&1u16.to_le_bytes());
    quill[0x1c..0x20].copy_from_slice(&u32::MAX.to_le_bytes());
    quill[0x20..0x22].copy_from_slice(&24u16.to_le_bytes());
    quill[0x22..0x26].copy_from_slice(b"TEXT");
    quill[0x2c..0x30].copy_from_slice(b"TEXT");
    quill[0x30..0x34].copy_from_slice(&(TEXT_START as u32).to_le_bytes());
    quill[0x34..0x38].copy_from_slice(&((text.len() * 2) as u32).to_le_bytes());
    quill.extend(text.iter().flat_map(|unit| unit.to_le_bytes()));
    quill
}

fn compound(contents: [u8; 4], quill: &[u8], escher: bool) -> Vec<u8> {
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    file.create_storage_all("/Quill/QuillSub").unwrap();
    file.create_stream("/Contents").unwrap().write_all(&contents).unwrap();
    file.create_stream("/Quill/QuillSub/CONTENTS")
        .unwrap()
        .write_all(quill)
        .unwrap();
    if escher {
        file.create_storage("/Escher").unwrap();
        file.create_stream("/Escher/EscherStm")
            .unwrap()
            .write_all(&[0x0f, 0x00, 0x00, 0xf0, 0, 0, 0, 0])
            .unwrap();
    }
    file.flush().unwrap();
    file.into_inner().into_inner()
}

fn content_only() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        mime_detection_policy: MimeDetectionPolicy::ContentOnly,
        output_format: OutputFormat::Plain,
        ..Default::default()
    }
}

async fn read_both_routes(bytes: &[u8]) -> [ExtractedDocument; 2] {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("publication.bin");
    std::fs::write(&path, bytes).unwrap();
    let config = content_only();
    let mut docs = Vec::new();
    for input in [
        ExtractInput::from_bytes(bytes.to_vec(), "application/octet-stream", None),
        ExtractInput::from_uri(path.to_string_lossy()),
    ] {
        let output = xberg::extract(input, &config)
            .await
            .expect("Publisher dispatch succeeded");
        assert!(output.errors.is_empty(), "Publisher extraction returned an item error");
        let [result] = <[_; 1]>::try_from(output.results).expect("one publication");
        assert_eq!(result.mime_type, PUBLISHER);
        assert!(result.tables.is_empty() && result.images.is_empty());
        docs.push(result);
    }
    docs.try_into().expect("byte and path results")
}

#[tokio::test]
async fn publisher_reads_the_same_quill_paragraphs_from_bytes_and_path() {
    let text: Vec<u16> = "Oak 🌳\rMaple\r".encode_utf16().collect();
    let payload = compound([0xe8, 0xac, 0x2c, 0], &text_stream(&text), true);
    let [bytes, path] = read_both_routes(&payload).await;
    assert_eq!(bytes.content, path.content);
    assert_eq!(
        bytes
            .content
            .lines()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>(),
        ["Oak 🌳", "Maple"]
    );
}

#[tokio::test]
async fn publisher_requires_the_version_and_quill_and_escher_evidence() {
    let quill = text_stream(&[u16::from(b'A')]);
    let mut other_quill = quill.clone();
    other_quill[0] = b'Z';
    for payload in [
        compound([0, 0, 0, 0], &quill, true),
        compound([0xe8, 0xac, 0x22, 0], &quill, true),
        compound([0xe8, 0xac, 0x2c, 0], &other_quill, true),
        compound([0xe8, 0xac, 0x2c, 0], &quill, false),
    ] {
        let config = content_only();
        let input = ExtractInput::from_bytes(payload, "application/octet-stream", Some("misnamed.pub".into()));
        if let Ok(output) = xberg::extract(input, &config).await {
            assert!(output.results.is_empty(), "a non-Publisher package was accepted");
        }
    }
}

async fn publisher_error(payload: Vec<u8>, config: &ExtractionConfig) -> ExtractionErrorType {
    let input = ExtractInput::from_bytes(payload, PUBLISHER, None);
    match xberg::extract(input, config).await {
        Err(error) => error.kind().into(),
        Ok(output) => {
            assert!(output.results.is_empty(), "the Publisher reader accepted invalid input");
            let [error] = <[_; 1]>::try_from(output.errors).expect("one Publisher error");
            error.error_type
        }
    }
}

#[tokio::test]
async fn publisher_rejects_an_incomplete_quill_text_range() {
    let mut quill = text_stream(&[u16::from(b'A')]);
    quill.pop();
    let payload = compound([0xe8, 0xac, 0x2c, 0], &quill, true);
    assert_eq!(
        publisher_error(payload, &content_only()).await,
        ExtractionErrorType::Parsing
    );
}

#[tokio::test]
async fn publisher_checks_the_compound_size_limit() {
    let payload = compound([0xe8, 0xac, 0x2c, 0], &text_stream(&[u16::from(b'A')]), true);
    let limit = xberg::SecurityLimits {
        max_archive_size: payload.len() - 1,
        ..Default::default()
    };
    let config = ExtractionConfig {
        security_limits: Some(limit),
        ..content_only()
    };
    assert_eq!(publisher_error(payload, &config).await, ExtractionErrorType::Security);
}

#[tokio::test]
async fn publisher_extracts_the_creator_submitted_apache_fixture() {
    let bytes = include_bytes!("fixtures/publisher/testPUBLISHER.pub");
    assert_eq!(
        hex::encode(Sha256::digest(bytes)),
        "2606f530052a818c7949b88c9bf245dbc0a74ddc6b5a60004f37b387fe4b955d"
    );
    let [bytes, path] = read_both_routes(bytes).await;
    assert!(bytes.content == path.content, "byte and path extraction disagree");
    assert_eq!(bytes.content.matches("0123456789").count(), 11);
    assert_eq!(bytes.content.matches("abcdef").count(), 9);
}
