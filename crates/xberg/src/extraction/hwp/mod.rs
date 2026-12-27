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
        return Err(HwpError::Encrypted);
    }

    let mut doc = HwpDocument::default();

    let mut decompressed_budget = limits.max_archive_size;
    let mut cell_budget = limits.max_table_cells;
    let mut bin_data_compression = std::collections::HashMap::new();
    if cfb.stream_exists("DocInfo") {
        let doc_info_data = cfb.read_stream("DocInfo")?;
        // ~keep DocInfo is compressed like the sections; its BIN_DATA records say which BinData items differ from the
        // document's default.
        // DocInfo is one stream, capped at `max_content_size`; it is not charged to the sections' total budget, so a
        // document whose sections fit `max_archive_size` still reads as it did before DocInfo was inflated.
        let doc_info = if header.is_compressed() {
            match reader::decompress_stream(&doc_info_data, limits.max_content_size) {
                Ok(out) => Some(out),
                Err(e) => {
                    doc.warnings.push(format!(
                        "HWP DocInfo stream could not be inflated, so every BinData item follows the document's \
                         compression setting: {e}"
                    ));
                    None
                }
            }
        } else {
            Some(doc_info_data)
        };
        if let Some(doc_info) = doc_info {
            let records = parse_doc_info(doc_info);
            doc.char_shapes = records.char_shapes;
            bin_data_compression = records.bin_data_compression;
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
                &mut cell_budget,
            ) {
                Ok(sections) => doc.sections.extend(sections),
                Err(e @ HwpError::Security(_)) => return Err(e),
                Err(e) => doc.warnings.push(format!(
                    "HWP section stream '{path}' could not be parsed and was skipped: {e}"
                )),
            }
        }
    }

    let mut bin_data_streams: Vec<String> = cfb
        .list_streams()
        .into_iter()
        .filter(|path| path.starts_with("BinData/"))
        .collect();
    bin_data_streams.sort();
    for path in bin_data_streams {
        let stored = cfb.read_stream(&path)?;
        // ~keep An item is compressed when its BIN_DATA record says so, or, when the record follows the default or
        // there is none, when the document is. A picture that cannot be inflated within the limits is skipped with a
        // warning, so the text and the other pictures still come out.
        let record =
            parser::bin_data_id(&path["BinData/".len()..]).and_then(|id| bin_data_compression.get(&id).copied());
        let compressed = record.unwrap_or(header.is_compressed());
        // Without a record nothing says the item is compressed, so one that already is a picture is kept as stored
        // whatever its size, as it is when its record says stored, instead of being inflated or limit-checked.
        let stored_picture =
            record.is_none() && crate::extraction::image_format::detect_image_format(&stored) != "unknown";
        let data = if compressed && !stored_picture {
            let mut inflated = 0;
            let result = reader::decompress_stream_counted(
                &stored,
                limits.max_content_size.min(decompressed_budget),
                &mut inflated,
            );
            // ~keep Every byte an inflate produced is charged, also when it failed or went over the limit, so pictures
            // that each blow up past `max_content_size` cannot repeat that work without bound.
            decompressed_budget = decompressed_budget.saturating_sub(inflated);
            match result {
                // `decompress_stream` hands back data that is neither raw deflate nor zlib, a truncated stream
                // included, unchanged. Such an item is kept as stored only when it already is a picture (a stored
                // `Thumb.png`, or any stored picture when DocInfo could not be read), never as raw deflate bytes.
                Ok(out)
                    if out == stored && crate::extraction::image_format::detect_image_format(&stored) == "unknown" =>
                {
                    doc.warnings.push(format!(
                        "HWP picture stream '{path}' is marked compressed but holds no complete deflate data and was \
                         skipped"
                    ));
                    continue;
                }
                Ok(out) => out,
                Err(e) => {
                    doc.warnings
                        .push(format!("HWP picture stream '{path}' was skipped: {e}"));
                    continue;
                }
            }
        } else {
            stored
        };
        if data.is_empty() {
            doc.warnings
                .push(format!("HWP picture stream '{path}' holds no data and was skipped"));
            continue;
        }
        doc.images.push(model::HwpImage { name: path, data });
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
        assert!(!doc.char_shapes.is_empty());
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
    /// BIN_DATA properties: EMBEDDING, with compression bits 4-5 = default, compressed, stored.
    const DEFAULT: u16 = 0x01;
    const COMPRESS: u16 = 0x11;
    const STORE: u16 = 0x21;

    fn deflate(data: &[u8]) -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::DeflateEncoder;
        use std::io::Write;

        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).expect("deflate");
        enc.finish().expect("finish deflate")
    }

    /// A document with one empty section, a DocInfo stream with one BIN_DATA record per `(properties, id)`, and the
    /// given BinData streams, each written as given.
    fn hwp_with_bin_data(compressed: bool, records: &[(u16, u16)], streams: &[(&str, Vec<u8>)]) -> Vec<u8> {
        hwp_with_bin_data_and_section(compressed, records, streams, &[])
    }

    /// [`hwp_with_bin_data`] with `section` as the body of its one section.
    fn hwp_with_bin_data_and_section(
        compressed: bool,
        records: &[(u16, u16)],
        streams: &[(&str, Vec<u8>)],
        section: &[u8],
    ) -> Vec<u8> {
        let mut doc_info = Vec::new();
        for &(properties, id) in records {
            let mut data = Vec::new();
            data.extend_from_slice(&properties.to_le_bytes());
            data.extend_from_slice(&id.to_le_bytes());
            data.extend_from_slice(&3u16.to_le_bytes());
            for unit in "png".encode_utf16() {
                data.extend_from_slice(&unit.to_le_bytes());
            }
            let record_header = u32::from(parser::TAG_BIN_DATA) | ((data.len() as u32) << 20);
            doc_info.extend_from_slice(&record_header.to_le_bytes());
            doc_info.extend_from_slice(&data);
        }
        hwp_with_doc_info(compressed, &doc_info, streams, section)
    }

    /// A document with the given DocInfo records, one section and the given BinData streams.
    fn hwp_with_doc_info(compressed: bool, doc_info: &[u8], streams: &[(&str, Vec<u8>)], section: &[u8]) -> Vec<u8> {
        use std::io::Write;

        let mut header = vec![0u8; 256];
        header[..17].copy_from_slice(b"HWP Document File");
        header[36..40].copy_from_slice(&u32::from(compressed).to_le_bytes());
        let encode = |data: &[u8]| if compressed { deflate(data) } else { data.to_vec() };

        let mut cfb = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).expect("create cfb");
        for (name, data) in [("FileHeader", header), ("DocInfo", encode(doc_info))] {
            cfb.create_stream(name)
                .expect("stream")
                .write_all(&data)
                .expect("write");
        }
        cfb.create_storage("BodyText").expect("BodyText storage");
        cfb.create_stream("BodyText/Section0")
            .expect("section")
            .write_all(&encode(section))
            .expect("write section");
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

    /// Character shapes are read from the inflated DocInfo, one per `HWPTAG_CHAR_SHAPE` record, a short record
    /// included so that the shapes after it keep their IDs.
    #[test]
    fn should_read_char_shapes_from_doc_info() {
        const HWPTAG_CHAR_SHAPE: u32 = 0x15;
        let record = |data: &[u8]| {
            let mut out = (HWPTAG_CHAR_SHAPE | ((data.len() as u32) << 20)).to_le_bytes().to_vec();
            out.extend_from_slice(data);
            out
        };
        let shape = |attributes: u32| {
            // The bytes before the attributes are set, so reading them as attributes would show.
            let mut data = vec![0xFFu8; 72];
            data[46..50].copy_from_slice(&attributes.to_le_bytes());
            record(&data)
        };
        let doc_info = [
            shape(0),
            shape(0b0001),
            shape(0b0010),
            shape(0b0100),
            record(&[0xFF; 46]),
            shape(0b1100),
            shape(0b1000),
        ]
        .concat();

        for compressed in [true, false] {
            let bytes = hwp_with_doc_info(compressed, &doc_info, &[], &[]);
            let doc = extract_hwp_document(&bytes, &SecurityLimits::default()).expect("extract");
            let shapes: Vec<(bool, bool, bool)> = doc
                .char_shapes
                .iter()
                .map(|s| (s.bold, s.italic, s.underline))
                .collect();
            assert_eq!(
                shapes,
                [
                    (false, false, false),
                    (false, true, false),
                    (true, false, false),
                    (false, false, true),
                    (false, false, false),
                    (false, false, true),
                    (false, false, false),
                ],
                "compressed: {compressed}"
            );
        }
    }

    fn images(doc: &HwpDocument) -> Vec<(&str, &[u8])> {
        doc.images
            .iter()
            .map(|i| (i.name.as_str(), i.data.as_slice()))
            .collect()
    }

    #[test]
    fn should_inflate_the_bin_data_a_compressed_document_compresses() {
        let bytes = hwp_with_bin_data(
            true,
            &[(DEFAULT, 1), (COMPRESS, 2), (STORE, 0xA)],
            &[
                ("BIN0001.png", deflate(PNG)),
                ("BIN0002.jpg", deflate(JPEG)),
                // Stored as written although it is valid deflate data.
                ("BIN000A.png", deflate(PNG)),
            ],
        );
        let doc = extract_hwp_document(&bytes, &SecurityLimits::default()).expect("extract");
        let stored = deflate(PNG);
        assert_eq!(
            images(&doc),
            [
                ("BinData/BIN0001.png", PNG),
                ("BinData/BIN0002.jpg", JPEG),
                ("BinData/BIN000A.png", stored.as_slice()),
            ]
        );
    }

    #[test]
    fn should_keep_the_bin_data_of_an_uncompressed_document_unless_an_item_is_compressed() {
        let bytes = hwp_with_bin_data(
            false,
            &[(DEFAULT, 1), (COMPRESS, 2)],
            &[("BIN0001.png", deflate(PNG)), ("BIN0002.jpg", deflate(JPEG))],
        );
        let doc = extract_hwp_document(&bytes, &SecurityLimits::default()).expect("extract");
        let stored = deflate(PNG);
        assert_eq!(
            images(&doc),
            [
                ("BinData/BIN0001.png", stored.as_slice()),
                ("BinData/BIN0002.jpg", JPEG)
            ]
        );
    }

    #[test]
    fn should_skip_a_picture_over_the_content_limit_and_keep_the_rest() {
        let bytes = hwp_with_bin_data(
            true,
            &[],
            &[
                ("BIN0001.bmp", deflate(&vec![0u8; 64 * 1024])),
                ("BIN0002.png", deflate(PNG)),
            ],
        );
        let limits = SecurityLimits {
            max_content_size: 32 * 1024,
            ..SecurityLimits::default()
        };
        let doc = extract_hwp_document(&bytes, &limits).expect("one large picture does not fail the document");
        assert_eq!(images(&doc), [("BinData/BIN0002.png", PNG)]);
        assert_eq!(doc.sections.len(), 1);
        assert!(
            doc.warnings.iter().any(|w| w.contains("BinData/BIN0001.bmp")),
            "{:?}",
            doc.warnings
        );
    }

    #[test]
    fn should_debit_pictures_from_the_total_budget() {
        // Each picture fits the per-stream limit, the two together do not fit the total budget.
        let picture = [PNG, &vec![0u8; 20 * 1024]].concat();
        let bytes = hwp_with_bin_data(
            true,
            &[],
            &[("BIN0001.png", deflate(&picture)), ("BIN0002.png", deflate(&picture))],
        );
        let limits = SecurityLimits {
            max_archive_size: 30 * 1024,
            ..SecurityLimits::default()
        };
        let doc = extract_hwp_document(&bytes, &limits).expect("extract");
        assert_eq!(images(&doc), [("BinData/BIN0001.png", picture.as_slice())]);
        assert!(
            doc.warnings.iter().any(|w| w.contains("BinData/BIN0002.png")),
            "{:?}",
            doc.warnings
        );
    }

    #[test]
    fn should_skip_a_compressed_picture_that_is_not_deflate_data() {
        let bytes = hwp_with_bin_data(
            true,
            &[(COMPRESS, 1)],
            &[
                ("BIN0001.png", b"\xff\xff not deflate".to_vec()),
                ("BIN0002.png", deflate(PNG)),
                ("BIN0003.png", deflate(PNG)[..8].to_vec()),
                ("BIN0004.png", Vec::new()),
            ],
        );
        let doc = extract_hwp_document(&bytes, &SecurityLimits::default()).expect("extract");
        assert_eq!(images(&doc), [("BinData/BIN0002.png", PNG)]);
        for skipped in ["BIN0001", "BIN0003", "BIN0004"] {
            assert!(
                doc.warnings.iter().any(|w| w.contains(skipped)),
                "{skipped}: {:?}",
                doc.warnings
            );
        }
    }

    #[test]
    fn should_warn_when_doc_info_cannot_be_inflated_and_keep_stored_pictures() {
        // Twelve records inflate past the 64-byte limit, so DocInfo cannot be read and every item follows the
        // document's compression setting. The stored PNG is not deflate data but is a picture, so it is kept.
        let records: Vec<(u16, u16)> = (1..=12).map(|id| (STORE, id)).collect();
        let bytes = hwp_with_bin_data(true, &records, &[("BIN0001.png", PNG.to_vec())]);
        let limits = SecurityLimits {
            max_content_size: 64,
            ..SecurityLimits::default()
        };
        let doc = extract_hwp_document(&bytes, &limits).expect("extract");
        assert!(doc.warnings.iter().any(|w| w.contains("DocInfo")), "{:?}", doc.warnings);
        assert_eq!(images(&doc), [("BinData/BIN0001.png", PNG)]);
    }

    /// A stored picture that has no BIN_DATA record (a thumbnail, for example) follows the document's default, cannot
    /// be inflated, and is kept as stored because it already is a picture.
    #[test]
    fn should_keep_a_stored_picture_without_a_record_in_a_compressed_document() {
        let bytes = hwp_with_bin_data(true, &[], &[("Thumb.png", PNG.to_vec()), ("BIN0001.png", deflate(PNG))]);
        let doc = extract_hwp_document(&bytes, &SecurityLimits::default()).expect("extract");
        assert_eq!(images(&doc), [("BinData/BIN0001.png", PNG), ("BinData/Thumb.png", PNG)]);
    }

    /// Without a record nothing says the item is compressed, so a stored picture is kept whatever its size and
    /// whatever budget is left, as it is when a record says stored.
    #[test]
    fn should_keep_a_stored_picture_without_a_record_over_the_limits() {
        let png = [PNG, &vec![0u8; 64 * 1024]].concat();
        let bytes = hwp_with_bin_data(true, &[], &[("BIN0001.png", png.clone()), ("Thumb.jpg", JPEG.to_vec())]);
        let limits = SecurityLimits {
            max_content_size: 32 * 1024,
            max_archive_size: 1024,
            ..SecurityLimits::default()
        };
        let doc = extract_hwp_document(&bytes, &limits).expect("extract");
        assert_eq!(
            images(&doc),
            [("BinData/BIN0001.png", png.as_slice()), ("BinData/Thumb.jpg", JPEG)]
        );
        assert!(doc.warnings.is_empty(), "{:?}", doc.warnings);
    }

    fn zlib(data: &[u8]) -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;
        use std::io::Write;

        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).expect("zlib");
        enc.finish().expect("finish zlib")
    }

    /// `streams` as BinData items without records, then a small valid picture, in a compressed document whose
    /// budget is `max_archive_size`; the picture comes out only if the items before it left budget for it.
    fn picture_after(streams: &[Vec<u8>], limits: &SecurityLimits) -> (Vec<String>, bool) {
        let mut items: Vec<(String, Vec<u8>)> = streams
            .iter()
            .enumerate()
            .map(|(i, data)| (format!("BIN{:04X}.bmp", i + 1), data.clone()))
            .collect();
        items.push(("BIN00FF.png".to_string(), deflate(PNG)));
        let items: Vec<(&str, Vec<u8>)> = items.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
        let doc = extract_hwp_document(&hwp_with_bin_data(true, &[], &items), limits).expect("extract");
        (doc.warnings.clone(), doc.images.iter().any(|i| i.data == PNG))
    }

    /// A zlib-wrapped picture is charged what it inflated, as a raw deflate one is: after four over the limit the
    /// budget is spent and the small picture after them is skipped.
    #[test]
    fn should_charge_zlib_pictures_that_go_over_the_limit_to_the_total_budget() {
        const MIB: usize = 1024 * 1024;
        let bomb = zlib(&vec![0u8; 2 * MIB]);
        let limits = SecurityLimits {
            max_content_size: MIB,
            max_archive_size: 4 * MIB,
            ..SecurityLimits::default()
        };
        let (warnings, read) = picture_after(&vec![bomb.clone(); 5], &limits);
        assert!(!read, "the budget is spent: {warnings:?}");
        assert_eq!(warnings.iter().filter(|w| w.contains("HWP picture stream")).count(), 6);

        let roomy = SecurityLimits {
            max_archive_size: 6 * MIB,
            ..limits
        };
        assert!(picture_after(&vec![bomb; 5], &roomy).1);
    }

    /// A truncated stream yields output before it fails; that output is charged too.
    #[test]
    fn should_charge_truncated_pictures_to_the_total_budget() {
        use std::io::Read;

        const KIB: usize = 1024;
        let full = deflate(&vec![0u8; 900 * KIB]);
        let truncated = full[..full.len() - 3].to_vec();
        let mut yielded = Vec::new();
        flate2::read::DeflateDecoder::new(truncated.as_slice())
            .read_to_end(&mut yielded)
            .expect_err("the stream is cut short");
        assert!(
            yielded.len() > 800 * KIB,
            "fixture must yield output: {}",
            yielded.len()
        );

        let limits = SecurityLimits {
            max_content_size: 1024 * KIB,
            max_archive_size: 3 * 1024 * KIB,
            ..SecurityLimits::default()
        };
        let (warnings, read) = picture_after(&vec![truncated.clone(); 5], &limits);
        assert!(!read, "the budget is spent: {warnings:?}");

        let roomy = SecurityLimits {
            max_archive_size: 8 * 1024 * KIB,
            ..limits
        };
        let (warnings, read) = picture_after(&vec![truncated; 5], &roomy);
        assert!(read, "{warnings:?}");
    }

    /// A deflate stream that inflates to nothing holds no picture.
    #[test]
    fn should_skip_a_picture_that_inflates_to_nothing() {
        let bytes = hwp_with_bin_data(true, &[], &[("BIN0001.png", deflate(b""))]);
        let doc = extract_hwp_document(&bytes, &SecurityLimits::default()).expect("extract");
        assert!(doc.images.is_empty(), "{:?}", images(&doc));
        assert!(doc.warnings.iter().any(|w| w.contains("BIN0001")), "{:?}", doc.warnings);
    }

    /// Each picture that goes over `max_content_size` is charged what it inflated, so the total budget bounds the
    /// work: after four such pictures it is spent, and a small valid picture after them is skipped too.
    #[test]
    fn should_charge_pictures_that_go_over_the_limit_to_the_total_budget() {
        const MIB: usize = 1024 * 1024;
        let bomb = deflate(&vec![0u8; 2 * MIB]);
        let mut streams: Vec<(String, Vec<u8>)> =
            (1..=5).map(|id| (format!("BIN{id:04X}.bmp"), bomb.clone())).collect();
        streams.push(("BIN0006.png".to_string(), deflate(PNG)));
        let streams: Vec<(&str, Vec<u8>)> = streams
            .iter()
            .map(|(name, data)| (name.as_str(), data.clone()))
            .collect();
        let bytes = hwp_with_bin_data(true, &[], &streams);
        let limits = SecurityLimits {
            max_content_size: MIB,
            max_archive_size: 4 * MIB,
            ..SecurityLimits::default()
        };
        let doc = extract_hwp_document(&bytes, &limits).expect("extract");
        assert!(doc.images.is_empty(), "{:?}", images(&doc));
        assert_eq!(
            doc.warnings.iter().filter(|w| w.contains("HWP picture stream")).count(),
            6,
            "{:?}",
            doc.warnings
        );

        // With room for the five failed inflates the PNG is still read.
        let roomy = SecurityLimits {
            max_content_size: MIB,
            max_archive_size: 6 * MIB,
            ..SecurityLimits::default()
        };
        let doc = extract_hwp_document(&bytes, &roomy).expect("extract");
        assert_eq!(images(&doc), [("BinData/BIN0006.png", PNG)]);
    }

    /// DocInfo is not charged to the sections' budget: a section that inflates to exactly `max_archive_size` reads
    /// as it did before DocInfo was inflated.
    #[test]
    fn should_not_charge_doc_info_to_the_sections_budget() {
        let bytes = hwp_with_bin_data_and_section(true, &[(DEFAULT, 1)], &[], &vec![0u8; 40 * 1024]);
        let limits = SecurityLimits {
            max_archive_size: 40 * 1024,
            ..SecurityLimits::default()
        };
        let doc = extract_hwp_document(&bytes, &limits).expect("the section alone fits the budget");
        assert_eq!(doc.sections.len(), 1);
    }

    /// Only BIN_DATA records of an embedded or storage item set a compression; other records and links do not.
    #[test]
    fn should_read_compression_only_from_bin_data_records_of_embedded_or_storage_items() {
        let record = |tag: u16, properties: u16, id: u16| {
            let mut data = properties.to_le_bytes().to_vec();
            data.extend_from_slice(&id.to_le_bytes());
            let mut out = (u32::from(tag) | ((data.len() as u32) << 20)).to_le_bytes().to_vec();
            out.extend_from_slice(&data);
            out
        };
        let doc_info = [
            record(parser::TAG_BIN_DATA, 0x11, 1),     // embedded, compressed
            record(parser::TAG_BIN_DATA, 0x22, 2),     // storage, stored
            record(parser::TAG_BIN_DATA, 0x10, 3),     // link: no stream
            record(parser::TAG_BIN_DATA + 1, 0x11, 4), // another record type
        ]
        .concat();
        let settings = parser::parse_doc_info(doc_info).bin_data_compression;
        assert_eq!(settings.get(&1), Some(&true));
        assert_eq!(settings.get(&2), Some(&false));
        assert_eq!(settings.get(&3), None);
        assert_eq!(settings.get(&4), None);
        assert_eq!(settings.len(), 2);
    }

    #[test]
    fn should_read_bin_data_ids_as_hexadecimal() {
        assert_eq!(parser::bin_data_id("BIN000A.png"), Some(10));
        assert_eq!(parser::bin_data_id("BIN0001"), Some(1));
        assert_eq!(parser::bin_data_id("image.png"), None);
    }

    #[test]
    fn test_compressed_section_within_limit_is_accepted() {
        let bytes = synthetic_compressed_hwp(4 * 1024 * 1024);
        let doc = extract_hwp_document(&bytes, &SecurityLimits::default()).expect("within default limits");
        assert_eq!(doc.sections.len(), 1);
    }
}
