//! Corpus golden for `table_to_markdown`: compares, per extracted table, the free function's
//! output with the stored `Table::markdown` across `test_documents`, and optionally records or
//! compares per-document rendered content hashes.
//!
//! Run with `cargo test -p xberg --features formats --test table_markdown_corpus_golden -- --ignored --nocapture`.
//!
//! Environment:
//! - `XBERG_TABLE_GOLDEN_CONTENT_OUT=<file>` writes `<path>\t<blake3 of content>` per document.
//! - `XBERG_TABLE_GOLDEN_CONTENT_BASELINE=<file>` reports every document whose content hash
//!   differs from a previously written file and fails on any difference.
//!
//! The run prints document and table counts, lists every divergence grouped by producer and
//! cause, and fails on any divergence outside the accepted classes.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test binaries print by design

mod helpers;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use xberg::{ExtractInput, ExtractionConfig, Table, extract, table_to_markdown};

const SKIPPED_EXTENSIONS: &[&str] = &["md", "json", "py", "lock", "toml", "yaml", "yml", "sh", "gitignore"];
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const PER_FILE_TIMEOUT: Duration = Duration::from_secs(120);
const WORKERS: usize = 4;
const SAMPLES_PER_GROUP: usize = 2;
const SAMPLE_CHARS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Cause {
    /// RTF plain mode stored tab-separated text; the function returns a pipe table.
    AcceptedRtfPlain,
    /// An Excel sheet with no cells stored a heading and "*Empty sheet*"; the function returns "".
    AcceptedEmptySheet,
    Unaccepted,
}

impl Cause {
    fn label(self) -> &'static str {
        match self {
            Cause::AcceptedRtfPlain => "accepted: rtf plain mode",
            Cause::AcceptedEmptySheet => "accepted: excel empty sheet",
            Cause::Unaccepted => "UNACCEPTED",
        }
    }
}

struct Divergence {
    path: String,
    cause: Cause,
    stored: String,
    rendered: String,
}

#[derive(Default)]
struct FileReport {
    path: String,
    mime: String,
    content_hash: Option<String>,
    tables: usize,
    annotated_tables: usize,
    divergences: Vec<(String, Divergence)>,
    error: Option<String>,
}

fn classify(mime: &str, table: &Table, stored: &str, rendered: &str) -> Cause {
    if mime.contains("rtf") && stored.contains('\t') && !stored.contains('|') {
        return Cause::AcceptedRtfPlain;
    }
    if (mime.contains("sheet") || mime.contains("excel") || mime.contains("ods"))
        && table.cells.is_empty()
        && rendered.is_empty()
        && stored.contains("Empty sheet")
    {
        return Cause::AcceptedEmptySheet;
    }
    Cause::Unaccepted
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.path());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            if name == "scripts" || name == "target" {
                continue;
            }
            collect_files(&path, out);
        } else if path.is_file() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let size = path.metadata().map(|m| m.len()).unwrap_or(0);
            if !SKIPPED_EXTENSIONS.contains(&ext.as_str()) && size <= MAX_FILE_BYTES {
                out.push(path);
            }
        }
    }
}

async fn run_file(root: Arc<PathBuf>, path: PathBuf, config: Arc<ExtractionConfig>) -> FileReport {
    let rel = path
        .strip_prefix(root.as_path())
        .unwrap_or(&path)
        .to_string_lossy()
        .into_owned();
    let mut report = FileReport {
        path: rel,
        ..Default::default()
    };
    let input = ExtractInput::from_uri(path.to_string_lossy().into_owned());
    let outcome = tokio::time::timeout(PER_FILE_TIMEOUT, extract(input, &config)).await;
    let result = match outcome {
        Err(_) => {
            report.error = Some("timeout".to_string());
            return report;
        }
        Ok(Err(err)) => {
            report.error = Some(err.to_string());
            return report;
        }
        Ok(Ok(result)) => result,
    };
    if let Some(first) = result.errors.first() {
        report.error = Some(first.message.clone());
    }
    for document in result.results.iter() {
        report.mime = document.mime_type.to_string();
        report.content_hash = Some(blake3::hash(document.content.as_bytes()).to_hex().to_string());
        let producer = format!("{} / {:?}", document.mime_type, document.extraction_method);
        for table in &document.tables {
            report.tables += 1;
            report.annotated_tables += usize::from(!table.cell_annotations.is_empty());
            let rendered = table_to_markdown(table);
            if rendered != table.markdown {
                let cause = classify(&document.mime_type, table, &table.markdown, &rendered);
                report.divergences.push((
                    producer.clone(),
                    Divergence {
                        path: report.path.clone(),
                        cause,
                        stored: table.markdown.clone(),
                        rendered,
                    },
                ));
            }
        }
    }
    report
}

fn truncate(text: &str) -> String {
    text.chars().take(SAMPLE_CHARS).collect::<String>().replace('\n', "\\n")
}

#[test]
#[ignore = "walks the whole fetched test_documents corpus; run explicitly"]
fn table_to_markdown_matches_the_stored_markdown_across_the_corpus() {
    let root = helpers::get_test_documents_dir();
    let mut files = Vec::new();
    collect_files(&root, &mut files);
    assert!(
        files.len() > 500,
        "only {} corpus files found under {}; fetch test_documents first",
        files.len(),
        root.display()
    );

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(WORKERS)
        .enable_all()
        .build()
        .unwrap();
    let root = Arc::new(root);
    let config = Arc::new(ExtractionConfig::default());
    let reports: Vec<FileReport> = runtime.block_on(async {
        let permits = Arc::new(tokio::sync::Semaphore::new(WORKERS));
        let mut set = tokio::task::JoinSet::new();
        for path in files {
            let (root, config, permits) = (root.clone(), config.clone(), permits.clone());
            set.spawn(async move {
                let _permit = permits.acquire_owned().await.unwrap();
                run_file(root, path, config).await
            });
        }
        let mut reports = Vec::new();
        while let Some(joined) = set.join_next().await {
            reports.push(joined.unwrap());
        }
        reports.sort_by(|a, b| a.path.cmp(&b.path));
        reports
    });

    let documents = reports.iter().filter(|r| r.content_hash.is_some()).count();
    let errors = reports.iter().filter(|r| r.error.is_some()).count();
    let tables: usize = reports.iter().map(|r| r.tables).sum();
    let annotated: usize = reports.iter().map(|r| r.annotated_tables).sum();
    let docs_with_tables = reports.iter().filter(|r| r.tables > 0).count();

    let mut groups: BTreeMap<(Cause, String), Vec<&Divergence>> = BTreeMap::new();
    for report in &reports {
        for (producer, divergence) in &report.divergences {
            groups
                .entry((divergence.cause, producer.clone()))
                .or_default()
                .push(divergence);
        }
    }
    let divergent: usize = groups.values().map(Vec::len).sum();
    let unaccepted: usize = groups
        .iter()
        .filter(|((cause, _), _)| *cause == Cause::Unaccepted)
        .map(|(_, v)| v.len())
        .sum();

    println!("documents extracted: {documents}, extraction errors/timeouts: {errors}");
    println!("documents with tables: {docs_with_tables}, tables compared: {tables}");
    println!("tables with cell annotations: {annotated}");
    println!("divergent tables: {divergent} (unaccepted: {unaccepted})");
    for ((cause, producer), items) in &groups {
        let mut files: Vec<&str> = items.iter().map(|d| d.path.as_str()).collect();
        files.dedup();
        println!(
            "\n[{}] {producer}: {} table(s) in {} file(s)",
            cause.label(),
            items.len(),
            files.len()
        );
        for item in items.iter().take(SAMPLES_PER_GROUP) {
            println!(
                "  {}\n    stored:   {}\n    rendered: {}",
                item.path,
                truncate(&item.stored),
                truncate(&item.rendered)
            );
        }
    }

    if let Some(out) = std::env::var_os("XBERG_TABLE_GOLDEN_CONTENT_OUT") {
        let body: String = reports
            .iter()
            .filter_map(|r| r.content_hash.as_ref().map(|h| format!("{}\t{h}\n", r.path)))
            .collect();
        std::fs::write(out, body).unwrap();
    }
    let mut content_changes = 0usize;
    if let Some(baseline) = std::env::var_os("XBERG_TABLE_GOLDEN_CONTENT_BASELINE") {
        let baseline = std::fs::read_to_string(baseline).unwrap();
        let current: BTreeMap<&str, &str> = reports
            .iter()
            .filter_map(|r| r.content_hash.as_deref().map(|h| (r.path.as_str(), h)))
            .collect();
        let mut compared = 0usize;
        for line in baseline.lines() {
            let Some((path, hash)) = line.split_once('\t') else {
                continue;
            };
            compared += 1;
            if current.get(path) != Some(&hash) {
                content_changes += 1;
                println!("content changed: {path}");
            }
        }
        println!("baseline documents compared: {compared}, content changes: {content_changes}");
        assert!(compared > 0, "baseline file listed no documents");
    }

    assert!(
        tables > 0,
        "no tables were extracted from the corpus; the comparison examined nothing"
    );
    assert!(
        annotated > 0,
        "no corpus table carries cell annotations; the annotated rendering was not compared"
    );
    assert_eq!(
        unaccepted, 0,
        "{unaccepted} table(s) render differently from the stored markdown"
    );
    assert_eq!(
        content_changes, 0,
        "{content_changes} document(s) changed rendered content"
    );
}
