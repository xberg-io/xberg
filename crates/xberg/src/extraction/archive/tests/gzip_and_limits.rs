use super::*;
use ::tar::Builder as TarBuilder;
use ::zip::write::{FileOptions, ZipWriter};
use std::io::{Cursor, Write};

#[test]
fn test_extract_gzip_metadata() {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(b"Hello from gzip!").unwrap();
    let compressed = encoder.finish().unwrap();

    let metadata = extract_gzip_metadata(&compressed, &default_limits()).unwrap();
    assert_eq!(metadata.format, "GZIP");
    assert_eq!(metadata.file_count, 1);
    assert_eq!(metadata.total_size, 16);
}

#[test]
fn test_extract_gzip_text_content() {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(b"Hello from gzip!").unwrap();
    let compressed = encoder.finish().unwrap();

    let contents = extract_gzip_text_content(&compressed, &default_limits()).unwrap();
    assert_eq!(contents.len(), 1);
    assert!(contents.values().next().unwrap().contains("Hello from gzip!"));
}

#[test]
fn test_decompress_gzip() {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(b"test content").unwrap();
    let compressed = encoder.finish().unwrap();

    let decompressed = decompress_gzip(&compressed, &default_limits()).unwrap();
    assert_eq!(String::from_utf8(decompressed).unwrap(), "test content");
}

fn gzip_stream(parts: &[&[u8]]) -> Vec<u8> {
    let mut stream = Vec::new();
    for part in parts {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(part).unwrap();
        stream.extend(encoder.finish().unwrap());
    }
    stream
}

#[test]
fn should_read_gzip_input_to_its_end() {
    let mut stream = gzip_stream(&[b"first\n", b"", b"second\n"]);
    assert_eq!(decompress_gzip(&stream, &default_limits()).unwrap(), b"first\nsecond\n");

    stream.extend([0u8; 512]);
    assert_eq!(decompress_gzip(&stream, &default_limits()).unwrap(), b"first\nsecond\n");
}

#[test]
fn should_apply_the_size_limit_to_the_whole_gzip_stream() {
    let limits = SecurityLimits {
        max_archive_size: 10,
        ..Default::default()
    };
    let stream = gzip_stream(&[b"first\n", b"second\n"]);
    assert!(matches!(
        decompress_gzip(&stream, &limits),
        Err(crate::XbergError::Validation { .. })
    ));
}

fn named_gzip(name: &str, data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::GzBuilder::new()
        .filename(name)
        .write(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn should_decode_a_non_utf8_gzipped_text_file() {
    let latin1: &[u8] = b"Le caf\xe9 est tr\xe8s bon et la cr\xe8me br\xfbl\xe9e aussi.";
    let limits = default_limits();
    let budget = crate::extractors::security::ArchiveBudget::new(&limits);

    let (_, text, bytes) = extract_gzip_with_bytes(
        &named_gzip("notes.txt", latin1),
        &limits,
        &mut DecompressedBudget::shared(&budget),
    )
    .unwrap();

    assert_eq!(
        text.get("notes.txt").map(String::as_str),
        Some("Le café est très bon et la crème brûlée aussi.")
    );
    assert_eq!(bytes.get("notes.txt").map(Vec::as_slice), Some(latin1));
}

#[test]
fn should_decode_a_non_utf8_gzipped_text_file_without_a_stored_name() {
    let latin1: &[u8] = b"Le caf\xe9 est tr\xe8s bon et la cr\xe8me br\xfbl\xe9e aussi.";
    let binary: &[u8] = b"\x00\x01\xfe\xff\x02\x03";
    let limits = default_limits();

    for (data, expected) in [
        (latin1, Some("Le café est très bon et la crème brûlée aussi.")),
        (binary, None),
    ] {
        let budget = crate::extractors::security::ArchiveBudget::new(&limits);
        let (_, text, bytes) =
            extract_gzip_with_bytes(&gzip_stream(&[data]), &limits, &mut DecompressedBudget::shared(&budget)).unwrap();

        assert_eq!(text.get("compressed_content").map(String::as_str), expected);
        assert_eq!(bytes.get("compressed_content").map(Vec::as_slice), Some(data));
    }
}

#[test]
fn should_apply_the_content_limit_to_a_gzipped_text_file() {
    let limits = SecurityLimits {
        max_content_size: 4,
        ..Default::default()
    };
    for name in ["notes.txt", "notes"] {
        let budget = crate::extractors::security::ArchiveBudget::new(&limits);
        let result = extract_gzip_with_bytes(
            &named_gzip(name, b"five!"),
            &limits,
            &mut DecompressedBudget::shared(&budget),
        );
        assert!(matches!(result, Err(crate::XbergError::Validation { .. })), "{name}");
    }
}

#[test]
fn test_extract_gzip_invalid_data() {
    let invalid = vec![0, 1, 2, 3, 4, 5];
    let result = extract_gzip_metadata(&invalid, &default_limits());
    assert!(result.is_err());
}

#[test]
fn test_extract_gzip_empty_content() {
    use flate2::Compression;
    use flate2::write::GzEncoder;

    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let compressed = encoder.finish().unwrap();

    let metadata = extract_gzip_metadata(&compressed, &default_limits()).unwrap();
    assert_eq!(metadata.format, "GZIP");
    assert_eq!(metadata.total_size, 0);
}

#[test]
fn test_zip_too_many_files_rejected() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let options = FileOptions::<'_, '_, ()>::default();

        for i in 0..5 {
            let filename = format!("file_{}.txt", i);
            zip.start_file(&filename, options).unwrap();
            zip.write_all(b"content").unwrap();
        }
        zip.finish().unwrap();
    }

    let bytes = cursor.into_inner();
    let limits = SecurityLimits {
        max_files_in_archive: 3,
        ..SecurityLimits::default()
    };
    let result = extract_zip_metadata(&bytes, &limits);
    assert!(result.is_err());
}

#[test]
fn test_gzip_bomb_rejected() {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&[b'A'; 1024]).unwrap();
    let compressed = encoder.finish().unwrap();

    let limits = SecurityLimits {
        max_archive_size: 100,
        ..SecurityLimits::default()
    };
    let result = extract_gzip_metadata(&compressed, &limits);
    assert!(result.is_err());
}

#[test]
fn test_extract_gzip_compressed_tar_metadata() {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    let mut tar_data = Vec::new();
    {
        let mut tar = TarBuilder::new(&mut tar_data);

        let data1 = b"Hello from tar.gz!";
        let mut header1 = ::tar::Header::new_gnu();
        header1.set_path("test.txt").unwrap();
        header1.set_size(data1.len() as u64);
        header1.set_cksum();
        tar.append(&header1, &data1[..]).unwrap();

        let data2 = b"# Markdown file";
        let mut header2 = ::tar::Header::new_gnu();
        header2.set_path("readme.md").unwrap();
        header2.set_size(data2.len() as u64);
        header2.set_cksum();
        tar.append(&header2, &data2[..]).unwrap();

        tar.finish().unwrap();
    }

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&tar_data).unwrap();
    let gzip_compressed = encoder.finish().unwrap();

    let metadata = extract_gzip_metadata(&gzip_compressed, &default_limits()).unwrap();

    assert_eq!(metadata.format, "GZIP+TAR");
    assert_eq!(metadata.file_count, 2);
    assert_eq!(metadata.file_list.len(), 2);
    assert!(metadata.total_size > 0);

    let paths: Vec<&str> = metadata.file_list.iter().map(|e| e.path.as_str()).collect();
    assert!(paths.contains(&"test.txt"));
    assert!(paths.contains(&"readme.md"));
}

#[test]
fn test_extract_gzip_compressed_tar_text_content() {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    let mut tar_data = Vec::new();
    {
        let mut tar = TarBuilder::new(&mut tar_data);

        let data1 = b"Hello from tar.gz!";
        let mut header1 = ::tar::Header::new_gnu();
        header1.set_path("test.txt").unwrap();
        header1.set_size(data1.len() as u64);
        header1.set_cksum();
        tar.append(&header1, &data1[..]).unwrap();

        let data2 = b"# Markdown content";
        let mut header2 = ::tar::Header::new_gnu();
        header2.set_path("readme.md").unwrap();
        header2.set_size(data2.len() as u64);
        header2.set_cksum();
        tar.append(&header2, &data2[..]).unwrap();

        tar.finish().unwrap();
    }

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&tar_data).unwrap();
    let gzip_compressed = encoder.finish().unwrap();

    let contents = extract_gzip_text_content(&gzip_compressed, &default_limits()).unwrap();

    assert_eq!(contents.len(), 2);
    assert_eq!(contents.get("test.txt").unwrap(), "Hello from tar.gz!");
    assert_eq!(contents.get("readme.md").unwrap(), "# Markdown content");
}

#[test]
fn test_extract_gzip_compressed_tar_both() {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    let mut tar_data = Vec::new();
    {
        let mut tar = TarBuilder::new(&mut tar_data);

        let data = b"Combined test content";
        let mut header = ::tar::Header::new_gnu();
        header.set_path("combined.txt").unwrap();
        header.set_size(data.len() as u64);
        header.set_cksum();
        tar.append(&header, &data[..]).unwrap();

        tar.finish().unwrap();
    }

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&tar_data).unwrap();
    let gzip_compressed = encoder.finish().unwrap();

    let (metadata, contents) = extract_gzip(&gzip_compressed, &default_limits()).unwrap();

    assert_eq!(metadata.format, "GZIP+TAR");
    assert_eq!(metadata.file_count, 1);
    assert_eq!(contents.get("combined.txt").unwrap(), "Combined test content");
}

/// A tracing `Layer` that records the `replaced_characters` field of every emitted
/// event, keyed by whether the field was present at all.
#[derive(Clone, Default)]
struct ReplacedCharactersCapture {
    events: std::sync::Arc<std::sync::Mutex<Vec<Option<bool>>>>,
}

impl<S> tracing_subscriber::Layer<S> for ReplacedCharactersCapture
where
    S: tracing::Subscriber,
{
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
        struct Visitor(Option<bool>);
        impl tracing::field::Visit for Visitor {
            fn record_debug(&mut self, _field: &tracing::field::Field, _value: &dyn std::fmt::Debug) {}
            fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
                if field.name() == "replaced_characters" {
                    self.0 = Some(value);
                }
            }
        }
        let mut visitor = Visitor(None);
        event.record(&mut visitor);
        self.events.lock().unwrap().push(visitor.0);
    }
}

/// #395: `decode_with_provenance` reports data loss at the point the decode
/// actually happens, so it must survive into the existing lossy-decode warning
/// as a `replaced_characters` field instead of being discarded the way
/// `safe_decode` discarded it.
///
/// Deliberately not run under `quality`: there chardetng resolves arbitrary
/// bytes to a single-byte encoding that maps all of 0x00-0xFF, so nothing is
/// *replaced* -- see the identical note on
/// `extractors::text::should_warn_when_text_source_is_not_valid_utf8`.
#[cfg(not(feature = "quality"))]
#[test]
fn decode_archive_text_reports_replaced_characters_true_for_invalid_utf8() {
    use tracing_subscriber::layer::SubscriberExt as _;

    let capture = ReplacedCharactersCapture::default();
    let filter = tracing_subscriber::EnvFilter::new("warn");
    let subscriber = tracing_subscriber::registry().with(filter).with(capture.clone());

    let bytes: &[u8] = &[b'A', 0xFF, 0xFE, b'B'];
    let text = tracing::subscriber::with_default(subscriber, || decode_archive_text(bytes, "bad.txt"));

    assert!(!text.is_empty(), "decode must still return text, got {text:?}");
    let events = capture.events.lock().unwrap();
    assert_eq!(events.len(), 1, "expected exactly one warning event, got {events:?}");
    assert_eq!(
        events[0],
        Some(true),
        "expected a replaced_characters=true field on the warning, got {:?}",
        events[0]
    );
}

/// Covers per-member rejection and error naming for an oversized ZIP member's text
/// content -- NOT memory-boundedness. `extract_zip_text_content` takes `bytes: &[u8]` and
/// builds a concrete `zip::read::ZipFile` reader internally; there is no seam here to
/// substitute a counting/instrumented `Read` for it, so the actual property the `.take()`
/// exists for (the reader is never asked for more than `cap + 1` bytes) cannot be observed
/// from this test. It is covered by inspection only. What this test does prove: a member
/// whose decompressed content dwarfs `max_content_size` is rejected by a *member-scoped*
/// error that names the member, rather than surfacing only from the aggregate
/// `total_content_size` check (which, once several members have been summed, can no longer
/// report which one was responsible).
///
/// Neutralisation that must break this test: replace `.take(cap.saturating_add(1))` with
/// `.take(u64::MAX)` in `extract_zip_text_content`. That neutralisation does NOT break this test on its
/// own -- the post-read `raw.len() as u64 > cap` check a few lines below still fires and
/// still names "huge.txt", so the assertion still passes. Only removing that length check
/// too (or renaming the error's member field) would fail it, which is exactly the point:
/// this test cannot distinguish a bounded reader from an unbounded one.
/// `--features archives`.
#[test]
fn test_zip_text_content_names_offending_member_when_it_exceeds_content_cap() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let options = FileOptions::<'_, '_, ()>::default();
        zip.start_file("huge.txt", options).unwrap();
        // Highly compressible filler large enough to dwarf a tiny cap without needing a
        // gigabyte-scale allocation in the test process.
        zip.write_all(&vec![b'A'; 200_000]).unwrap();
        zip.finish().unwrap();
    }
    let bytes = cursor.into_inner();
    let limits = SecurityLimits {
        max_content_size: 1_000,
        ..SecurityLimits::default()
    };

    let result = extract_zip_text_content(
        &bytes,
        &limits,
        &mut DecompressedBudget::new(limits.max_archive_size as u64),
    );

    let error = result.expect_err("a member whose decompressed size dwarfs max_content_size must be rejected");
    let message = error.to_string();
    assert!(
        message.contains("huge.txt"),
        "the rejection must name the offending member instead of only reporting an \
         aggregate total that cannot identify one: {message}"
    );
}

/// Same defect family, different call: `extract_zip_file_bytes`. See the doc comment on
/// `test_zip_text_content_names_offending_member_when_it_exceeds_content_cap` for why this
/// covers per-member rejection and naming, not memory-boundedness.
///
/// Neutralisation that must break this test: replace `.take(cap.saturating_add(1))` with
/// `.take(u64::MAX)` in `extract_zip_file_bytes` -- and, as above, that alone does not break it, since the
/// `content.len() as u64 > cap` check still fires and still names "huge.bin".
/// `--features archives`.
#[test]
fn test_zip_file_bytes_names_offending_member_when_it_exceeds_archive_cap() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let options = FileOptions::<'_, '_, ()>::default();
        zip.start_file("huge.bin", options).unwrap();
        zip.write_all(&vec![0xABu8; 200_000]).unwrap();
        zip.finish().unwrap();
    }
    let bytes = cursor.into_inner();
    let limits = SecurityLimits {
        max_archive_size: 1_000,
        ..SecurityLimits::default()
    };

    let result = extract_zip_file_bytes(
        &bytes,
        &limits,
        &mut DecompressedBudget::new(limits.max_archive_size as u64),
    );

    let error = result.expect_err("a member whose decompressed size dwarfs max_archive_size must be rejected");
    let message = error.to_string();
    assert!(
        message.contains("huge.bin"),
        "the rejection must name the offending member instead of only reporting an \
         aggregate total that cannot identify one: {message}"
    );
}

/// TAR analogue of `test_zip_text_content_names_offending_member_when_it_exceeds_content_cap`.
/// Same limitation applies: `extract_tar_text_content` takes `bytes: &[u8]` and builds a
/// concrete `tar::Entry` reader internally, with no seam to inject a counting `Read`, so
/// this covers per-member rejection and error naming only -- memory-boundedness rests on
/// inspection.
///
/// Neutralisation that must break this test: replace `.take(cap.saturating_add(1))` with
/// `.take(u64::MAX)` in `extract_tar_text_content`. As with ZIP, that alone does not break it: the
/// `raw.len() as u64 > cap` check still fires and still names "huge.txt".
/// `--features archives`.
#[test]
fn test_tar_text_content_names_offending_member_when_it_exceeds_content_cap() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut tar = TarBuilder::new(&mut cursor);
        let data = vec![b'B'; 200_000];
        let mut header = ::tar::Header::new_gnu();
        header.set_path("huge.txt").unwrap();
        header.set_size(data.len() as u64);
        header.set_cksum();
        tar.append(&header, &data[..]).unwrap();
        tar.finish().unwrap();
    }
    let bytes = cursor.into_inner();
    let limits = SecurityLimits {
        max_content_size: 1_000,
        ..SecurityLimits::default()
    };

    let result = extract_tar_text_content(
        &bytes,
        &limits,
        &mut DecompressedBudget::new(limits.max_archive_size as u64),
    );

    let error = result.expect_err("a member whose declared size dwarfs max_content_size must be rejected");
    let message = error.to_string();
    assert!(
        message.contains("huge.txt"),
        "the rejection must name the offending member instead of only reporting an \
         aggregate total that cannot identify one: {message}"
    );
}

/// TAR analogue of `test_zip_file_bytes_names_offending_member_when_it_exceeds_archive_cap`.
///
/// Neutralisation that must break this test: replace `.take(cap.saturating_add(1))` with
/// `.take(u64::MAX)` in `extract_tar_file_bytes`. As above, that alone does not break it: the
/// `content.len() as u64 > cap` check still fires and still names "huge.bin".
/// `--features archives`.
#[test]
fn test_tar_file_bytes_names_offending_member_when_it_exceeds_archive_cap() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut tar = TarBuilder::new(&mut cursor);
        let data = vec![0xCDu8; 200_000];
        let mut header = ::tar::Header::new_gnu();
        header.set_path("huge.bin").unwrap();
        header.set_size(data.len() as u64);
        header.set_cksum();
        tar.append(&header, &data[..]).unwrap();
        tar.finish().unwrap();
    }
    let bytes = cursor.into_inner();
    let limits = SecurityLimits {
        max_archive_size: 1_000,
        ..SecurityLimits::default()
    };

    let result = extract_tar_file_bytes(
        &bytes,
        &limits,
        &mut DecompressedBudget::new(limits.max_archive_size as u64),
    );

    let error = result.expect_err("a member whose declared size dwarfs max_archive_size must be rejected");
    let message = error.to_string();
    assert!(
        message.contains("huge.bin"),
        "the rejection must name the offending member instead of only reporting an \
         aggregate total that cannot identify one: {message}"
    );
}

/// A member that is already valid UTF-8 never reaches the lossy-decode branch at
/// all, so it must not emit any warning -- and therefore no `replaced_characters`
/// field -- regardless of build configuration.
#[test]
fn decode_archive_text_emits_no_warning_for_valid_utf8() {
    use tracing_subscriber::layer::SubscriberExt as _;

    let capture = ReplacedCharactersCapture::default();
    let filter = tracing_subscriber::EnvFilter::new("warn");
    let subscriber = tracing_subscriber::registry().with(filter).with(capture.clone());

    let text = tracing::subscriber::with_default(subscriber, || {
        decode_archive_text("Hello, World!".as_bytes(), "clean.txt")
    });

    assert_eq!(text, "Hello, World!");
    assert!(
        capture.events.lock().unwrap().is_empty(),
        "valid UTF-8 must not emit a decode warning, got {:?}",
        capture.events.lock().unwrap()
    );
}

#[test]
fn gzip_budget_includes_binary_output() {
    let mut encoder = flate2::GzBuilder::new()
        .filename("data.bin")
        .write(Vec::new(), flate2::Compression::default());
    encoder.write_all(&[0xff, 0xfe, 0xfd]).unwrap();
    let bytes = encoder.finish().unwrap();

    let mut limits = default_limits();
    limits.max_archive_size = 3;
    let (metadata, text, raw) = extract_gzip_with_bytes(
        &bytes,
        &limits,
        &mut DecompressedBudget::new(limits.max_archive_size as u64),
    )
    .unwrap();
    assert_eq!(metadata.total_size, 3);
    assert!(text.is_empty());
    assert_eq!(raw["data.bin"], [0xff, 0xfe, 0xfd]);

    limits.max_archive_size = 2;
    let error = extract_gzip_with_bytes(
        &bytes,
        &limits,
        &mut DecompressedBudget::new(limits.max_archive_size as u64),
    )
    .unwrap_err();
    assert!(error.to_string().contains("data.bin"));
}

#[test]
fn zip_text_member_bom_is_stripped_and_plain_member_is_unchanged() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let options = FileOptions::<'_, '_, ()>::default();
        zip.start_file("bom.txt", options).unwrap();
        zip.write_all("\u{FEFF}caf\u{e9} bom".as_bytes()).unwrap();
        zip.start_file("plain.txt", options).unwrap();
        zip.write_all("caf\u{e9} plain".as_bytes()).unwrap();
        zip.finish().unwrap();
    }

    let bytes = cursor.into_inner();
    let contents = extract_zip_text_content(
        &bytes,
        &default_limits(),
        &mut DecompressedBudget::new(default_limits().max_archive_size as u64),
    )
    .unwrap();

    assert_eq!(contents.len(), 2);
    assert_eq!(contents.get("bom.txt").unwrap(), "caf\u{e9} bom");
    assert_eq!(contents.get("plain.txt").unwrap(), "caf\u{e9} plain");
}

#[test]
fn tar_duplicate_text_member_replaces_earlier_bom_prefixed_bytes() {
    let mut builder = TarBuilder::new(Vec::new());
    for content in ["\u{FEFF}old", "new"] {
        let mut header = ::tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, "dup.txt", content.as_bytes()).unwrap();
    }
    let bytes = builder.into_inner().unwrap();
    let limits = default_limits();

    let members = extract_tar_members(
        &bytes,
        &limits,
        &mut DecompressedBudget::new(limits.max_archive_size as u64),
        None,
        Some(limits.max_content_size as u64),
    )
    .unwrap();

    assert_eq!(members.text.get("dup.txt").unwrap(), "new");
    assert!(
        !members.bytes.contains_key("dup.txt"),
        "stale raw bytes of the replaced member must not survive"
    );
}
