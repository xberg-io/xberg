#![cfg(feature = "office")]
//! Stored text extraction from DjVu documents (GH#5767).

use std::path::Path;

use xberg::extractors::security::SecurityLimits;
use xberg::{
    ExtractInput, ExtractedDocument, ExtractionConfig, OutputFormat, PageConfig, Result, XbergError, detect_mime_type,
    detect_mime_type_from_bytes, extract,
};

const FIXTURE: &[u8] = include_bytes!("fixtures/djvu/text-layer.djvu");
const MIME_TYPE: &str = "image/vnd.djvu";
const FIRST: &str = "The harbour café opened\nbefore sunrise.";
const SECOND: &str = "Κύμα 42 metres.";
const LAST: &str = "Last page of the log.";

fn plain() -> ExtractionConfig {
    ExtractionConfig {
        output_format: OutputFormat::Plain,
        ..Default::default()
    }
}

fn limited(limits: SecurityLimits) -> ExtractionConfig {
    ExtractionConfig {
        security_limits: Some(limits),
        ..plain()
    }
}

async fn read_with(bytes: &[u8], config: &ExtractionConfig) -> Result<ExtractedDocument> {
    let input = ExtractInput::from_bytes(bytes.to_vec(), MIME_TYPE, None);
    let mut output = extract(input, config).await?;
    Ok(output.results.remove(0))
}

async fn read(bytes: &[u8]) -> Result<ExtractedDocument> {
    read_with(bytes, &plain()).await
}

fn warnings(document: &ExtractedDocument) -> Vec<&str> {
    document
        .processing_warnings
        .iter()
        .map(|warning| warning.message.as_ref())
        .collect()
}

fn chunk(id: &[u8], data: &[u8]) -> Vec<u8> {
    let mut bytes = id.to_vec();
    bytes.extend_from_slice(&(data.len() as u32).to_be_bytes());
    bytes.extend_from_slice(data);
    bytes.resize(bytes.len().next_multiple_of(2), 0);
    bytes
}

fn form(kind: &[u8], chunks: &[Vec<u8>]) -> Vec<u8> {
    chunk(b"FORM", &[kind, &chunks.concat()].concat())
}

fn file(form: Vec<u8>) -> Vec<u8> {
    [b"AT&T".to_vec(), form].concat()
}

/// An uncompressed text chunk without zones.
fn text_chunk(text: &[u8]) -> Vec<u8> {
    chunk(b"TXTa", &[&(text.len() as u32).to_be_bytes()[1..], text, &[1]].concat())
}

#[test]
fn detects_djvu_by_suffix_and_content() {
    for name in ["scan.djvu", "SCAN.DJV"] {
        assert_eq!(detect_mime_type(name.to_owned(), false).unwrap(), MIME_TYPE);
    }
    assert_eq!(detect_mime_type_from_bytes(FIXTURE).unwrap(), MIME_TYPE);
}

#[tokio::test]
async fn reads_a_bundled_document_from_a_file_in_page_order() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/djvu/text-layer.djvu");
    let config = ExtractionConfig {
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..plain()
    };
    let output = extract(ExtractInput::from_uri(path.to_str().unwrap()), &config)
        .await
        .unwrap();
    let document = &output.results[0];

    assert_eq!(document.mime_type, MIME_TYPE);
    assert_eq!(document.content.trim(), format!("{FIRST}\n\n{SECOND}\n\n{LAST}"));
    assert_eq!(document.metadata.pages.as_ref().unwrap().total_count, 3);
    let pages = &document.pages;
    let page = |number: u32| {
        pages
            .iter()
            .find(|page| page.page_number == number)
            .map(|page| page.content.trim())
    };
    assert_eq!(page(1), Some(format!("{FIRST}\n\n{SECOND}").as_str()));
    assert!(page(2).is_none_or(str::is_empty));
    assert_eq!(page(3), Some(LAST));
    assert_eq!(
        warnings(document),
        ["1 of 3 DjVu pages have no stored text layer; page images are not decoded"]
    );
}

#[tokio::test]
async fn reads_an_uncompressed_text_chunk_of_a_single_page() {
    let text = "First column\u{b}Second column\u{1d}\u{1f}Caf\u{e9}\n";
    let document = read(&file(form(b"DJVU", &[text_chunk(text.as_bytes())])))
        .await
        .unwrap();
    assert_eq!(document.content.trim(), "First column\n\nSecond column\n\nCafé");
    assert!(document.processing_warnings.is_empty());
}

#[tokio::test]
async fn an_image_only_document_is_empty_with_a_warning() {
    let document = read(&file(form(b"DJVU", &[chunk(b"Sjbz", b"mask")]))).await.unwrap();
    assert_eq!(document.content, "");
    assert_eq!(document.metadata.pages.as_ref().unwrap().total_count, 1);
    assert_eq!(
        warnings(&document),
        ["1 of 1 DjVu pages have no stored text layer; page images are not decoded"]
    );
}

#[tokio::test]
async fn a_truncated_document_keeps_the_pages_before_the_cut() {
    let document = read(&FIXTURE[..FIXTURE.len() - 20]).await.unwrap();
    assert_eq!(document.content.trim(), format!("{FIRST}\n\n{SECOND}"));
    assert_eq!(document.metadata.pages.as_ref().unwrap().total_count, 3);
    assert_eq!(
        warnings(&document),
        [
            "1 of 3 DjVu pages have no stored text layer; page images are not decoded",
            "Skipped 1 of 3 DjVu pages because they are damaged or truncated",
        ]
    );
}

#[tokio::test]
async fn a_page_cut_after_its_text_keeps_the_text_with_a_warning() {
    let bytes = file(form(b"DJVU", &[text_chunk(b"harbour log"), chunk(b"Sjbz", b"mask")]));
    let document = read(&bytes[..bytes.len() - 2]).await.unwrap();
    assert_eq!(document.content.trim(), "harbour log");
    assert_eq!(
        warnings(&document),
        ["1 of 1 DjVu pages are truncated after their text layer; the text is complete"]
    );
}

#[tokio::test]
async fn damaged_components_keep_the_page_numbers() {
    let offsets: Vec<usize> = (1..FIXTURE.len() - 4)
        .filter(|&start| &FIXTURE[start..start + 4] == b"FORM")
        .skip(1)
        .collect();
    let config = limited(SecurityLimits {
        max_pages: Some(3),
        ..Default::default()
    });
    let damaged = |kind: &[u8], position: usize, value: &[u8]| {
        let offset = *offsets
            .iter()
            .find(|&&start| &FIXTURE[start + 8..start + 12] == kind)
            .unwrap();
        let mut bytes = FIXTURE.to_vec();
        bytes[offset + position..][..value.len()].copy_from_slice(value);
        bytes
    };

    let shared = read_with(&damaged(b"DJVI", 0, b"BAD!"), &config).await.unwrap();
    assert_eq!(shared.metadata.pages.as_ref().unwrap().total_count, 3);
    assert_eq!(shared.content.trim(), format!("{FIRST}\n\n{SECOND}\n\n{LAST}"));

    // The chunk identifier, then the component type: unknown, and two types that are not pages.
    for (position, value) in [(0, b"BAD!"), (8, b"DJVX"), (8, b"DJVI"), (8, b"THUM")] {
        let document = read_with(&damaged(b"DJVU", position, value), &config).await.unwrap();
        assert_eq!(document.metadata.pages.as_ref().unwrap().total_count, 3);
        assert_eq!(document.content.trim(), LAST);
        assert!(warnings(&document)[1].starts_with("Skipped 1 of 3 DjVu pages"));
    }
}

#[tokio::test]
async fn an_unidentified_component_leaves_later_text_without_page_numbers() {
    // The directory has offsets but no flags, and the second component is not a chunk.
    let pages = [
        form(b"DJVU", &[text_chunk(b"before")]),
        b"BAD!".repeat(4),
        form(b"DJVU", &[text_chunk(b"after")]),
    ];
    let directory_length = 3 + 4 * pages.len();
    let mut offset = 4 + 12 + 8 + directory_length.next_multiple_of(2);
    let mut directory = vec![0x81, 0, pages.len() as u8];
    for page in &pages {
        directory.extend_from_slice(&(offset as u32).to_be_bytes());
        offset += page.len();
    }
    let bytes = file(form(b"DJVM", &[chunk(b"DIRM", &directory), pages.concat()]));
    let config = ExtractionConfig {
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..plain()
    };

    let document = read_with(&bytes, &config).await.unwrap();
    assert_eq!(document.content.trim(), "before\n\nafter");
    assert_eq!(document.metadata.pages.as_ref().unwrap().total_count, 2);
    assert_eq!(
        warnings(&document),
        [
            "Skipped 1 unreadable DjVu components that may be pages; the page count leaves them out, and the text after the first one has no page numbers"
        ]
    );
    let pages = &document.pages;
    assert!(
        pages
            .iter()
            .any(|page| page.page_number == 1 && page.content.trim() == "before")
    );
    assert!(pages.iter().all(|page| !page.content.contains("after")), "{pages:?}");
}

#[tokio::test]
async fn invalid_utf8_is_replaced_with_a_warning() {
    let document = read(&file(form(b"DJVU", &[text_chunk(b"Caf\xe9 log")]))).await.unwrap();
    assert_eq!(document.content.trim(), "Caf\u{fffd} log");
    assert!(warnings(&document)[0].contains("not valid UTF-8"));
}

#[tokio::test]
async fn malformed_documents_are_parsing_errors() {
    let directory = |data: &[u8]| file(form(b"DJVM", &[chunk(b"DIRM", data)]));
    let mut bad_length = text_chunk(b"log");
    bad_length[8] = 0xff;
    for (name, bytes, message) in [
        ("magic only", b"AT&T".to_vec(), "Invalid DjVu container"),
        ("not a form", file(chunk(b"DIRM", b"DJVU")), "Invalid DjVu container"),
        ("shared data", file(form(b"DJVI", &[])), "without a page"),
        ("no directory", file(form(b"DJVM", &[])), "no component directory"),
        ("short directory", directory(&[0x81, 0]), "directory is damaged"),
        (
            "missing offsets",
            directory(&[0x81, 0xff, 0xff, 0, 0]),
            "directory is damaged",
        ),
        (
            "old directory",
            directory(&[0x80, 0, 0]),
            "Unsupported DjVu component directory",
        ),
        ("no pages", directory(&[0x81, 0, 0]), "has no pages"),
        ("indirect", directory(&[0x01, 0, 1]), "separate files"),
        (
            "offset past the end",
            directory(&[0x81, 0, 1, 0xff, 0xff, 0xff, 0xff]),
            "1 unreadable components may be pages",
        ),
        (
            "text length past the chunk",
            file(form(b"DJVU", &[bad_length])),
            "1 of 1 pages",
        ),
        (
            "text chunk without a length",
            file(form(b"DJVU", &[chunk(b"TXTa", &[0])])),
            "1 of 1 pages",
        ),
        (
            "cut chunk header",
            file(form(b"DJVU", &[b"TXTz".to_vec()])),
            "1 of 1 pages",
        ),
        (
            "text chunk that is not compressed text",
            file(form(b"DJVU", &[chunk(b"TXTz", b"plain")])),
            "1 of 1 pages",
        ),
    ] {
        match read(&bytes).await {
            Err(error @ XbergError::Parsing { .. }) => assert!(error.to_string().contains(message), "{name}: {error}"),
            other => panic!("{name}: {other:?}"),
        }
    }
}

#[tokio::test]
async fn security_limits_bound_pages_text_and_work() {
    let page = form(b"DJVU", &[text_chunk(b"log")]);
    for (name, bytes, limits) in [
        (
            "pages",
            FIXTURE.to_vec(),
            SecurityLimits {
                max_pages: Some(2),
                ..Default::default()
            },
        ),
        (
            "decompressed text",
            FIXTURE.to_vec(),
            SecurityLimits {
                max_content_size: 100,
                ..Default::default()
            },
        ),
        (
            "stored text",
            file(page),
            SecurityLimits {
                max_content_size: 5,
                ..Default::default()
            },
        ),
        (
            "replaced text",
            // 3 length bytes, 10 invalid bytes and a zone byte, which grow by 20 bytes.
            file(form(b"DJVU", &[text_chunk(&[0xff; 10])])),
            SecurityLimits {
                max_content_size: 33,
                ..Default::default()
            },
        ),
        (
            "chunks",
            file(form(b"DJVU", &vec![chunk(b"NOTE", b""); 50])),
            SecurityLimits {
                max_iterations: 20,
                ..Default::default()
            },
        ),
    ] {
        let result = read_with(&bytes, &limited(limits)).await;
        assert!(matches!(result, Err(XbergError::Security { .. })), "{name}: {result:?}");
    }
    let config = limited(SecurityLimits {
        max_pages: Some(3),
        ..Default::default()
    });
    assert!(read_with(FIXTURE, &config).await.unwrap().content.contains(LAST));
}
