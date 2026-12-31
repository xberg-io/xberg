//! Test-only fixtures: page layouts with gaps and documents from the shared `test_documents/` corpus.

use std::path::PathBuf;

use xberg::types::PageBoundary;

/// Page boundaries with gaps between pages, so some offsets belong to no page.
pub fn gapped_pages(text: &str, page_bytes: usize) -> Vec<PageBoundary> {
    let mut boundaries = Vec::new();
    let mut start = 0;
    let mut page = 1;
    while start < text.len() {
        let mut end = (start + page_bytes).min(text.len());
        while !text.is_char_boundary(end) {
            end += 1;
        }
        boundaries.push(PageBoundary {
            byte_start: start,
            byte_end: end,
            page_number: page,
        });
        let mut next = (end + page_bytes / 7).min(text.len());
        while !text.is_char_boundary(next) {
            next += 1;
        }
        start = next;
        page += 1;
    }
    boundaries
}

fn test_documents_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test_documents")
}

/// Text-like documents from the shared corpus. A missing local corpus is optional.
pub fn real_documents() -> Vec<(String, String)> {
    let required = std::env::var_os("XBERG_REQUIRE_TEST_FIXTURES").is_some_and(|value| value == "1");
    read_real_documents(&test_documents_dir(), required)
}

const CORPUS_DIRS: &[&str] = &["markdown", "text", "csv", "code", "data_formats"];

fn read_real_documents(root: &std::path::Path, required: bool) -> Vec<(String, String)> {
    const EXTENSIONS: &[&str] = &[
        "md",
        "markdown",
        "mdx",
        "txt",
        "csv",
        "tsv",
        "rs",
        "py",
        "js",
        "sh",
        "toml",
        "commonmark",
    ];
    let mut documents = Vec::new();
    for dir in CORPUS_DIRS {
        let directory = root.join(dir);
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if required => panic!("required chunking corpus directory {dir}: {error}"),
            Err(_) => continue,
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| match entry {
                Ok(entry) => Some(entry.path()),
                Err(error) if required => {
                    panic!("cannot enumerate required chunking corpus directory {dir}: {error}")
                }
                Err(_) => None,
            })
            .collect();
        let before = documents.len();
        paths.sort();
        for path in paths {
            let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if !EXTENSIONS.contains(&extension) {
                continue;
            }
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) if required => panic!("cannot read required chunking fixture {}: {error}", path.display()),
                Err(_) => continue,
            };
            if text.trim().is_empty() {
                continue;
            }
            documents.push((format!("{dir}/{}", path.file_name().unwrap().to_string_lossy()), text));
        }
        assert!(
            !required || documents.len() > before,
            "required chunking corpus directory {dir} has no readable text fixtures"
        );
    }
    documents
}

#[test]
#[should_panic(expected = "required chunking corpus directory text")]
fn required_real_corpus_refuses_a_missing_directory_after_reading_another() {
    let root = tempfile::tempdir().unwrap();
    let markdown = root.path().join("markdown");
    std::fs::create_dir(&markdown).unwrap();
    std::fs::write(markdown.join("present.md"), "some content").unwrap();
    assert_eq!(read_real_documents(root.path(), false).len(), 1);
    read_real_documents(root.path(), true);
}

#[test]
#[should_panic(expected = "cannot read required chunking fixture")]
fn required_real_corpus_refuses_an_unreadable_selected_document() {
    let root = tempfile::tempdir().unwrap();
    let markdown = root.path().join("markdown");
    std::fs::create_dir(&markdown).unwrap();
    std::fs::write(markdown.join("present.md"), "some content").unwrap();
    std::fs::write(markdown.join("invalid.md"), [0xff]).unwrap();
    assert_eq!(read_real_documents(root.path(), false).len(), 1);
    read_real_documents(root.path(), true);
}

/// A JSON object with one object-valued member per line, for section-chunker tests.
pub fn json_object(size: usize, seed: u64) -> String {
    let mut rng = crate::corpus::Rng::new(seed);
    let mut out = String::from("{\n");
    let mut n = 0;
    while out.len() < size {
        n += 1;
        out.push_str(&format!(
            "  \"item_{n}\": {{\"label\": \"{}, {{x}}\", \"count\": {}, \"tags\": [\"{}\"]}},\n",
            crate::corpus::words(&mut rng, 3),
            rng.below(1000),
            rng.pick_str(crate::corpus::WORDS)
        ));
    }
    out.push_str("  \"end\": true\n}\n");
    out
}
