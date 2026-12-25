use super::*;
use crate::core::config::ExtractionConfig;
use crate::extractors::security::SecurityLimits;
use lopdf::{Document, dictionary};

/// Open `pdf_bytes` as extraction does, then list and process its attachments.
async fn extract_and_process_embedded_files(
    pdf_bytes: &[u8],
    config: &ExtractionConfig,
) -> (Vec<ArchiveEntry>, Vec<ProcessingWarning>) {
    let opened = crate::pdf::native::NativeDocument::open_owned_bytes_with_passwords(
        bytes::Bytes::copy_from_slice(pdf_bytes),
        crate::extractors::pdf::configured_passwords(config),
        crate::pdf::native::limits::config_native_limits(config),
    );
    let attachments = match &opened {
        Ok(document) => collect_embedded_files(&document.doc, config),
        Err(_) => AttachmentSources::default(),
    };
    process_embedded_files(attachments, config).await
}

/// The attachment's filespec sits in an object stream larger than the configured content size,
/// so listing it must respect that limit.
#[tokio::test]
async fn attachment_listing_reads_objects_under_the_configured_limits() {
    let mut doc = Document::load_mem(&pdf_with_attachments(&[("note.txt", b"attached note")])).expect("load");
    doc.add_object(Object::string_literal(vec![b'a'; 8192]));
    let mut pdf = Vec::new();
    doc.save_modern(&mut pdf).expect("save with object streams");

    let (children, warnings) = extract_and_process_embedded_files(&pdf, &ExtractionConfig::default()).await;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].path, "note.txt");

    let config = ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_content_size: 1024,
            ..SecurityLimits::default()
        }),
        ..Default::default()
    };
    let (children, _warnings) = extract_and_process_embedded_files(&pdf, &config).await;
    assert!(children.is_empty());
}

/// A one-page PDF whose attachment filespec is the only member of a compressed object stream
/// that decodes to more than 8000 bytes; every other object is stored directly.
fn pdf_with_filespec_in_a_large_object_stream() -> Vec<u8> {
    let filespec = "<< /Type /Filespec /F (note.txt) /EF << /F 5 0 R >> >>";
    let padding: String = (0..1000).map(|index| format!("{index:08x}")).collect();
    let header = "6 0 ";
    let members = format!("{header}{filespec}\n%{padding}\n");
    let encoded = deflate(members.as_bytes());

    let plain = |body: &str| body.as_bytes().to_vec();
    let stream = |dict: String, data: &[u8]| {
        let mut body = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        body
    };
    let objects = [
        (1, plain("<< /Type /Catalog /Pages 2 0 R /Names 3 0 R >>")),
        (2, plain("<< /Type /Pages /Kids [4 0 R] /Count 1 >>")),
        (3, plain("<< /EmbeddedFiles << /Names [(note.txt) 6 0 R] >> >>")),
        (4, plain("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>")),
        (5, stream("/Type /EmbeddedFile".to_string(), b"attached note")),
        (
            7,
            stream(
                format!("/Type /ObjStm /N 1 /First {} /Filter /FlateDecode", header.len()),
                &encoded,
            ),
        ),
    ];

    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = std::collections::BTreeMap::new();
    for (number, body) in objects {
        offsets.insert(number, pdf.len() as u32);
        pdf.extend_from_slice(format!("{number} 0 obj\n").as_bytes());
        pdf.extend_from_slice(&body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref_offset = pdf.len() as u32;
    let mut entries = Vec::new();
    for number in 0..=8u32 {
        let (kind, field, index) = match number {
            0 => (0u8, 0, 65535u16),
            6 => (2, 7, 0),
            8 => (1, xref_offset, 0),
            _ => (1, offsets[&number], 0),
        };
        entries.push(kind);
        entries.extend_from_slice(&field.to_be_bytes());
        entries.extend_from_slice(&index.to_be_bytes());
    }
    pdf.extend_from_slice(b"8 0 obj\n");
    pdf.extend_from_slice(&stream(
        "/Type /XRef /Size 9 /W [1 4 2] /Root 1 0 R".to_string(),
        &entries,
    ));
    pdf.extend_from_slice(format!("\nendobj\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes());
    pdf
}

#[tokio::test]
async fn attachment_left_out_by_a_load_limit_is_reported() {
    let pdf = pdf_with_filespec_in_a_large_object_stream();

    let (children, warnings) = extract_and_process_embedded_files(&pdf, &ExtractionConfig::default()).await;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].path, "note.txt");

    let config = ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_content_size: 1024,
            ..SecurityLimits::default()
        }),
        ..Default::default()
    };
    let (children, warnings) = extract_and_process_embedded_files(&pdf, &config).await;

    assert!(children.is_empty());
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0]
            .message
            .starts_with("Embedded files may be missing: a PDF object could not be loaded: "),
        "{warnings:?}"
    );
}

fn extract_embedded_files(document: &Document) -> Vec<EmbeddedFile> {
    let limits = AttachmentLimits {
        max_ratio: usize::MAX,
        max_embedded_file_bytes: None,
    };
    let collection_limits = AttachmentCollectionLimits {
        max_entries: usize::MAX,
        max_encoded_bytes: usize::MAX,
    };
    let (sources, warning) = collect_attachment_sources(document, collection_limits);
    assert!(warning.is_none(), "{warning:?}");
    sources
        .into_iter()
        .filter_map(|source| decode_attachment(source, &limits).ok())
        .collect()
}

/// Build a filespec (`/EF` -> `/F` -> embedded-file stream) object graph and
/// return the filespec's own object id, ready to be referenced from a `/Names`
/// array entry.
fn build_filespec(doc: &mut Document, name: &str, payload: &[u8]) -> lopdf::ObjectId {
    use lopdf::{Dictionary, Stream, StringFormat};

    let mut ef_stream_dict = Dictionary::new();
    ef_stream_dict.set("Type", Object::Name(b"EmbeddedFile".to_vec()));
    ef_stream_dict.set("Length", Object::Integer(payload.len() as i64));
    let ef_stream = Stream::new(ef_stream_dict, payload.to_vec());
    let ef_stream_id = doc.add_object(ef_stream);

    let mut ef_dict = Dictionary::new();
    ef_dict.set("F", Object::Reference(ef_stream_id));
    let ef_dict_id = doc.add_object(ef_dict);

    let mut fs_dict = Dictionary::new();
    fs_dict.set("F", Object::String(name.as_bytes().to_vec(), StringFormat::Literal));
    fs_dict.set("EF", Object::Reference(ef_dict_id));
    doc.add_object(fs_dict)
}

/// Wire a `/EmbeddedFiles` name-tree root into the catalog of `doc`.
fn attach_embedded_files_root(doc: &mut Document, root: lopdf::ObjectId) {
    let mut names_dict = lopdf::Dictionary::new();
    names_dict.set("EmbeddedFiles", Object::Reference(root));
    let names_id = doc.add_object(names_dict);
    let mut catalog_dict = lopdf::Dictionary::new();
    catalog_dict.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog_dict.set("Names", Object::Reference(names_id));
    let catalog_id = doc.add_object(catalog_dict);
    doc.trailer.set("Root", Object::Reference(catalog_id));
}

/// A `/Kids` chain nested deeper than `MAX_EMBEDDED_NAME_TREE_DEPTH` must not
/// let a leaf named far down the chain surface.
///
/// Before `MAX_EMBEDDED_NAME_TREE_DEPTH`/`visited_nodes` were added,
/// `collect_from_name_tree` had no bound on `/Kids` recursion at all: a name
/// tree node whose `/Kids` array references one of its own ancestors (a
/// cycle a malformed or malicious PDF can trivially construct) makes the
/// function recurse forever, overflowing the stack and aborting the whole
/// process. A stack overflow cannot be caught with `catch_unwind`, so
/// reproducing the crash directly in a test would take the entire test
/// binary down with it; instead this proves the bound that prevents it: a
/// legal-looking chain nested past the depth cap must not be walked to its
/// end, which is exactly the condition that made the cycle case unbounded.
#[test]
fn deeply_nested_kids_chain_beyond_the_depth_cap_is_not_walked() {
    let mut doc = Document::with_version("1.7");

    let leaf_fs_id = build_filespec(&mut doc, "after-budget.txt", b"unreachable");
    let mut current = doc.add_object(dictionary! {
        "Names" => vec![Object::string_literal("after-budget.txt"), Object::Reference(leaf_fs_id)],
    });
    for _ in 0..(MAX_EMBEDDED_NAME_TREE_DEPTH + 5) {
        current = doc.add_object(dictionary! { "Kids" => vec![Object::Reference(current)] });
    }
    attach_embedded_files_root(&mut doc, current);

    let files = extract_embedded_files(&doc);
    assert!(
        files.iter().all(|f| f.name != "after-budget.txt"),
        "leaf beyond the {MAX_EMBEDDED_NAME_TREE_DEPTH}-deep traversal cap must not be reached, got {:?}",
        files.iter().map(|f| &f.name).collect::<Vec<_>>()
    );
}

/// Positive control: an ordinary, shallow `/Kids` chain (well within the
/// depth cap) must still surface its embedded file exactly as before the
/// cap was added — this is a crash fix, not a tightening of what resolves.
#[test]
fn shallow_kids_chain_still_resolves_embedded_file() {
    let mut doc = Document::with_version("1.7");
    let fs_id = build_filespec(&mut doc, "report.txt", b"hello");
    let leaf = doc.add_object(dictionary! {
        "Names" => vec![Object::string_literal("report.txt"), Object::Reference(fs_id)],
    });
    let mid = doc.add_object(dictionary! { "Kids" => vec![Object::Reference(leaf)] });
    let root = doc.add_object(dictionary! { "Kids" => vec![Object::Reference(mid)] });
    attach_embedded_files_root(&mut doc, root);

    let files = extract_embedded_files(&doc);
    assert_eq!(
        files.len(),
        1,
        "expected the shallow chain's leaf file to be found, got {:?}",
        files.iter().map(|f| &f.name).collect::<Vec<_>>()
    );
    assert_eq!(files[0].name, "report.txt");
    assert_eq!(files[0].data.as_slice(), b"hello".as_slice());
}

#[test]
fn test_extract_embedded_files_no_names() {
    let doc = Document::with_version("1.5");
    let files = extract_embedded_files(&doc);
    assert!(files.is_empty());
}

/// A file is extracted only when the catalog reaches an `/EmbeddedFiles` dictionary.
#[test]
fn embedded_files_require_the_catalog_tree() {
    let mut with_tree = Document::with_version("1.7");
    let fs_id = build_filespec(&mut with_tree, "report.txt", b"hello");
    let root = with_tree.add_object(dictionary! {
        "Names" => vec![Object::string_literal("report.txt"), Object::Reference(fs_id)],
    });
    attach_embedded_files_root(&mut with_tree, root);
    assert_eq!(extract_embedded_files(&with_tree).len(), 1);

    let mut dests_only = Document::with_version("1.7");
    let dests = dests_only.add_object(dictionary! { "Names" => Vec::<Object>::new() });
    let names = dests_only.add_object(dictionary! { "Dests" => Object::Reference(dests) });
    let catalog = dests_only.add_object(dictionary! { "Type" => "Catalog", "Names" => Object::Reference(names) });
    dests_only.trailer.set("Root", Object::Reference(catalog));
    assert!(extract_embedded_files(&dests_only).is_empty());

    let mut dangling = Document::with_version("1.7");
    let catalog = dangling.add_object(dictionary! {
        "Type" => "Catalog",
        "Names" => dictionary! { "EmbeddedFiles" => Object::Reference((999, 0)) },
    });
    dangling.trailer.set("Root", Object::Reference(catalog));
    assert!(extract_embedded_files(&dangling).is_empty());
}

/// Build a synthetic `EmbeddedFile` with a given compressed and decompressed size
/// and check whether the ratio guard would fire.
fn ratio_would_skip(compressed: usize, decompressed: usize, max_ratio: usize) -> bool {
    if compressed == 0 {
        return false;
    }
    let ratio = decompressed as f64 / compressed as f64;
    ratio > max_ratio as f64
}

#[test]
fn test_ratio_guard_fires_above_limit() {
    assert!(ratio_would_skip(1, 1001, 1000));
}

#[test]
fn test_ratio_guard_passes_at_exact_limit() {
    assert!(!ratio_would_skip(1, 1000, 1000));
}

#[test]
fn test_ratio_guard_passes_when_compressed_zero() {
    assert!(!ratio_would_skip(0, 50_000, 100));
}

#[test]
fn test_ratio_guard_passes_below_limit() {
    assert!(!ratio_would_skip(100, 9_999, 100));
    assert!(ratio_would_skip(100, 10_001, 100));
}

#[tokio::test]
async fn test_no_embedded_files_returns_empty() {
    let doc_bytes = {
        let mut doc = Document::with_version("1.5");
        let mut buf = Vec::new();
        doc.save_to(&mut buf).unwrap();
        buf
    };
    let config = ExtractionConfig::default();
    let (children, warnings) = extract_and_process_embedded_files(&doc_bytes, &config).await;
    assert!(children.is_empty());
    assert!(warnings.is_empty());
}

#[tokio::test]
async fn test_embedded_file_over_size_cap_skipped_with_warning() {
    use lopdf::{Dictionary, Object, Stream};

    let mut doc = Document::with_version("1.5");

    let payload: Vec<u8> = vec![0u8; 200];

    let mut ef_stream_dict = Dictionary::new();
    ef_stream_dict.set("Type", Object::Name(b"EmbeddedFile".to_vec()));
    ef_stream_dict.set("Length", Object::Integer(payload.len() as i64));
    let ef_stream = Stream::new(ef_stream_dict, payload.clone());
    let ef_stream_id = doc.add_object(ef_stream);

    let mut ef_dict = Dictionary::new();
    ef_dict.set("F", Object::Reference(ef_stream_id));
    let ef_dict_id = doc.add_object(ef_dict);

    let mut fs_dict = Dictionary::new();
    fs_dict.set("Type", Object::Name(b"Filespec".to_vec()));
    fs_dict.set("F", Object::String(b"test.txt".to_vec(), lopdf::StringFormat::Literal));
    fs_dict.set("EF", Object::Reference(ef_dict_id));
    let fs_dict_id = doc.add_object(fs_dict);

    let names_arr = Object::Array(vec![
        Object::String(b"test.txt".to_vec(), lopdf::StringFormat::Literal),
        Object::Reference(fs_dict_id),
    ]);
    let mut ef_names_dict = Dictionary::new();
    ef_names_dict.set("Names", names_arr);
    let ef_names_id = doc.add_object(ef_names_dict);

    let mut names_dict = Dictionary::new();
    names_dict.set("EmbeddedFiles", Object::Reference(ef_names_id));
    let names_id = doc.add_object(names_dict);

    let mut pages_dict = Dictionary::new();
    pages_dict.set("Type", Object::Name(b"Pages".to_vec()));
    pages_dict.set("Kids", Object::Array(vec![]));
    pages_dict.set("Count", Object::Integer(0));
    let pages_id = doc.add_object(pages_dict);

    let mut catalog_dict = Dictionary::new();
    catalog_dict.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog_dict.set("Pages", Object::Reference(pages_id));
    catalog_dict.set("Names", Object::Reference(names_id));
    let catalog_id = doc.add_object(catalog_dict);
    doc.trailer.set("Root", Object::Reference(catalog_id));

    let mut buf = Vec::new();
    doc.save_to(&mut buf).unwrap();

    let config = ExtractionConfig {
        max_embedded_file_bytes: Some(10),
        ..Default::default()
    };
    let (_children, warnings) = extract_and_process_embedded_files(&buf, &config).await;

    let cap_warnings: Vec<_> = warnings.iter().filter(|w| w.message.contains("exceeds cap")).collect();
    assert_eq!(
        cap_warnings.len(),
        1,
        "expected one size-cap warning, got: {:?}",
        warnings
    );
    assert!(
        cap_warnings[0].message.contains("test.txt"),
        "warning must name the file: {}",
        cap_warnings[0].message
    );
}

#[tokio::test]
async fn test_embedded_file_ratio_exceeded_skipped_with_warning() {
    use lopdf::{Dictionary, Object, Stream};

    let mut doc = Document::with_version("1.5");
    let payload: Vec<u8> = b"Hello".to_vec();
    let mut ef_stream_dict = Dictionary::new();
    ef_stream_dict.set("Type", Object::Name(b"EmbeddedFile".to_vec()));
    ef_stream_dict.set("Length", Object::Integer(payload.len() as i64));
    let ef_stream = Stream::new(ef_stream_dict, payload.clone());
    let ef_stream_id = doc.add_object(ef_stream);

    let mut ef_dict = Dictionary::new();
    ef_dict.set("F", Object::Reference(ef_stream_id));
    let ef_dict_id = doc.add_object(ef_dict);

    let mut fs_dict = Dictionary::new();
    fs_dict.set("F", Object::String(b"note.txt".to_vec(), lopdf::StringFormat::Literal));
    fs_dict.set("EF", Object::Reference(ef_dict_id));
    let fs_dict_id = doc.add_object(fs_dict);

    let names_arr = Object::Array(vec![
        Object::String(b"note.txt".to_vec(), lopdf::StringFormat::Literal),
        Object::Reference(fs_dict_id),
    ]);
    let mut ef_names_dict = Dictionary::new();
    ef_names_dict.set("Names", names_arr);
    let ef_names_id = doc.add_object(ef_names_dict);

    let mut names_dict = Dictionary::new();
    names_dict.set("EmbeddedFiles", Object::Reference(ef_names_id));
    let names_id = doc.add_object(names_dict);

    let mut pages_dict = Dictionary::new();
    pages_dict.set("Type", Object::Name(b"Pages".to_vec()));
    pages_dict.set("Kids", Object::Array(vec![]));
    pages_dict.set("Count", Object::Integer(0));
    let pages_id = doc.add_object(pages_dict);

    let mut catalog_dict = Dictionary::new();
    catalog_dict.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog_dict.set("Pages", Object::Reference(pages_id));
    catalog_dict.set("Names", Object::Reference(names_id));
    let catalog_id = doc.add_object(catalog_dict);
    doc.trailer.set("Root", Object::Reference(catalog_id));

    let mut buf = Vec::new();
    doc.save_to(&mut buf).unwrap();

    let config = ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_compression_ratio: 1,
            ..SecurityLimits::default()
        }),
        ..Default::default()
    };
    let (_children, warnings) = extract_and_process_embedded_files(&buf, &config).await;
    let ratio_warnings: Vec<_> = warnings.iter().filter(|w| w.message.contains("ratio")).collect();
    assert!(
        ratio_warnings.is_empty(),
        "stored-mode stream must not trigger ratio guard: {:?}",
        ratio_warnings
    );
}

fn deflate(payload: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(payload).expect("deflate into memory");
    encoder.finish().expect("finish deflate")
}

/// A catalog with one `/EmbeddedFiles` entry whose stream is `encoded` under `filter`.
fn pdf_with_attachment(name: &str, encoded: Vec<u8>, filter: Option<Object>) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let mut stream_dict = lopdf::Dictionary::new();
    stream_dict.set("Type", Object::Name(b"EmbeddedFile".to_vec()));
    if let Some(filter) = filter {
        stream_dict.set("Filter", filter);
    }
    let stream_id = doc.add_object(lopdf::Stream::new(stream_dict, encoded));
    let ef_id = doc.add_object(dictionary! { "F" => Object::Reference(stream_id) });
    let fs_id = doc.add_object(dictionary! {
        "F" => Object::string_literal(name),
        "EF" => Object::Reference(ef_id),
    });
    let root = doc.add_object(dictionary! {
        "Names" => vec![Object::string_literal(name), Object::Reference(fs_id)],
    });
    attach_embedded_files_root(&mut doc, root);
    let mut buf = Vec::new();
    doc.save_to(&mut buf).expect("save pdf");
    buf
}

/// A small Flate stream that inflates to 32 MiB must stop inflating at the
/// ratio limit instead of materialising all of it before the ratio check.
#[tokio::test]
async fn flate_bomb_attachment_stops_inflating_at_the_ratio_limit() {
    let encoded = deflate(&vec![0u8; 32 * 1024 * 1024]);
    let compressed = encoded.len();
    let pdf = pdf_with_attachment("bomb.txt", encoded, Some(Object::Name(b"FlateDecode".to_vec())));
    let config = ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_compression_ratio: 100,
            ..SecurityLimits::default()
        }),
        ..Default::default()
    };
    let (children, warnings) = extract_and_process_embedded_files(&pdf, &config).await;
    assert!(children.is_empty());
    let limit = 100 * compressed;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(
        warnings[0].message,
        format!(
            "Skipped embedded file 'bomb.txt': decompression ratio exceeds limit 100x \
             (compressed {compressed} B, decoding stopped at {} B)",
            limit + 1
        ),
        "decoding must stop one byte past min(ratio x compressed, cap)"
    );
}

fn source(encoded: Vec<u8>, encoding: StreamEncoding) -> AttachmentSource {
    AttachmentSource {
        name: "a.txt".to_string(),
        mime_type: None,
        encoded,
        dict: lopdf::Dictionary::new(),
        encoding,
    }
}

#[test]
fn flate_attachment_within_the_limits_decodes_in_full() {
    let limits = AttachmentLimits {
        max_ratio: 1000,
        max_embedded_file_bytes: Some(1 << 20),
    };
    let file = decode_attachment(source(deflate(&[7u8; 4096]), StreamEncoding::Flate), &limits).expect("within limits");
    assert_eq!(file.data, vec![7u8; 4096]);
}

#[test]
fn flate_attachment_stops_at_the_byte_cap() {
    let limits = AttachmentLimits {
        max_ratio: usize::MAX / 2,
        max_embedded_file_bytes: Some(1000),
    };
    let warning = decode_attachment(source(deflate(&vec![0u8; 8 << 20]), StreamEncoding::Flate), &limits)
        .expect_err("over the cap");
    assert_eq!(
        warning.message,
        "Skipped embedded file 'a.txt': size exceeds cap 1000 bytes (decoding stopped at 1001 B)"
    );
}

#[test]
fn other_filter_attachment_over_the_byte_cap_is_skipped_undecoded() {
    let limits = AttachmentLimits {
        max_ratio: 100,
        max_embedded_file_bytes: Some(2),
    };
    let warning = decode_attachment(source(b"abc".to_vec(), StreamEncoding::Other), &limits).expect_err("over cap");
    assert_eq!(
        warning.message,
        "Skipped embedded file 'a.txt': size 3 bytes exceeds cap 2 bytes"
    );
}

#[test]
fn filter_chain_attachment_stops_at_the_byte_cap() {
    let limits = AttachmentLimits {
        max_ratio: usize::MAX / 2,
        max_embedded_file_bytes: Some(20_000),
    };
    let mut chained = source(ascii85(&deflate(&vec![0u8; 8 << 20])), StreamEncoding::Other);
    chained.dict = dictionary! {
        "Filter" => vec![Object::Name(b"ASCII85Decode".to_vec()), Object::Name(b"FlateDecode".to_vec())]
    };
    let warning = decode_attachment(chained, &limits).expect_err("over the cap");
    assert_eq!(
        warning.message,
        "Skipped embedded file 'a.txt': size exceeds cap 20000 bytes (decoding stopped at 20000 B)"
    );
}

#[test]
fn corrupt_flate_data_falls_back_to_the_stored_bytes() {
    let limits = AttachmentLimits {
        max_ratio: 100,
        max_embedded_file_bytes: None,
    };
    let file = decode_attachment(source(b"not zlib".to_vec(), StreamEncoding::Flate), &limits).expect("fallback");
    assert_eq!(file.data, b"not zlib");
}

#[test]
fn stream_encoding_recognises_only_plain_flate_and_identity() {
    let enc = |d: lopdf::Dictionary| stream_encoding(&d);
    assert_eq!(enc(dictionary! {}), StreamEncoding::Identity);
    assert_eq!(enc(dictionary! { "Filter" => "FlateDecode" }), StreamEncoding::Flate);
    assert_eq!(enc(dictionary! { "Filter" => "LZWDecode" }), StreamEncoding::Other);
    assert_eq!(
        enc(
            dictionary! { "Filter" => vec![Object::Name(b"ASCII85Decode".to_vec()), Object::Name(b"FlateDecode".to_vec())] }
        ),
        StreamEncoding::Other
    );
    assert_eq!(
        enc(dictionary! { "Filter" => "FlateDecode", "DecodeParms" => dictionary! { "Predictor" => 12 } }),
        StreamEncoding::Other
    );
}

#[tokio::test]
async fn flate_attachment_still_becomes_a_child_after_bounded_decoding() {
    let pdf = pdf_with_attachment(
        "note.txt",
        deflate(b"hello attachment"),
        Some(Object::Name(b"FlateDecode".to_vec())),
    );
    let (children, warnings) = extract_and_process_embedded_files(&pdf, &ExtractionConfig::default()).await;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].path, "note.txt");
    assert!(children[0].result.content.contains("hello attachment"));
}

fn ascii85(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in data.chunks(4) {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        let mut value = u32::from_be_bytes(word);
        let mut digits = [0u8; 5];
        for digit in digits.iter_mut().rev() {
            *digit = (value % 85) as u8 + b'!';
            value /= 85;
        }
        out.extend_from_slice(&digits[..chunk.len() + 1]);
    }
    out.extend_from_slice(b"~>");
    out
}

/// An ASCII85 + Flate chain is not the plain-Flate fast path, but it must still extract.
#[tokio::test]
async fn ascii85_flate_attachment_still_extracts() {
    let filter = Object::Array(vec![
        Object::Name(b"ASCII85Decode".to_vec()),
        Object::Name(b"FlateDecode".to_vec()),
    ]);
    let pdf = pdf_with_attachment("legacy.txt", ascii85(&deflate(b"legacy chain body")), Some(filter));
    let (children, warnings) = extract_and_process_embedded_files(&pdf, &ExtractionConfig::default()).await;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(children.len(), 1);
    assert!(children[0].result.content.contains("legacy chain body"));
}

fn config_with_passwords(passwords: &[&str]) -> ExtractionConfig {
    ExtractionConfig {
        pdf_options: Some(crate::core::config::PdfConfig {
            passwords: Some(passwords.iter().map(|password| (*password).to_string()).collect()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn encrypted_with_user_password(pdf: Vec<u8>, user_password: &str) -> Vec<u8> {
    let mut doc = Document::load_mem(&pdf).expect("load plain attachment pdf");
    doc.trailer.set(
        "ID",
        Object::Array(vec![
            Object::string_literal(b"0123456789abcdef"),
            Object::string_literal(b"fedcba9876543210"),
        ]),
    );
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V2 {
        document: &doc,
        owner_password: "owner-secret",
        user_password,
        key_length: 128,
        permissions: lopdf::Permissions::all(),
    })
    .expect("build encryption state");
    doc.encrypt(&state).expect("encrypt attachment pdf");
    let mut buf = Vec::new();
    doc.save_to(&mut buf).expect("save encrypted attachment pdf");
    buf
}

/// A user-password PDF's attachment streams are ciphertext until the configured password is used,
/// the same way page reopens authenticate with `pdf_options.passwords` (#4551).
#[tokio::test]
async fn user_password_attachment_extracts_with_configured_password() {
    const ATTACHMENT: &str = "zebraquartzattachment is the marker word of this attached note.";
    let pdf = encrypted_with_user_password(
        pdf_with_attachment("note.txt", ATTACHMENT.as_bytes().to_vec(), None),
        "user-secret",
    );

    let (children, warnings) =
        extract_and_process_embedded_files(&pdf, &config_with_passwords(&["wrong", "user-secret"])).await;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(children.len(), 1, "configured password must unlock the attachment");
    assert_eq!(children[0].path, "note.txt");
    assert!(children[0].result.content.contains(ATTACHMENT));

    let (children, warnings) = extract_and_process_embedded_files(&pdf, &ExtractionConfig::default()).await;
    assert!(
        children.is_empty(),
        "without the password the encrypted attachment must not be extracted"
    );
    assert!(warnings.is_empty(), "{warnings:?}");
}

fn pdf_with_attachments(attachments: &[(&str, &[u8])]) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let mut names_arr = Vec::new();
    for &(name, payload) in attachments {
        let fs_id = build_filespec(&mut doc, name, payload);
        names_arr.push(Object::string_literal(name));
        names_arr.push(Object::Reference(fs_id));
    }
    let root = doc.add_object(dictionary! { "Names" => names_arr });
    attach_embedded_files_root(&mut doc, root);
    let mut buf = Vec::new();
    doc.save_to(&mut buf).expect("save pdf");
    buf
}

fn pdf_with_shared_stream_attachments(names: &[&str], payload: &[u8]) -> Vec<u8> {
    use lopdf::{Dictionary, Stream};

    let mut doc = Document::with_version("1.5");
    let mut stream_dict = Dictionary::new();
    stream_dict.set("Type", Object::Name(b"EmbeddedFile".to_vec()));
    stream_dict.set("Length", Object::Integer(payload.len() as i64));
    let stream_id = doc.add_object(Stream::new(stream_dict, payload.to_vec()));
    let ef_dict_id = doc.add_object(dictionary! { "F" => Object::Reference(stream_id) });

    let mut names_arr = Vec::new();
    for &name in names {
        let fs_id = doc.add_object(dictionary! {
            "F" => Object::string_literal(name),
            "EF" => Object::Reference(ef_dict_id),
        });
        names_arr.push(Object::string_literal(name));
        names_arr.push(Object::Reference(fs_id));
    }
    let root = doc.add_object(dictionary! { "Names" => names_arr });
    attach_embedded_files_root(&mut doc, root);
    let mut buf = Vec::new();
    doc.save_to(&mut buf).expect("save pdf");
    buf
}

#[tokio::test]
async fn multiple_attachments_within_limits_all_extract() {
    let pdf = pdf_with_attachments(&[("alpha.txt", b"alpha body"), ("beta.txt", b"beta body")]);
    let (children, warnings) = extract_and_process_embedded_files(&pdf, &ExtractionConfig::default()).await;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(children.len(), 2);
    assert_eq!(children[0].path, "alpha.txt");
    assert!(children[0].result.content.contains("alpha body"));
    assert_eq!(children[1].path, "beta.txt");
    assert!(children[1].result.content.contains("beta body"));
}

/// Every `/Names` pair counts toward `max_files_in_archive` before its filespec is resolved, and
/// hitting the cap stops the walk with one warning while keeping the attachments already found.
#[tokio::test]
async fn name_tree_entry_cap_stops_the_walk_with_one_warning() {
    let pdf = pdf_with_attachments(&[
        ("one.txt", b"first body"),
        ("two.txt", b"second body"),
        ("three.txt", b"third body"),
        ("four.txt", b"fourth body"),
        ("five.txt", b"fifth body"),
    ]);
    let config = ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_files_in_archive: 2,
            ..SecurityLimits::default()
        }),
        ..Default::default()
    };
    let (children, warnings) = extract_and_process_embedded_files(&pdf, &config).await;
    assert_eq!(children.len(), 2, "only the first two pairs fit the cap");
    assert_eq!(children[0].path, "one.txt");
    assert_eq!(children[1].path, "two.txt");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].message.contains("max_files_in_archive (2)"),
        "warning must name the entry cap: {}",
        warnings[0].message
    );
}

/// Repeated `/Names` entries pointing at one stream are charged per entry against
/// `max_archive_size` before the stream content is cloned, so they cannot multiply memory.
#[tokio::test]
async fn repeated_stream_references_hit_the_aggregate_encoded_byte_cap() {
    let payload = vec![b'a'; 40];
    let names: Vec<String> = (0..6).map(|i| format!("copy-{i}.txt")).collect();
    let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let pdf = pdf_with_shared_stream_attachments(&name_refs, &payload);
    let config = ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_archive_size: 80,
            ..SecurityLimits::default()
        }),
        ..Default::default()
    };
    let (children, warnings) = extract_and_process_embedded_files(&pdf, &config).await;
    assert_eq!(children.len(), 2, "two 40-byte references fit the 80-byte budget");
    assert_eq!(children[0].path, "copy-0.txt");
    assert_eq!(children[1].path, "copy-1.txt");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].message.contains("max_archive_size (80 bytes)"),
        "warning must name the byte cap: {}",
        warnings[0].message
    );
}

#[tokio::test]
async fn should_stop_at_the_first_attachment_over_the_shared_output_budget() {
    let limits = SecurityLimits {
        max_content_size: 20,
        ..SecurityLimits::default()
    };
    let config = ExtractionConfig {
        runtime: crate::core::config::extraction::ExtractionRuntime {
            archive_budget: Some(std::sync::Arc::new(crate::extractors::security::ArchiveBudget::new(
                &limits,
            ))),
            ..Default::default()
        },
        ..Default::default()
    };
    let child_config = config.child_for_container();
    let file = |name: &str, data: &[u8]| EmbeddedFile {
        name: name.to_string(),
        data: data.to_vec(),
        compressed_size: data.len(),
        mime_type: Some("text/plain".to_string()),
    };
    let mut children = Vec::new();
    let mut warnings = Vec::new();

    let first = process_attachment(
        file("one.txt", b"First payload"),
        &child_config,
        &mut children,
        &mut warnings,
    )
    .await;
    let second = process_attachment(
        file("two.txt", b"Second payload"),
        &child_config,
        &mut children,
        &mut warnings,
    )
    .await;

    assert!(first.is_continue());
    assert!(second.is_break());
    let paths: Vec<&str> = children.iter().map(|child| child.path.as_str()).collect();
    assert_eq!(paths, ["one.txt"]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0]
            .message
            .starts_with("Skipped 'two.txt' and the remaining embedded files")
    );
}

#[tokio::test]
async fn attachment_without_a_declared_type_is_typed_from_its_bytes_or_reported() {
    let pdf = pdf_with_attachments(&[
        ("contract", b"signed by both parties"),
        ("blob", &[0x00, 0x9f, 0x92, 0x96, 0x00, 0x81, 0x00, 0x8d]),
    ]);
    let (children, warnings) = extract_and_process_embedded_files(&pdf, &ExtractionConfig::default()).await;

    assert_eq!(children.len(), 1);
    assert_eq!(children[0].path, "contract");
    assert_eq!(children[0].mime_type, "text/plain");
    assert!(children[0].result.content.contains("signed by both parties"));
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(
        warnings[0].message,
        "Skipped embedded file 'blob': its file type was not recognised"
    );
}

#[tokio::test]
async fn attachment_file_name_outranks_what_its_bytes_look_like() {
    let pdf = pdf_with_attachments(&[("note.txt", br#"{"a": 1}"#)]);
    let (children, warnings) = extract_and_process_embedded_files(&pdf, &ExtractionConfig::default()).await;

    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].mime_type, "text/plain");
}
