//! Measures the largest heap block requested while a memory-mapped DOCX is extracted from its
//! path: a copy of the mapped file shows up as one block at least as large as the file.
//!
//! The binary has its own counting global allocator, so it runs as one test: other tests in
//! the same process would add their allocations to the measurement.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test binaries print by design; org logging policy exempts tests

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};

use xberg::core::config::{ExtractInput, ExtractionConfig};
use zip::write::SimpleFileOptions;

struct Counting;

static LARGEST: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every method forwards to `System` with the caller's arguments unchanged and only
// records the requested size, so the `GlobalAlloc` contract of `System` carries over. ~keep
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LARGEST.fetch_max(layout.size(), Ordering::SeqCst);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        LARGEST.fetch_max(layout.size(), Ordering::SeqCst);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        LARGEST.fetch_max(new_size, Ordering::SeqCst);
        unsafe { System.realloc(pointer, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Bytes of an unreferenced, uncompressed package part: far above the size from which a path is
/// memory-mapped, and far above any block the parser needs for the one paragraph.
const PADDING: usize = 32 * 1024 * 1024;

fn write_docx(path: &std::path::Path) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let parts: [(&str, &str); 3] = [
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        ),
        (
            "word/document.xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Mapped path source</w:t></w:r></w:p></w:body></w:document>"#,
        ),
    ];
    for (name, xml) in parts {
        zip.start_file(name, stored).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    }
    zip.start_file("word/media/unreferenced.bin", stored).unwrap();
    zip.write_all(&vec![b'X'; PADDING]).unwrap();
    zip.finish().unwrap();
}

#[tokio::test]
async fn docx_path_extraction_does_not_copy_the_mapped_file_to_the_heap() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("large.docx");
    write_docx(&path);
    let file_size = usize::try_from(std::fs::metadata(&path).unwrap().len()).unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let input = ExtractInput::from_uri(path.to_str().unwrap());

    LARGEST.store(0, Ordering::SeqCst);
    let output = xberg::extract(input, &config).await.unwrap();
    let largest = LARGEST.load(Ordering::SeqCst);

    println!("file: {file_size} bytes, largest allocation: {largest} bytes");
    assert_eq!(output.results[0].content.trim(), "Mapped path source");
    assert!(
        largest < PADDING,
        "a {largest} byte block was allocated for a {file_size} byte file"
    );
}
