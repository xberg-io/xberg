//! Vendored HWP text extraction from hwpers v0.5.0 (MIT OR Apache-2.0)
//!
//! Supports HWP 5.0 Compound File Binary (CFB) documents.  Only text
//! extraction is implemented; write, render, crypto, HWPX, and preview paths
//! from the original crate are omitted.
//!
//! # Entry point
//!
//! ```ignore
//! let text = extract_hwp_text(bytes)?;
//! ```

/// HWP equation-editor (EQEdit) script to LaTeX conversion.
mod equation;
/// Error types for HWP parsing failures.
pub mod error;
/// Document model types for extracted HWP content.
pub mod model;
/// HWP record, file-header, and body-text parsers.
pub mod parser;
/// CFB compound-file reader and decompression utilities.
pub mod reader;
/// OLE `SummaryInformation`-compatible property-set stream parsing.
mod summary;

use crate::extraction::hwp::model::HwpDocument;
use crate::extractors::security::SecurityLimits;
use error::{HwpError, Result};
use parser::{FileHeader, parse_body_text, parse_doc_info};
use reader::CfbReader;

/// Stream name for HWP document metadata: same binary layout as the standard OLE
/// `\x05SummaryInformation` stream (MS-OLEPS), just named for HWP (#105).
const SUMMARY_INFO_STREAM: &str = "\u{5}HwpSummaryInformation";

/// Extract the structured document model from an HWP 5.0 document.
///
/// Compressed `BodyText` sections are inflated under `limits`: each section is capped at
/// `max_content_size` and all sections together at `max_archive_size`.
pub(crate) fn extract_hwp_document(bytes: &[u8], limits: &SecurityLimits) -> Result<HwpDocument> {
    let mut cfb = CfbReader::from_bytes(bytes)?;

    let header_data = cfb.read_stream("FileHeader")?;
    let header = FileHeader::parse(header_data)?;

    if header.is_encrypted() {
        return Err(HwpError::UnsupportedVersion(
            "Password-encrypted HWP documents are not supported".to_string(),
        ));
    }

    let mut doc = HwpDocument::default();

    if cfb.stream_exists("DocInfo") {
        let doc_info_data = cfb.read_stream("DocInfo")?;
        if let Ok(char_shapes) = parse_doc_info(doc_info_data) {
            doc.char_shapes = char_shapes;
        }
    }

    if cfb.stream_exists(SUMMARY_INFO_STREAM) {
        match cfb.read_stream(SUMMARY_INFO_STREAM) {
            Ok(summary_data) => doc.summary_info = summary::parse_summary_information(&summary_data),
            Err(e) => doc
                .warnings
                .push(format!("HWP summary-information stream could not be read: {e}")),
        }
    }

    let mut streams = cfb.list_streams();
    streams.sort();

    let mut decompressed_budget = limits.max_archive_size;
    for path in streams {
        if path.starts_with("BodyText/Section") {
            let section_data = cfb.read_stream(&path)?;
            match parse_body_text(
                section_data,
                header.is_compressed(),
                &path,
                &mut doc.warnings,
                limits.max_content_size,
                &mut decompressed_budget,
            ) {
                Ok(sections) => doc.sections.extend(sections),
                Err(e @ HwpError::Security(_)) => return Err(e),
                Err(e) => doc.warnings.push(format!(
                    "HWP section stream '{path}' could not be parsed and was skipped: {e}"
                )),
            }
        }
    }

    for path in cfb.list_streams() {
        if path.starts_with("BinData/") {
            let stored = cfb.read_stream(&path)?;
            // ~keep A compressed document stores its BinData streams as raw deflate, like its sections, unless an item
            // was saved uncompressed; a stream that already starts with a known file signature is kept as stored.
            let data = if header.is_compressed() && infer::get(&stored).is_none() {
                let out = reader::decompress_stream(&stored, limits.max_content_size.min(decompressed_budget))?;
                decompressed_budget -= out.len();
                out
            } else {
                stored
            };
            doc.images.push(model::HwpImage {
                name: path.clone(),
                data,
            });
        }
    }

    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_invalid_hwp() {
        let bytes = b"Not a valid HWP file";
        assert!(extract_hwp_document(bytes, &SecurityLimits::default()).is_err());
    }

    #[test]
    fn test_extract_converted_output_populates_summary_info() {
        let path =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/hwp/converted_output.hwp");
        if !path.exists() {
            println!("Skipping: test document not found at {}", path.display());
            return;
        }
        let bytes = std::fs::read(&path).expect("read file");
        let doc = extract_hwp_document(&bytes, &SecurityLimits::default()).expect("HWP extraction should succeed");

        let summary = doc
            .summary_info
            .expect("converted_output.hwp has a SummaryInformation stream");
        assert_eq!(summary.title.as_deref(), Some("강사위촉계약서(예시)"));
        assert_eq!(summary.last_author.as_deref(), Some("jinsol"));
    }

    #[test]
    fn test_extract_styled_document_recovers_real_paragraph_text() {
        // Regression test for two independent silent-loss bugs, both of which made this
        // genuine HWP 5.0 document (not synthetically constructed) extract as empty:
        //
        //  1. `list_streams` returned `cfb`'s absolute paths (`/BodyText/Section0`) while
        //     the caller tested `starts_with("BodyText/Section")`, so no section — and no
        //     BinData image — was ever found.
        //  2. `TAG_PARA_HEADER`/`TAG_PARA_TEXT` held the wrong tag IDs, so once sections
        //     were found every body-text record still failed to match (#236).
        //
        // Neither produced a warning. The expected strings below are cross-checked against
        // the file's own `PrvText` preview stream. ~keep
        let path =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/hwp/styled_document.hwp");
        if !path.exists() {
            println!("Skipping: test document not found at {}", path.display());
            return;
        }
        let bytes = std::fs::read(&path).expect("read file");
        let doc = extract_hwp_document(&bytes, &SecurityLimits::default()).expect("HWP extraction should succeed");

        let text: String = doc
            .sections
            .iter()
            .flat_map(|section| &section.paragraphs)
            .filter_map(|paragraph| paragraph.text.as_ref().map(|t| t.content.as_str()))
            .collect::<Vec<_>>()
            .join("\n");

        for expected in [
            "스타일 문서 예제",
            "이것은 굵은 글씨입니다.",
            "바탕체로 작성된 텍스트입니다.",
        ] {
            assert!(
                text.contains(expected),
                "expected {expected:?} from the document body; got {text:?}"
            );
        }
    }

    fn synthetic_compressed_hwp(uncompressed_len: usize) -> Vec<u8> {
        synthetic_compressed_hwp_sections(&[uncompressed_len])
    }

    fn synthetic_compressed_hwp_sections(uncompressed_lens: &[usize]) -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::DeflateEncoder;
        use std::io::Write;

        let mut header = vec![0u8; 256];
        header[..17].copy_from_slice(b"HWP Document File");
        header[36..40].copy_from_slice(&1u32.to_le_bytes());

        let mut cfb = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).expect("create cfb");
        cfb.create_stream("FileHeader")
            .expect("FileHeader stream")
            .write_all(&header)
            .expect("write header");
        cfb.create_storage("BodyText").expect("BodyText storage");
        for (index, &uncompressed_len) in uncompressed_lens.iter().enumerate() {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
            enc.write_all(&vec![0u8; uncompressed_len]).expect("write zeros");
            let section = enc.finish().expect("finish deflate");
            cfb.create_stream(format!("BodyText/Section{index}"))
                .expect("section stream")
                .write_all(&section)
                .expect("write section");
        }
        cfb.into_inner().into_inner()
    }

    #[test]
    fn test_compressed_section_over_limit_is_rejected() {
        let bytes = synthetic_compressed_hwp(4 * 1024 * 1024);
        let limits = SecurityLimits {
            max_content_size: 1024,
            ..SecurityLimits::default()
        };
        let err = extract_hwp_document(&bytes, &limits).expect_err("bomb must be rejected");
        assert!(matches!(err, HwpError::Security(_)), "got {err:?}");
    }

    #[test]
    fn test_compressed_sections_over_total_budget_are_rejected() {
        let bytes = synthetic_compressed_hwp(4 * 1024 * 1024);
        let limits = SecurityLimits {
            max_archive_size: 1024,
            ..SecurityLimits::default()
        };
        let err = extract_hwp_document(&bytes, &limits).expect_err("total budget must be enforced");
        assert!(matches!(err, HwpError::Security(_)), "got {err:?}");
    }

    #[test]
    fn test_earlier_sections_are_debited_from_the_total_budget() {
        const MIB: usize = 1024 * 1024;
        let bytes = synthetic_compressed_hwp_sections(&[2 * MIB, 2 * MIB]);

        let over = SecurityLimits {
            max_content_size: 3 * MIB,
            max_archive_size: 3 * MIB,
            ..SecurityLimits::default()
        };
        let err = extract_hwp_document(&bytes, &over).expect_err("sum of sections exceeds the total budget");
        assert!(matches!(err, HwpError::Security(_)), "got {err:?}");

        let fits = SecurityLimits {
            max_content_size: 3 * MIB,
            max_archive_size: 5 * MIB,
            ..SecurityLimits::default()
        };
        let doc = extract_hwp_document(&bytes, &fits).expect("sum of sections fits the total budget");
        assert_eq!(doc.sections.len(), 2);
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR image body";
    const JPEG: &[u8] = b"\xff\xd8\xff\xe0\0\x10JFIF\0 image body";

    /// A compressed document with one section and the given BinData streams, each stored as given.
    fn compressed_hwp_with_bin_data(streams: &[(&str, Vec<u8>)]) -> Vec<u8> {
        use std::io::Write;

        let mut cfb = cfb::CompoundFile::open(std::io::Cursor::new(synthetic_compressed_hwp(16))).expect("open cfb");
        cfb.create_storage("BinData").expect("BinData storage");
        for (name, data) in streams {
            cfb.create_stream(format!("BinData/{name}"))
                .expect("BinData stream")
                .write_all(data)
                .expect("write BinData");
        }
        cfb.flush().expect("flush cfb");
        cfb.into_inner().into_inner()
    }

    fn deflate(data: &[u8]) -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::DeflateEncoder;
        use std::io::Write;

        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).expect("deflate");
        enc.finish().expect("finish deflate")
    }

    #[test]
    fn should_inflate_the_bin_data_of_a_compressed_document() {
        let bytes = compressed_hwp_with_bin_data(&[("BIN0001.png", deflate(PNG)), ("BIN0002.jpg", JPEG.to_vec())]);
        let doc = extract_hwp_document(&bytes, &SecurityLimits::default()).expect("extract");
        let images: Vec<(&str, &[u8])> = doc
            .images
            .iter()
            .map(|i| (i.name.as_str(), i.data.as_slice()))
            .collect();
        assert_eq!(images, [("BinData/BIN0001.png", PNG), ("BinData/BIN0002.jpg", JPEG)]);
    }

    #[test]
    fn should_reject_bin_data_that_inflates_past_the_content_limit() {
        let bytes = compressed_hwp_with_bin_data(&[("BIN0001.bmp", deflate(&vec![0u8; 64 * 1024]))]);
        let limits = SecurityLimits {
            max_content_size: 32 * 1024,
            ..SecurityLimits::default()
        };
        let err = extract_hwp_document(&bytes, &limits).expect_err("bomb must be rejected");
        assert!(matches!(err, HwpError::Security(_)), "got {err:?}");
    }

    #[test]
    fn test_compressed_section_within_limit_is_accepted() {
        let bytes = synthetic_compressed_hwp(4 * 1024 * 1024);
        let doc = extract_hwp_document(&bytes, &SecurityLimits::default()).expect("within default limits");
        assert_eq!(doc.sections.len(), 1);
    }
}
