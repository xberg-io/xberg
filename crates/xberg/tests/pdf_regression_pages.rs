//! Golden Markdown for single PDF pages: any change to the native Markdown output of a page in
//! `test_documents/pdf/regression_pages/` fails here, naming each page and its first differing
//! line.
//!
//! The pages are cut from public-domain and CC-licensed documents whose sources and licences are
//! recorded in `tests/fixtures/pdf/REGRESSION_PAGES_PROVENANCE.md`. The list
//! `tests/fixtures/pdf/regression_pages.sha256` names every page with its hash and is the source of
//! truth for which pages exist: a missing directory, a missing, unlisted or changed page, or a
//! snapshot set that differs from the list fails the test. Each
//! page's expected output is committed as `tests/fixtures/pdf/regression_pages/<stem>.md`.
//!
//! A second test reads the same pages with OCR (Tesseract, English) and table layout on and
//! compares each with `tests/fixtures/pdf/regression_pages_ocr/<stem>.md`. It exists because the
//! first test runs with OCR and layout off, so a regression on the OCR or table route cannot
//! change its output. It builds only with `ocr`, `layout-detection` and `bundle-tessdata-eng`; a
//! build without them does not compile it, so it never passes falsely. Two route witnesses read
//! one known scan and one known table page and check which engine produced the result: the OCR
//! backend of each OCR element, and the tables that only the layout model finds.
//! A page whose output differs between the platforms that run this suite keeps each output as a
//! recorded variant in `<snapshots>/variants/<stem>/*.md`; the page passes when its output equals its
//! golden or one variant, and a failing page prints its whole output.
//! Regenerate the snapshots only for an intentional change, then review the diff:
//! `XBERG_PDF_PAGES_GOLDEN_WRITE=1 cargo test -p xberg --features pdf --test pdf_regression_pages`.
//! The OCR snapshots are regenerated the same way with `--features pdf,ocr,layout-detection,bundle-tessdata-eng`
//! and `-- ocr_layout`; that write touches only `regression_pages_ocr/`.
//! A page whose OCR read is a known open defect is listed in `OCR_KNOWN_DEFECTS` with its issue. The OCR
//! route neither compares nor records it, so no snapshot pins the defect. A guard test for each entry
//! fails once the page reads again; the fix removes the entry and records the snapshot.
//! A page whose OCR route is judged by a caller-threshold test instead of a snapshot is listed in
//! `OCR_TARGETED_PAGES`: the OCR route neither compares nor records it, and its test in
//! `ocr_threshold_pages` reads it with an image-budget refusal that forces the embedded-image retry.
//! Write mode covers exactly the listed pages, keeps the golden of a page whose output equals one of
//! its variants, and refuses a missing or unlisted PDF. The OCR write
//! also refuses a PDF whose hash differs from the list, because it does not update the list.
//! To add a page, put its PDF in `test_documents/pdf/regression_pages/` and publish it to the corpus, add its name
//! to the list (any 64-hex hash) and run write mode; to remove one, delete its name and the file
//! and run write mode.
//!
//! The pages are bucket-fetched (`python3 test_documents/scripts/fetch_corpus.py`). A local run
//! without them may opt out with `XBERG_REGRESSION_PAGES_SKIP=1`. Each switch counts only when
//! set to `1`, and either one panics when `CI` is set.

#![allow(clippy::print_stderr)]
// ~keep: test/bench binaries print by design; org logging policy exempts tests
// The snapshots are written under `pdf` with the default features on, the set the focused
// `pdf-regression-pages` suite builds (scripts/ci/rust/run-focused-pr-tests.sh). CI Rust's x86_64
// Linux and macOS legs run them under `full` with `formula-recognition`, `classification-onnx` and
// `bundle-tessdata-eng` (scripts/ci/rust/run-unit-tests.sh), so a feature that changes native
// Markdown output fails there.
#![cfg(feature = "pdf")]

mod helpers;
use helpers::{extract_uri_document_blocking, get_test_documents_dir};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization as _;
use xberg::{ExtractionConfig, OutputFormat};

const WRITE_VAR: &str = "XBERG_PDF_PAGES_GOLDEN_WRITE";
const SKIP_VAR: &str = "XBERG_REGRESSION_PAGES_SKIP";
const OCR_PANIC_PROOF_VAR: &str = "XBERG_SNAPSHOT_OCR_PANIC_PROOF";
const TEST_COMMAND: &str = "cargo test -p xberg --features pdf --test pdf_regression_pages";
#[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
const OCR_TEST_COMMAND: &str = "cargo test -p xberg --features pdf,ocr,layout-detection,bundle-tessdata-eng \
--test pdf_regression_pages -- ocr_layout";
/// Pages whose OCR route output is a known open defect, each with its issue. The OCR route skips
/// them: a snapshot of the defective output would pin the defect, and a missing snapshot would fail
/// the run. `known_defect_ocr_pages_still_read_empty` goes red when an entry no longer applies. ~keep
#[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
const OCR_KNOWN_DEFECTS: &[(&str, &str)] = &[];
/// Pages whose OCR route is judged by a targeted caller-threshold test instead of a content
/// snapshot, each with the issue it guards. The route's default thresholds read
/// `synthetic-xobject-noise-thresholds-3691.pdf` as recognition noise, so a snapshot would only
/// pin garbage; `ocr_threshold_pages` reads it under an image-budget refusal and asserts the
/// caller's `discard_suspected_ocr_noise` policy on the embedded-image retry. ~keep
#[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
const OCR_TARGETED_PAGES: &[(&str, &str)] = &[(
    "synthetic-xobject-noise-thresholds-3691.pdf",
    "xberg-io/xberg#3691: embedded-image retry follows the caller's noise thresholds",
)];
/// CI's `RUST_MIN_STACK`: debug builds with the full feature set overflow the 2 MiB thread default.
const THREAD_STACK_BYTES: usize = 16 * 1024 * 1024;
const MAX_REPORTED: usize = 20;
/// The folder beside the goldens that holds each page's recorded variants, one subfolder per page.
const VARIANTS_DIR: &str = "variants";
const MAX_THREADS: usize = 8;
const FETCH_HINT: &str = "The corpus is fetched with: python3 test_documents/scripts/fetch_corpus.py";

/// `(file name, sha256 hex)` pairs, one per listed page.
type PageList = [(String, String)];

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pdf")
}

fn stem(name: &str) -> &str {
    name.strip_suffix(".pdf").unwrap_or(name)
}

fn snapshot_name(name: &str) -> String {
    format!("{}.md", stem(name))
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn sha256_hex(path: &Path) -> String {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    hex::encode(Sha256::digest(&bytes))
}

/// File names in `dir` with the given extension.
fn names_in(dir: &Path, extension: &str) -> std::io::Result<BTreeSet<String>> {
    Ok(std::fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == extension))
        .map(|path| file_name(&path))
        .collect())
}

/// Whether `actual` equals one of the page's recorded variants in `<snapshots>/variants/<stem>/`.
fn matches_a_variant(snapshots: &Path, name: &str, actual: &str) -> bool {
    let dir = snapshots.join(VARIANTS_DIR).join(stem(name));
    names_in(&dir, "md")
        .unwrap_or_default()
        .iter()
        .any(|file| std::fs::read_to_string(dir.join(file)).is_ok_and(|variant| variant == actual))
}

fn switch(var: &str) -> bool {
    std::env::var_os(var).is_some_and(|value| value == "1")
}

fn is_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `[A-Za-z0-9._-]+\.pdf`, so a listed name can never reach outside the pages directory.
fn is_page_name(text: &str) -> bool {
    text.strip_suffix(".pdf")
        .is_some_and(|stem| !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
}

/// Parses `sha256sum` output, `<64 lowercase hex>  <name>.pdf` per line, rejecting duplicates.
fn parse_list(text: &str) -> Vec<(String, String)> {
    let mut seen = BTreeSet::new();
    text.lines()
        .enumerate()
        .map(|(index, line)| {
            let number = index + 1;
            let (hash, name) = line
                .split_once("  ")
                .filter(|(hash, name)| is_hash(hash) && is_page_name(name))
                .unwrap_or_else(|| panic!("page list line {number}: expected `<64 hex>  <name>.pdf`, got {line:?}"));
            assert!(seen.insert(name), "page list line {number}: duplicate {name}");
            (name.to_string(), hash.to_string())
        })
        .collect()
}

fn format_list(list: &PageList) -> String {
    list.iter().map(|(name, hash)| format!("{hash}  {name}\n")).collect()
}

/// The listed pages in list order, or one message per problem: no pages listed, a missing
/// directory, a listed page missing, a page present but not listed, or (with `hashes`) a hash
/// that differs.
fn check_inputs(dir: &Path, expected: &PageList, hashes: bool) -> Result<Vec<PathBuf>, Vec<String>> {
    if expected.is_empty() {
        return Err(vec!["the page list is empty".to_string()]);
    }
    let present = names_in(dir, "pdf")
        .map_err(|e| vec![format!("missing directory {}: {e}; fetch the corpus", dir.display())])?;
    let listed: BTreeSet<&str> = expected.iter().map(|(name, _)| name.as_str()).collect();
    let mut problems = Vec::new();
    for (name, hash) in expected {
        if !present.contains(name) {
            problems.push(format!("{name}: listed but missing; fetch the corpus"));
            continue;
        }
        if !hashes {
            continue;
        }
        let actual = sha256_hex(&dir.join(name));
        if &actual != hash {
            problems.push(format!("{name}: sha256 {actual}, listed {hash}; fetch the corpus"));
        }
    }
    for name in present.iter().filter(|name| !listed.contains(name.as_str())) {
        problems.push(format!(
            "{name}: present but not listed; add it to the list or remove the file"
        ));
    }
    if problems.is_empty() {
        Ok(expected.iter().map(|(name, _)| dir.join(name)).collect())
    } else {
        Err(problems)
    }
}

/// One message per listed page without a snapshot, per snapshot of no listed page and per variant
/// folder of no listed page.
fn check_snapshots(dir: &Path, expected: &PageList) -> Vec<String> {
    let present = names_in(dir, "md").unwrap_or_default();
    let listed: BTreeSet<String> = expected.iter().map(|(name, _)| snapshot_name(name)).collect();
    let stems: BTreeSet<&str> = expected.iter().map(|(name, _)| stem(name)).collect();
    let missing = listed
        .difference(&present)
        .map(|name| format!("{name}: snapshot missing"));
    let extra = present
        .difference(&listed)
        .map(|name| format!("{name}: snapshot of no listed page"));
    let variant_folders: BTreeSet<String> = std::fs::read_dir(dir.join(VARIANTS_DIR))
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok().map(|entry| file_name(&entry.path())))
        .collect();
    let orphans = variant_folders
        .iter()
        .filter(|name| !stems.contains(name.as_str()))
        .map(|name| format!("{VARIANTS_DIR}/{name}: variant of no listed page"));
    missing.chain(extra).chain(orphans).collect()
}

/// How a page is read: the native route (OCR and layout off) or the OCR and table-layout route.
#[derive(Clone, Copy)]
enum Route {
    Native,
    #[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
    OcrLayout,
}

impl Route {
    fn snapshots(self) -> PathBuf {
        let folder = match self {
            Route::Native => "regression_pages",
            #[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
            Route::OcrLayout => "regression_pages_ocr",
        };
        fixtures_dir().join(folder)
    }

    /// The issue that keeps `name` out of this route's snapshots, if any.
    fn known_defect(self, name: &str) -> Option<&'static str> {
        match self {
            Route::Native => {
                let _ = name;
                None
            }
            #[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
            Route::OcrLayout => OCR_KNOWN_DEFECTS
                .iter()
                .find_map(|&(page, issue)| (page == name).then_some(issue)),
        }
    }

    /// Whether `name` is left out of this route's snapshots in favour of a targeted test.
    fn targeted(self, name: &str) -> bool {
        match self {
            Route::Native => {
                let _ = name;
                false
            }
            #[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
            Route::OcrLayout => OCR_TARGETED_PAGES.iter().any(|&(page, _)| page == name),
        }
    }

    /// Whether `name` is left out of this route's snapshots, for a known defect or a targeted test.
    fn skipped(self, name: &str) -> bool {
        self.known_defect(name).is_some() || self.targeted(name)
    }

    /// The listed pages this route records snapshots for, in list order.
    fn tracked(self, list: &PageList) -> Vec<(String, String)> {
        list.iter().filter(|(name, _)| !self.skipped(name)).cloned().collect()
    }

    /// Whether write mode rewrites the shared page list. Only the native route does.
    fn writes_list(self) -> bool {
        matches!(self, Route::Native)
    }

    fn test_command(self) -> &'static str {
        match self {
            Route::Native => TEST_COMMAND,
            #[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
            Route::OcrLayout => OCR_TEST_COMMAND,
        }
    }

    /// What else turns a page red on this route besides an intended change.
    fn environment_note(self) -> &'static str {
        match self {
            Route::Native => "",
            #[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
            Route::OcrLayout => {
                "\nA page whose tables changed can also mean the table layout model did not load: \
it is read from the cache. Locally, check network access and that HF_HUB_OFFLINE is not 1 when the \
model is not in the cache. In CI, HF_HUB_OFFLINE is always 1: the setup-layout-models step stages the \
models, and XBERG_STAGED_LAYOUT_DIR names the staged copy."
            }
        }
    }

    fn config(self) -> ExtractionConfig {
        let base = ExtractionConfig {
            use_cache: false,
            enable_quality_processing: false,
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        match self {
            Route::Native => ExtractionConfig {
                ocr_mode: xberg::OcrMode::Disabled,
                ..base
            },
            #[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
            Route::OcrLayout => ExtractionConfig {
                ocr: Some(xberg::OcrConfig {
                    backend: "tesseract".to_string(),
                    language: vec!["eng".to_string()],
                    // An explicit one-stage pipeline pins the read to Tesseract. Without it a build
                    // with `paddle-ocr` adds a PaddleOCR fallback stage to the default pipeline,
                    // and the snapshots would depend on the compiled features.
                    pipeline: Some(
                        serde_json::from_value(serde_json::json!({
                            "stages": [{"backend": "tesseract", "priority": 100}]
                        }))
                        .expect("a one-stage Tesseract pipeline"),
                    ),
                    ..Default::default()
                }),
                layout: Some(xberg::core::config::layout::LayoutDetectionConfig::default()),
                ..base
            },
        }
    }
}

fn extract(page: &Path) -> Result<String, String> {
    extract_with(page, Route::Native)
}

/// The page's Markdown in NFC. Only builds with `quality` compose the output themselves, and CI runs this
/// file with and without that feature against one set of snapshots. ~keep
fn extract_with(page: &Path, route: Route) -> Result<String, String> {
    extract_uri_document_blocking(page, Some("application/pdf"), &route.config())
        .map(|document| document.content.nfc().collect())
        .map_err(|e| format!("extraction failed: {e}"))
}

/// Each page's file name with its Markdown or extraction error, in page order.
fn extract_all(pages: &[PathBuf]) -> Vec<(String, Result<String, String>)> {
    extract_all_with(pages, Route::Native)
}

fn extract_all_with(pages: &[PathBuf], route: Route) -> Vec<(String, Result<String, String>)> {
    let threads = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_THREADS);
    let chunk_len = pages.len().div_ceil(threads).max(1);
    let trace = switch(OCR_PANIC_PROOF_VAR);
    std::thread::scope(|scope| {
        let handles: Vec<_> = pages
            .chunks(chunk_len)
            .map(|chunk| {
                std::thread::Builder::new()
                    .stack_size(THREAD_STACK_BYTES)
                    .spawn_scoped(scope, move || {
                        chunk
                            .iter()
                            .map(|page| {
                                let name = file_name(page);
                                let key = trace.then(|| hex::encode(Sha256::digest(name.as_bytes())));
                                if let Some(key) = &key {
                                    eprintln!("proof5996 phase=read_start key={key}");
                                }
                                let result = extract_with(page, route);
                                if let Some(key) = &key {
                                    let outcome = if result.is_ok() { "ok" } else { "error" };
                                    eprintln!("proof5996 phase=read_finish key={key} outcome={outcome}");
                                }
                                (name, result)
                            })
                            .collect::<Vec<_>>()
                    })
                    .expect("spawn extraction thread")
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("extraction thread panicked"))
            .collect()
    })
}

/// Splits on `\n` rather than `lines()` so a changed trailing newline is a difference too.
fn first_difference(expected: &str, actual: &str) -> String {
    let show = |line: Option<&str>| line.map_or_else(|| "<end of file>".to_string(), |line| format!("{line:?}"));
    let (mut expected_lines, mut actual_lines) = (expected.split('\n'), actual.split('\n'));
    let mut number = 1;
    loop {
        match (expected_lines.next(), actual_lines.next()) {
            (Some(e), Some(a)) if e == a => number += 1,
            (e, a) => return format!("line {number}: expected {}, actual {}", show(e), show(a)),
        }
    }
}

#[derive(Debug)]
struct SnapshotFailure {
    summary: String,
    detail: String,
}

fn proof_count_delta<T: Ord>(expected: impl Iterator<Item = T>, actual: impl Iterator<Item = T>) -> (usize, usize) {
    let mut counts = BTreeMap::<_, (usize, usize)>::new();
    for item in expected {
        counts.entry(item).or_default().0 += 1;
    }
    for item in actual {
        counts.entry(item).or_default().1 += 1;
    }
    counts.values().fold((0, 0), |(lost, gained), &(before, after)| {
        (
            lost + before.saturating_sub(after),
            gained + after.saturating_sub(before),
        )
    })
}

fn proof_snapshot_mismatch(pdf_sha256: &str, category: &str, before_after: Option<(&str, &str)>) -> (String, String) {
    let (category, removed_tokens, added_tokens, removed_scalars, added_scalars) =
        if let Some((before, after)) = before_after {
            let nonspace = |c: &char| !c.is_whitespace();
            let (removed_tokens, added_tokens) = proof_count_delta(before.split_whitespace(), after.split_whitespace());
            let (removed_scalars, added_scalars) =
                proof_count_delta(before.chars().filter(nonspace), after.chars().filter(nonspace));
            let category = if before.chars().filter(nonspace).eq(after.chars().filter(nonspace)) {
                "whitespace_only"
            } else if removed_scalars == 0 && added_scalars == 0 {
                "reordered_or_resegmented"
            } else {
                "changed_nonspace"
            };
            (category, removed_tokens, added_tokens, removed_scalars, added_scalars)
        } else {
            (category, 0, 0, 0, 0)
        };
    eprintln!(
        "proof5996 mismatch route=ocr_layout pdf_sha256={pdf_sha256} category={category} \
         removed_tokens={removed_tokens} added_tokens={added_tokens} \
         removed_scalars={removed_scalars} added_scalars={added_scalars}"
    );
    (String::new(), String::new())
}

/// One failure per page whose output is an error or equals neither its snapshot nor one of its
/// recorded variants. Results that do not cover exactly the listed names in order fail by name,
/// before any snapshot is read.
fn compare_outputs(
    results: &[(String, Result<String, String>)],
    list: &PageList,
    snapshots: &Path,
) -> Vec<SnapshotFailure> {
    let listed: Vec<&str> = list.iter().map(|(name, _)| name.as_str()).collect();
    let produced: Vec<&str> = results.iter().map(|(name, _)| name.as_str()).collect();
    if produced != listed {
        let (listed, produced): (BTreeSet<&str>, BTreeSet<&str>) =
            (listed.into_iter().collect(), produced.into_iter().collect());
        let missing = listed.difference(&produced).map(|name| format!("{name}: no output"));
        let extra = produced
            .difference(&listed)
            .map(|name| format!("{name}: output of no listed page"));
        let mut problems: Vec<String> = missing.chain(extra).collect();
        if problems.is_empty() {
            problems.push("outputs do not follow the list's names in order".to_string());
        }
        return problems
            .into_iter()
            .map(|detail| SnapshotFailure {
                summary: detail.clone(),
                detail,
            })
            .collect();
    }
    let trace = switch(OCR_PANIC_PROOF_VAR);
    results
        .iter()
        .zip(list)
        .filter_map(|((name, output), (_, pdf_sha256))| {
            let path = snapshots.join(snapshot_name(name));
            let (summary, detail) = match output {
                Err(_) if trace => proof_snapshot_mismatch(pdf_sha256, "extraction_error", None),
                Err(error) => ("extraction failed".to_string(), error.clone()),
                Ok(actual) => match std::fs::read_to_string(&path) {
                    Err(_) if trace => proof_snapshot_mismatch(pdf_sha256, "snapshot_unreadable", None),
                    Err(e) => (
                        format!(
                            "snapshot unreadable; actual_sha256={}",
                            hex::encode(Sha256::digest(actual.as_bytes()))
                        ),
                        format!("read {}: {e}", path.display()),
                    ),
                    Ok(expected) if &expected == actual || matches_a_variant(snapshots, name, actual) => return None,
                    Ok(expected) if trace => proof_snapshot_mismatch(pdf_sha256, "", Some((&expected, actual))),
                    Ok(expected) => (
                        format!(
                            "snapshot mismatch; expected_sha256={}; actual_sha256={}",
                            hex::encode(Sha256::digest(expected.as_bytes())),
                            hex::encode(Sha256::digest(actual.as_bytes()))
                        ),
                        format!(
                            "{}; it equals no recorded variant. Whole output:\n{actual}\n<end of output>",
                            first_difference(&expected, actual)
                        ),
                    ),
                },
            };
            Some(SnapshotFailure {
                summary: format!("{name}: {summary}; pdf_sha256={pdf_sha256}"),
                detail: format!("{}: {detail}", stem(name)),
            })
        })
        .collect()
}

fn report(header: &str, failures: &[impl AsRef<str>], hint: &str) -> String {
    let mut message = format!("{header}\n");
    for failure in failures.iter().take(MAX_REPORTED) {
        writeln!(message, "  {}", failure.as_ref()).unwrap();
    }
    if failures.len() > MAX_REPORTED {
        writeln!(message, "  ... and {} more", failures.len() - MAX_REPORTED).unwrap();
    }
    message + hint
}

fn report_snapshot_failures(header: &str, failures: &[SnapshotFailure], hint: &str) -> String {
    let mut message = format!("{header}\nSnapshot failure inventory:\n");
    for failure in failures {
        writeln!(message, "  {}", failure.summary).unwrap();
    }
    let details: Vec<&str> = failures.iter().map(|failure| failure.detail.as_str()).collect();
    message + &report("Snapshot failure details:", &details, hint)
}

/// Refreshes the snapshots of exactly the listed pages, and for the native route their hashes.
/// Every page is extracted before anything is written, and the list is written last. A route that
/// leaves the list alone refuses a page whose hash differs from it: its golden would otherwise
/// keep the old hash.
fn write_goldens(pages_dir: &Path, list_path: &Path, snapshots: &Path, list: &PageList, route: Route) {
    let pages = check_inputs(pages_dir, list, !route.writes_list()).unwrap_or_else(|problems| {
        let header = "Write mode needs exactly the listed PDFs:";
        panic!("{}", report(header, &problems, FETCH_HINT))
    });
    let pages: Vec<PathBuf> = pages
        .into_iter()
        .filter(|page| !route.skipped(&file_name(page)))
        .collect();
    let hashed: Vec<(String, String)> = pages.iter().map(|page| (file_name(page), sha256_hex(page))).collect();
    let outputs = extract_all_with(&pages, route);
    let failures: Vec<String> = outputs
        .iter()
        .filter_map(|(name, output)| output.as_ref().err().map(|e| format!("{}: {e}", stem(name))))
        .collect();
    assert!(
        failures.is_empty(),
        "{}",
        report("Extraction failed, so nothing was written:", &failures, "")
    );
    std::fs::create_dir_all(snapshots).unwrap_or_else(|e| panic!("create {snapshots:?}: {e}"));
    for (name, output) in outputs {
        write_golden(snapshots, &name, &output.expect("every extraction succeeded"));
    }
    let live: BTreeSet<String> = route
        .tracked(list)
        .iter()
        .map(|(name, _)| snapshot_name(name))
        .collect();
    let present = names_in(snapshots, "md").unwrap_or_else(|e| panic!("read {snapshots:?}: {e}"));
    for stale in present.difference(&live) {
        let path = snapshots.join(stale);
        std::fs::remove_file(&path).unwrap_or_else(|e| panic!("remove {path:?}: {e}"));
    }
    if route.writes_list() {
        std::fs::write(list_path, format_list(&hashed)).unwrap_or_else(|e| panic!("write {list_path:?}: {e}"));
    }
}

/// Writes a page's golden unless its output equals one of the page's recorded variants, so a write
/// on one platform keeps the golden that another platform reproduces.
fn write_golden(snapshots: &Path, name: &str, actual: &str) {
    if matches_a_variant(snapshots, name, actual) {
        return;
    }
    let path = snapshots.join(snapshot_name(name));
    std::fs::write(&path, actual).unwrap_or_else(|e| panic!("write {path:?}: {e}"));
}

#[test]
fn regression_pages_match_their_markdown_snapshots() {
    check_route(Route::Native);
}

#[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
#[test]
fn ocr_route_note_names_the_ci_layout_model_staging() {
    let note = Route::OcrLayout.environment_note();
    for name in ["HF_HUB_OFFLINE", "XBERG_STAGED_LAYOUT_DIR", "setup-layout-models"] {
        assert!(note.contains(name), "the OCR route note must name {name}: {note}");
    }
    assert_eq!(Route::Native.environment_note(), "", "the native route has no note");
}

/// The same pages with OCR and table layout on. A regression on the OCR route, the OCR retry or
/// the table layout changes a page here and nowhere in the native test.
#[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
#[test]
fn regression_pages_match_their_ocr_layout_snapshots() {
    if switch(OCR_PANIC_PROOF_VAR) {
        std::panic::set_hook(Box::new(|info| {
            if let Some(location) = info.location() {
                eprintln!(
                    "proof5996 panic {}:{}:{}",
                    location.file(),
                    location.line(),
                    location.column()
                );
            }
        }));
    }
    check_route(Route::OcrLayout);
}

/// Each page of `OCR_KNOWN_DEFECTS` still reads empty on the OCR route. When a page reads again, the
/// defect is fixed: remove the entry and record the snapshot with the OCR write command.
#[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
#[test]
fn known_defect_ocr_pages_still_read_empty() {
    if switch(SKIP_VAR) {
        assert!(std::env::var_os("CI").is_none(), "{SKIP_VAR}=1 must not be set in CI");
        eprintln!("Skipping regression pages: {SKIP_VAR}=1 (local opt-out)");
        return;
    }
    let pages_dir = get_test_documents_dir().join("pdf/regression_pages");
    let list = parse_list(
        &std::fs::read_to_string(fixtures_dir().join("regression_pages.sha256")).expect("read the page list"),
    );
    for &(name, issue) in OCR_KNOWN_DEFECTS {
        let expected_hash = list
            .iter()
            .find_map(|(listed, hash)| (listed == name).then_some(hash))
            .unwrap_or_else(|| panic!("{name} is a known defect of {issue} but is not in the page list"));
        let page = pages_dir.join(name);
        assert_eq!(
            &sha256_hex(&page),
            expected_hash,
            "{name}: sha256 differs from the list. {FETCH_HINT}"
        );
        let output = extract_with(&page, Route::OcrLayout).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!(
            output.trim().is_empty(),
            "{name} reads on the OCR route, so {issue} no longer applies. Remove its OCR_KNOWN_DEFECTS entry \
             and record its snapshot:\n  {WRITE_VAR}=1 {OCR_TEST_COMMAND}\nWhole output:\n{output}"
        );
    }
}

fn check_route(route: Route) {
    let trace = switch(OCR_PANIC_PROOF_VAR);
    if trace {
        eprintln!("proof5996 stage=entered");
    }
    let (skip, write) = (switch(SKIP_VAR), switch(WRITE_VAR));
    assert!(!(skip && write), "{SKIP_VAR} and {WRITE_VAR} conflict: set at most one");
    let in_ci = std::env::var_os("CI").is_some();
    assert!(
        !(in_ci && (skip || write)),
        "{SKIP_VAR} and {WRITE_VAR} must not be set in CI"
    );
    if skip {
        eprintln!("Skipping regression pages: {SKIP_VAR}=1 (local opt-out)");
        return;
    }
    let pages_dir = get_test_documents_dir().join("pdf/regression_pages");
    let list_path = fixtures_dir().join("regression_pages.sha256");
    let snapshots = route.snapshots();
    let text = std::fs::read_to_string(&list_path).unwrap_or_else(|e| panic!("read {list_path:?}: {e}"));
    let list = parse_list(&text);
    if write {
        write_goldens(&pages_dir, &list_path, &snapshots, &list, route);
        return;
    }

    let pages = check_inputs(&pages_dir, &list, true).unwrap_or_else(|problems| {
        let header = "Regression page PDFs do not match regression_pages.sha256:";
        panic!("{}", report(header, &problems, FETCH_HINT))
    });
    if trace {
        eprintln!("proof5996 stage=inputs_verified");
    }
    let regenerate = format!(
        "If the change is intended, regenerate and review the diff:\n  {WRITE_VAR}=1 {}{}",
        route.test_command(),
        route.environment_note()
    );
    let (list, pages) = (
        route.tracked(&list),
        pages
            .into_iter()
            .filter(|page| !route.skipped(&file_name(page)))
            .collect::<Vec<_>>(),
    );
    let problems = check_snapshots(&snapshots, &list);
    let header = "Snapshots do not match regression_pages.sha256:";
    assert!(problems.is_empty(), "{}", report(header, &problems, &regenerate));

    if trace {
        eprintln!("proof5996 stage=snapshots_verified pages={}", pages.len());
    }
    let failures = compare_outputs(&extract_all_with(&pages, route), &list, &snapshots);
    if trace {
        eprintln!(
            "proof5996 stage=compared pages={} failures={}",
            list.len(),
            failures.len()
        );
        assert!(failures.is_empty(), "strict OCR snapshot comparison found differences");
        return;
    }
    let header = format!("{} of {} regression pages failed:", failures.len(), list.len());
    assert!(
        failures.is_empty(),
        "{}",
        report_snapshot_failures(&header, &failures, &regenerate)
    );
}

#[test]
fn native_chart_legend_keeps_the_raised_marker_with_its_label() {
    if switch(SKIP_VAR) {
        assert!(std::env::var_os("CI").is_none(), "{SKIP_VAR}=1 must not be set in CI");
        return;
    }
    let page = get_test_documents_dir().join("pdf/regression_pages/ntrs-19940027557-p18.pdf");
    assert_eq!(
        sha256_hex(&page),
        "76b68c133220c3fc1cc8e2fe2c6a0187d5eae2a154dff57dd6db06c6bd11001b"
    );
    let markdown = extract(&page).expect("native Markdown for verified chart page");
    assert_eq!(
        markdown,
        include_str!("fixtures/pdf/regression_pages/ntrs-19940027557-p18.md")
    );
}

fn assert_regression_page_has_script(file_name: &str, expected: &str) {
    if switch(SKIP_VAR) {
        assert!(std::env::var_os("CI").is_none(), "{SKIP_VAR}=1 must not be set in CI");
        eprintln!("Skipping regression page: {SKIP_VAR}=1 (local opt-out)");
        return;
    }
    let page = get_test_documents_dir().join("pdf/regression_pages").join(file_name);
    let (_, content) = extract_all(&[page]).pop().expect("one extracted page");
    let content = content.unwrap_or_else(|error| panic!("{file_name}: {error}. {FETCH_HINT}"));
    assert_eq!(
        content.matches(expected).count(),
        1,
        "{file_name}: expected one inline {expected:?} in Markdown:\n{content}"
    );
}

/// The Type 1C fonts of the IRS class-life table page have no ToUnicode map and name their
/// ligature glyph `f_i` in `/Differences`: every word set with it keeps both letters (#2689). A
/// refreshed snapshot can take in a lost `i`, so each word is asserted by name. ~keep
#[test]
fn regression_page_keeps_both_letters_of_every_fi_ligature_word() {
    if switch(SKIP_VAR) {
        assert!(std::env::var_os("CI").is_none(), "{SKIP_VAR}=1 must not be set in CI");
        eprintln!("Skipping regression page: {SKIP_VAR}=1 (local opt-out)");
        return;
    }
    let file_name = "irs-p946--2024-p105.pdf";
    let page = get_test_documents_dir().join("pdf/regression_pages").join(file_name);
    let (_, content) = extract_all(&[page]).pop().expect("one extracted page");
    let content = content.unwrap_or_else(|error| panic!("{file_name}: {error}. {FETCH_HINT}"));
    let count = |word: &str| {
        content
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| *w == word)
            .count()
    };
    let words = [
        ("defined", "defned"),
        ("office", "offce"),
        ("fixed", "fxed"),
        ("classified", "classifed"),
        ("qualified", "qualifed"),
        ("rectification", "rectifcation"),
        ("amplification", "amplifcation"),
    ];
    let read: Vec<String> = words
        .iter()
        .map(|(whole, cut)| format!("{whole}={} {cut}={}", count(whole), count(cut)))
        .collect();
    assert!(
        words.iter().all(|(whole, cut)| count(whole) > 0 && count(cut) == 0),
        "{file_name}: an fi word lost its i: {read:?}"
    );
}

#[test]
fn regression_page_keeps_detection_metrics_in_separate_cells() {
    let fixture = "arxiv-2403.02163v1-p9.pdf";
    let page = get_test_documents_dir().join("pdf/regression_pages").join(fixture);
    let manifest = include_str!("fixtures/pdf/regression_pages.sha256");
    let digest = manifest
        .lines()
        .find_map(|line| line.split_once("  ").filter(|(_, name)| *name == fixture))
        .expect("pinned regression page")
        .0;
    assert_eq!(sha256_hex(&page), digest);
    let (_, content) = extract_all(&[page]).pop().expect("one extracted page");
    let content = content.expect("native Markdown for verified detection metrics page");
    let expected = "| all | all | 1794907 | 0.216 | 0.338 | 0.245 | 0.054 | 0.505 |";
    assert_eq!(content.lines().filter(|line| *line == expected).count(), 1, "{content}");
    assert!(!content.contains("216.0 338.0 245.0 054.0 505"), "{content}");
}

#[test]
fn regression_page_keeps_actuarial_rates_with_service_and_year() {
    let fixture = "fr-2025-20251-partb-rates-p8.pdf";
    let page = get_test_documents_dir().join("pdf/regression_pages").join(fixture);
    let digest = include_str!("fixtures/pdf/regression_pages.sha256")
        .lines()
        .find_map(|line| line.split_once("  ").filter(|(_, name)| *name == fixture))
        .expect("pinned regression page")
        .0;
    assert_eq!(sha256_hex(&page), digest);
    let (_, content) = extract_all(&[page]).pop().expect("one extracted page");
    let content = content.expect("native Markdown for verified actuarial tables");
    let mut counts = Vec::new();
    for (label, values) in [
        ("Practitioner lab", ["4.56", "4.79", "4.88", "5.00"]),
        ("Other practitioner services", ["11.38", "10.48", "11.00", "10.83"]),
    ] {
        let rows = content.lines().filter(|line| {
            let Some(row) = line.strip_prefix('|').and_then(|line| line.strip_suffix('|')) else {
                return false;
            };
            let cells: Vec<_> = row.split('|').map(str::trim).collect();
            cells.len() == 5 && cells[0].starts_with(label) && cells[1..] == values
        });
        let loose_values = values.join(" ");
        counts.push((
            label,
            rows.count(),
            content.lines().filter(|line| line.trim() == loose_values).count(),
        ));
    }
    assert_eq!(
        counts,
        [("Practitioner lab", 1, 0), ("Other practitioner services", 1, 0)]
    );
}

#[test]
fn regression_page_keeps_negative_exponent_with_its_prose_base() {
    assert_regression_page_has_script("plos-journal.pcbi.1012696-p8.pdf", "5.0 × 10<sup>−4</sup>.");
}

/// The first fault in the brackets of `span`: a closer that does not match the innermost opener,
/// or an opener that nothing closes.
fn bracket_fault(span: &str) -> Option<String> {
    let mut open = Vec::new();
    for ch in span.chars() {
        let opener = match ch {
            '(' | '[' | '{' => {
                open.push(ch);
                continue;
            }
            ')' => '(',
            ']' => '[',
            '}' => '{',
            _ => continue,
        };
        if open.pop() != Some(opener) {
            return Some(format!("{ch:?} does not close the innermost opener"));
        }
    }
    (!open.is_empty()).then(|| format!("{open:?} left open"))
}

/// Word sets the page in Times New Roman and Symbol only, so no math-font span starts the native
/// pass. The heuristic pass must still read its exponents, including a raised run that starts with
/// the operator (`2^{−m}`), and the Symbol bracket pieces must decode as their Unicode pieces.
#[test]
fn regression_page_reads_word_symbol_font_math() {
    if switch(SKIP_VAR) {
        assert!(std::env::var_os("CI").is_none(), "{SKIP_VAR}=1 must not be set in CI");
        eprintln!("Skipping regression page: {SKIP_VAR}=1 (local opt-out)");
        return;
    }
    let file_name = "nist-sp800-22r1a-p74.pdf";
    let page = get_test_documents_dir().join("pdf/regression_pages").join(file_name);
    let (_, content) = extract_all(&[page]).pop().expect("one extracted page");
    let content = content.unwrap_or_else(|error| panic!("{file_name}: {error}. {FETCH_HINT}"));
    for formula in [
        "$Φ = F_{1}$",
        "$η = λ /2$",
        "$Φ( U = u +1,2,η)$",
        "$(M − m + 1)2^{− m} → λ > 0$ (*t* is a real variable).",
    ] {
        assert_eq!(
            content.matches(formula).count(),
            1,
            "{file_name}: no {formula:?}:\n{content}"
        );
    }
    // Every inline math span closes the brackets it opens: the odd pieces of a split on `$`.
    for span in content.split('$').skip(1).step_by(2) {
        if let Some(fault) = bracket_fault(span) {
            panic!("{file_name}: math span {span:?}: {fault}");
        }
    }
    let left: Vec<char> = content
        .chars()
        .filter(|ch| ('\u{F8EB}'..='\u{F8FE}').contains(ch))
        .collect();
    assert!(
        left.is_empty(),
        "{file_name}: private-use bracket glyphs left: {left:?}"
    );
    for piece in ["\u{239B}", "\u{239D}", "\u{23A7}", "\u{23AD}"] {
        assert!(
            content.contains(piece),
            "{file_name}: no decoded bracket piece {piece:?}:\n{content}"
        );
    }
}

/// The page of #3685 maps its Symbol bracket pieces to U+F8EB..U+F8ED. Before the font decode
/// remapped them, only Markdown output decoded the pieces; Plain output still showed raw
/// private-use characters, so this asserts the Plain route the Markdown snapshot cannot.
#[test]
fn regression_page_decodes_symbol_bracket_pieces_in_plain_output() {
    if switch(SKIP_VAR) {
        assert!(std::env::var_os("CI").is_none(), "{SKIP_VAR}=1 must not be set in CI");
        eprintln!("Skipping regression page: {SKIP_VAR}=1 (local opt-out)");
        return;
    }
    let file_name = "synthetic-symbol-bracket-pieces-3685.pdf";
    let page = get_test_documents_dir().join("pdf/regression_pages").join(file_name);
    let digest = include_str!("fixtures/pdf/regression_pages.sha256")
        .lines()
        .find_map(|line| line.split_once("  ").filter(|(_, listed)| *listed == file_name))
        .expect("pinned regression page")
        .0;
    assert_eq!(sha256_hex(&page), digest);
    let config = ExtractionConfig {
        output_format: OutputFormat::Plain,
        ..Route::Native.config()
    };
    let content = extract_uri_document_blocking(&page, Some("application/pdf"), &config)
        .map(|document| document.content)
        .unwrap_or_else(|error| panic!("{file_name}: {error}. {FETCH_HINT}"));
    let left: Vec<char> = content
        .chars()
        .filter(|ch| ('\u{F8EB}'..='\u{F8FE}').contains(ch))
        .collect();
    assert!(
        left.is_empty(),
        "{file_name}: plain output still holds private-use bracket pieces: {left:?}"
    );
    for piece in ['\u{239B}', '\u{239C}', '\u{239D}'] {
        assert!(
            content.contains(piece),
            "{file_name}: plain output has no decoded bracket piece {piece:?}: {content:?}"
        );
    }
    assert!(content.contains("keep these words"), "{file_name}: {content:?}");
    assert!(content.contains("after words"), "{file_name}: {content:?}");
}

#[test]
fn regression_page_keeps_squared_suffix_with_its_row_label() {
    assert_regression_page_has_script("plos-journal.pone.0311664-p14.pdf", "| R<sup>2</sup> | 0.193 |");
}

#[test]
fn regression_page_keeps_raised_footnote_number_separate_from_ers_definition() {
    assert_regression_page_has_script("fr-2025-04604-nofa-p5.pdf", "\n\n4 The ERS document");
}

#[test]
fn regression_page_keeps_raised_footnote_number_separate_from_cms_definition() {
    assert_regression_page_has_script("fr-2026-08190-hcbs-p18.pdf", "\n\n56 Available at");
}

#[test]
fn regression_page_keeps_opening_paragraph_in_sentence_order_around_displayed_equation() {
    if switch(SKIP_VAR) {
        assert!(std::env::var_os("CI").is_none(), "{SKIP_VAR}=1 must not be set in CI");
        eprintln!("Skipping regression page: {SKIP_VAR}=1 (local opt-out)");
        return;
    }
    let file_name = "arxiv-2403.01153v1-p3.pdf";
    let page = get_test_documents_dir().join("pdf/regression_pages").join(file_name);
    let (_, content) = extract_all(&[page]).pop().expect("one extracted page");
    let content = content.unwrap_or_else(|error| panic!("{file_name}: {error}. {FETCH_HINT}"));
    let flat = content.split_whitespace().collect::<Vec<_>>().join(" ");
    let expected = "symbolize the amplitude and phase of the transmitted signal, respectively. \
                    Thus, the received CSI can be rewritten as:";
    assert!(
        flat.contains(expected),
        "{file_name}: sentence split by the equation:\n{content}"
    );
}

/// Upright text sheared by the text matrix measures wider than it is drawn when the shear is left
/// out of the advance, so the spans of one paragraph overlap the display equations beside them and
/// the reading order cuts the sentences. Each page below holds sheared text; every sentence must
/// stay in one run.
#[test]
fn regression_pages_keep_sentences_whole_beside_sheared_text() {
    if switch(SKIP_VAR) {
        assert!(std::env::var_os("CI").is_none(), "{SKIP_VAR}=1 must not be set in CI");
        eprintln!("Skipping regression pages: {SKIP_VAR}=1 (local opt-out)");
        return;
    }
    for (file_name, sentence) in [
        (
            "arxiv-2403.02894v1-p2.pdf",
            "and the proposed method achieves better interference suppression effect. \
             Compared with image inpainting networks, this method holds",
        ),
        (
            "arxiv-2403.02894v1-p2.pdf",
            "Common RFI can be categorized into narrowband interference, chirp broadband \
             interference and sinusoidal broadband interference [6].",
        ),
        (
            "arxiv-2403.02894v1-p4.pdf",
            "To validate the effectiveness of the proposed method, experiments are conducted \
             on both MiniSAR dataset and Sentinel-1 dataset.",
        ),
    ] {
        let page = get_test_documents_dir().join("pdf/regression_pages").join(file_name);
        let (_, content) = extract_all(&[page]).pop().expect("one extracted page");
        let content = content.unwrap_or_else(|error| panic!("{file_name}: {error}. {FETCH_HINT}"));
        let flat = content.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains(sentence), "{file_name}: sentence cut apart:\n{content}");
    }
}

#[test]
fn regression_page_preserves_multiplication_dots_in_formulas() {
    if switch(SKIP_VAR) {
        assert!(std::env::var_os("CI").is_none(), "{SKIP_VAR}=1 must not be set in CI");
        return;
    }
    let page = get_test_documents_dir().join("pdf/regression_pages/nist-sp800-22r1a-p33.pdf");
    let (_, markdown) = extract_all(&[page]).pop().expect("one extracted page");
    let markdown = markdown.expect("native Markdown for NIST page 33");
    let compact: String = markdown
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    for operand in ["0.2888", "0.5776", "0.1336"] {
        let product = format!("{operand}·2");
        assert_eq!(compact.matches(&product).count(), 2, "{product} in:\n{markdown}");
    }
}

/// Negative controls: each broken corpus must fail and name its problem.
mod input_checks {
    use super::*;

    /// sha256 of the one-byte files "a" and "b".
    const HASH_A: &str = "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb";
    const HASH_B: &str = "3e23e8160039594a33894f6564e1b1348bbd7a0088d42c4acb73eeaed59c009d";

    fn list(entries: &[(&str, &str)]) -> Vec<(String, String)> {
        entries
            .iter()
            .map(|(name, hash)| (name.to_string(), hash.to_string()))
            .collect()
    }

    fn corpus(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        for (name, content) in files {
            std::fs::write(dir.path().join(name), content).expect("write fake page");
        }
        dir
    }

    fn output(name: &str, markdown: &str) -> (String, Result<String, String>) {
        (name.to_string(), Ok(markdown.to_string()))
    }

    fn input_problems(dir: &Path, expected: &PageList) -> String {
        check_inputs(dir, expected, true)
            .expect_err("check should fail")
            .join("\n")
    }

    #[test]
    fn a_complete_set_passes_in_list_order() {
        let dir = corpus(&[("a.pdf", "a"), ("b.pdf", "b"), ("notes.txt", "x")]);
        let pages = check_inputs(dir.path(), &list(&[("b.pdf", HASH_B), ("a.pdf", HASH_A)]), true).expect("complete");
        assert_eq!(pages, vec![dir.path().join("b.pdf"), dir.path().join("a.pdf")]);
    }

    #[test]
    #[should_panic(expected = "line 2: duplicate a.pdf")]
    fn a_duplicate_name_in_the_list_fails() {
        parse_list(&format!("{HASH_A}  a.pdf\n{HASH_B}  a.pdf\n"));
    }

    #[test]
    #[should_panic(expected = "b.pdf: listed but missing")]
    fn write_mode_refuses_a_missing_page_before_writing() {
        let dir = corpus(&[("a.pdf", "changed")]);
        let (list_path, snapshots) = (dir.path().join("list.sha256"), dir.path().join("snapshots"));
        write_goldens(
            dir.path(),
            &list_path,
            &snapshots,
            &list(&[("a.pdf", HASH_A), ("b.pdf", HASH_B)]),
            Route::Native,
        );
    }

    /// The OCR write leaves the list alone. A same-name page with other bytes must stop it before
    /// any golden is written, or the golden would keep the old hash.
    #[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
    #[test]
    fn ocr_write_mode_refuses_a_same_name_page_with_different_bytes() {
        let dir = corpus(&[("a.pdf", "a"), ("b.pdf", "changed")]);
        let (list_path, snapshots) = (dir.path().join("list.sha256"), dir.path().join("snapshots"));
        let expected = list(&[("a.pdf", HASH_A), ("b.pdf", HASH_B)]);
        let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            write_goldens(dir.path(), &list_path, &snapshots, &expected, Route::OcrLayout);
        }))
        .expect_err("a changed page must stop the OCR write");
        let message = refused.downcast_ref::<String>().cloned().unwrap_or_default();
        assert!(
            message.starts_with("Write mode needs exactly the listed PDFs:")
                && message.contains("b.pdf: sha256 ")
                && message.contains(&format!("listed {HASH_B}")),
            "{message}"
        );
        assert!(!snapshots.exists(), "the refused write created {snapshots:?}");
        assert!(!list_path.exists(), "the OCR write must not touch the list");
    }

    #[test]
    fn a_missing_directory_fails() {
        let dir = corpus(&[]);
        let absent = dir.path().join("regression_pages");
        assert!(input_problems(&absent, &list(&[("a.pdf", HASH_A)])).starts_with("missing directory"));
    }

    #[test]
    fn an_empty_list_fails() {
        let dir = corpus(&[("a.pdf", "a")]);
        assert_eq!(input_problems(dir.path(), &[]), "the page list is empty");
    }

    #[test]
    fn one_missing_page_fails_and_is_named() {
        let dir = corpus(&[("a.pdf", "a")]);
        let expected = list(&[("a.pdf", HASH_A), ("b.pdf", HASH_B)]);
        assert_eq!(
            input_problems(dir.path(), &expected),
            "b.pdf: listed but missing; fetch the corpus"
        );
    }

    #[test]
    fn a_changed_page_fails_and_is_named() {
        let dir = corpus(&[("a.pdf", "a"), ("b.pdf", "changed")]);
        let message = input_problems(dir.path(), &list(&[("a.pdf", HASH_A), ("b.pdf", HASH_B)]));
        assert!(
            message.starts_with("b.pdf: sha256 ") && message.contains(&format!("listed {HASH_B}")),
            "{message}"
        );
        let names_only = check_inputs(dir.path(), &list(&[("a.pdf", HASH_A), ("b.pdf", HASH_B)]), false);
        assert!(names_only.is_ok(), "write mode's name-only check must ignore hashes");
    }

    #[test]
    fn an_unlisted_page_fails_and_is_named() {
        let dir = corpus(&[("a.pdf", "a"), ("b.pdf", "b")]);
        assert_eq!(
            input_problems(dir.path(), &list(&[("a.pdf", HASH_A)])),
            "b.pdf: present but not listed; add it to the list or remove the file"
        );
    }

    #[test]
    fn a_missing_or_extra_snapshot_fails_and_is_named() {
        let dir = corpus(&[("a.md", ""), ("old.md", "")]);
        let problems = check_snapshots(dir.path(), &list(&[("a.pdf", HASH_A), ("b.pdf", HASH_B)]));
        assert_eq!(
            problems,
            vec!["b.md: snapshot missing", "old.md: snapshot of no listed page"]
        );
    }

    #[test]
    fn a_differing_output_fails_with_its_first_differing_line() {
        let dir = corpus(&[("a.md", "same")]);
        let mut expected = list(&[("a.pdf", HASH_A)]);
        let mut results = vec![output("a.pdf", "same")];
        let failure_count = MAX_REPORTED + 3;
        for page in 0..failure_count {
            let name = format!("b-{page:02}.pdf");
            std::fs::write(dir.path().join(snapshot_name(&name)), "x\ny").unwrap();
            results.push(output(&name, "x\nz"));
            expected.push((name, HASH_B.to_string()));
        }

        let failures = compare_outputs(&results, &expected, dir.path());
        assert_eq!(failures.len(), failure_count);
        let message = report_snapshot_failures("failed", &failures, "regenerate hint");
        let (inventory, details) = message.split_once("Snapshot failure details:\n").unwrap();
        let entries: Vec<_> = inventory.lines().skip(2).collect();
        assert_eq!(entries.len(), failure_count);
        for (page, entry) in entries.into_iter().enumerate() {
            assert_eq!(
                entry,
                format!(
                    "  b-{page:02}.pdf: snapshot mismatch; \
                     expected_sha256=9ab9de25768ac172235e119b76362ecddad33878fe9a7792cdddbe47236f9a87; \
                     actual_sha256=8d3286062e9e31701fb6a2d28e04565e842e78f1c4efdefbb3813f442ceae4ba; \
                     pdf_sha256={HASH_B}"
                )
            );
        }
        assert_eq!(details.matches("<end of output>").count(), MAX_REPORTED);
        assert!(details.contains(r#"b-00: line 2: expected "y", actual "z""#));
        assert!(details.contains("... and 3 more"));
        assert!(details.ends_with("regenerate hint"));
    }

    #[test]
    fn an_invalid_utf8_snapshot_reports_the_actual_output_digest() {
        let dir = corpus(&[]);
        std::fs::write(dir.path().join("a.md"), [0xff]).unwrap();
        let failures = compare_outputs(&[output("a.pdf", "x\nz")], &list(&[("a.pdf", HASH_A)]), dir.path());

        assert_eq!(failures.len(), 1);
        let message = report_snapshot_failures("failed", &failures, "regenerate hint");
        let (inventory, _) = message.split_once("Snapshot failure details:\n").unwrap();
        assert_eq!(
            inventory.lines().nth(2).unwrap(),
            format!(
                "  a.pdf: snapshot unreadable; \
                 actual_sha256=8d3286062e9e31701fb6a2d28e04565e842e78f1c4efdefbb3813f442ceae4ba; \
                 pdf_sha256={HASH_A}"
            )
        );
    }

    #[test]
    fn results_missing_a_listed_page_fail_and_name_it() {
        let dir = corpus(&[("a.md", "same"), ("b.md", "same")]);
        let failures = compare_outputs(
            &[output("a.pdf", "same")],
            &list(&[("a.pdf", HASH_A), ("b.pdf", HASH_B)]),
            dir.path(),
        );
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].summary, "b.pdf: no output");
        assert_eq!(failures[0].detail, "b.pdf: no output");
    }

    /// The recorded variants of a page. Only the OCR route records any, so these tests build with its
    /// features and run in its focused suite.
    #[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
    mod variants {
        use super::*;

        fn record_variant(snapshots: &Path, page_stem: &str, file: &str, text: &str) {
            let dir = snapshots.join(VARIANTS_DIR).join(page_stem);
            std::fs::create_dir_all(&dir).expect("create the variants folder");
            std::fs::write(dir.join(file), text).expect("write a variant");
        }

        #[test]
        fn a_page_passes_on_any_recorded_variant() {
            let dir = corpus(&[("a.md", "golden"), ("b.md", "same")]);
            record_variant(dir.path(), "a", "variant-b.md", "second");
            record_variant(dir.path(), "a", "variant-c.md", "third");
            let expected = list(&[("a.pdf", HASH_A), ("b.pdf", HASH_B)]);
            for text in ["golden", "second", "third"] {
                let failures =
                    compare_outputs(&[output("a.pdf", text), output("b.pdf", "same")], &expected, dir.path());
                assert!(failures.is_empty(), "{text}: {failures:?}");
            }
            let failures = compare_outputs(
                &[output("a.pdf", "golden"), output("b.pdf", "second")],
                &expected,
                dir.path(),
            );
            assert_eq!(
                failures.len(),
                1,
                "a variant of one page must not admit another: {failures:?}"
            );
        }

        #[test]
        fn a_page_matching_no_variant_fails_and_prints_it() {
            let dir = corpus(&[("a.md", "x\ny")]);
            record_variant(dir.path(), "a", "variant-b.md", "x\nw");
            let failures = compare_outputs(
                &[output("a.pdf", "x\nz\ntail")],
                &list(&[("a.pdf", HASH_A)]),
                dir.path(),
            );
            assert_eq!(failures.len(), 1, "{failures:?}");
            assert!(
                failures[0].detail.starts_with(r#"a: line 2: expected "y", actual "z""#),
                "{failures:?}"
            );
            assert!(
                failures[0].detail.contains("\nx\nz\ntail\n"),
                "the failure must hold the whole output: {failures:?}"
            );
        }

        #[test]
        fn write_mode_keeps_a_golden_whose_output_is_a_recorded_variant() {
            let dir = corpus(&[("a.md", "golden")]);
            record_variant(dir.path(), "a", "variant-b.md", "second");
            write_golden(dir.path(), "a.pdf", "second");
            assert_eq!(
                std::fs::read_to_string(dir.path().join("a.md")).expect("golden"),
                "golden"
            );
            write_golden(dir.path(), "a.pdf", "third");
            assert_eq!(
                std::fs::read_to_string(dir.path().join("a.md")).expect("golden"),
                "third"
            );
        }

        #[test]
        fn a_variant_without_a_listed_page_fails() {
            let dir = corpus(&[("a.md", "")]);
            record_variant(dir.path(), "a", "variant-b.md", "");
            record_variant(dir.path(), "old", "variant-b.md", "");
            let problems = check_snapshots(dir.path(), &list(&[("a.pdf", HASH_A)]));
            assert_eq!(problems, vec!["variants/old: variant of no listed page"]);
        }

        /// The output of one page compared with its golden and one variant, as the failures it yields.
        fn failures_against_a_variant(variant: &str, actual: &str) -> Vec<SnapshotFailure> {
            let dir = corpus(&[("a.md", "golden")]);
            record_variant(dir.path(), "a", "variant-b.md", variant);
            compare_outputs(&[output("a.pdf", actual)], &list(&[("a.pdf", HASH_A)]), dir.path())
        }

        #[test]
        fn a_variant_differing_only_in_trailing_whitespace_does_not_match() {
            let variant = "one two\nthree\n";
            assert!(failures_against_a_variant(variant, variant).is_empty());
            for actual in [
                "one two\nthree",
                "one two\nthree\n\n",
                "one two\nthree \n",
                "one two \nthree\n",
            ] {
                let failures = failures_against_a_variant(variant, actual);
                assert_eq!(failures.len(), 1, "{actual:?} matched the variant {variant:?}");
            }
        }

        #[test]
        fn an_empty_or_partial_output_does_not_match_a_variant() {
            let variant = "one two\nthree\n";
            for actual in ["", "one two", "two\nthree\n", "one\nthree\n"] {
                let failures = failures_against_a_variant(variant, actual);
                assert_eq!(failures.len(), 1, "{actual:?} matched the variant {variant:?}");
            }
        }

        /// A real OCR write of a listed page keeps a golden that differs from the output while the output
        /// is a recorded variant of the page, and replaces the golden once that variant is gone.
        #[test]
        fn write_mode_keeps_the_golden_of_a_page_read_as_a_variant() {
            let Some(page) = crate::route_witnesses::listed_page(crate::route_witnesses::SCAN) else {
                return;
            };
            let dir = tempfile::tempdir().expect("tempdir");
            let (pages, snapshots) = (dir.path().join("pages"), dir.path().join("snapshots"));
            let name = file_name(&page);
            std::fs::create_dir_all(&pages).expect("create the pages folder");
            std::fs::copy(&page, pages.join(&name)).expect("copy the page");
            let expected = list(&[(name.as_str(), sha256_hex(&page).as_str())]);
            let read = extract_with(&page, Route::OcrLayout).expect("an OCR read of the page");
            let golden = snapshots.join(snapshot_name(&name));
            std::fs::create_dir_all(&snapshots).expect("create the snapshots folder");
            std::fs::write(&golden, "an older golden").expect("write the golden");
            record_variant(&snapshots, stem(&name), "variant-b.md", &read);
            let list_path = dir.path().join("list.sha256");
            write_goldens(&pages, &list_path, &snapshots, &expected, Route::OcrLayout);
            assert_eq!(
                std::fs::read_to_string(&golden).expect("golden"),
                "an older golden",
                "the write replaced the golden of a page whose output is a recorded variant"
            );
            std::fs::remove_dir_all(snapshots.join(VARIANTS_DIR)).expect("remove the variants");
            write_goldens(&pages, &list_path, &snapshots, &expected, Route::OcrLayout);
            assert_eq!(std::fs::read_to_string(&golden).expect("golden"), read);
        }
    }
}

/// Route witnesses. The snapshots compare Markdown only, so they cannot show which engine read a
/// page. Each witness reads one page and checks the public result fields that name the engine: the
/// OCR backend of every OCR element for a known scan, and the tables that only the layout model
/// produces for a known table page. Each has a control that must fail on a read without the engine.
#[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
mod route_witnesses {
    use super::*;
    use xberg::ExtractedDocument;
    use xberg::types::{ExtractionMethod, OcrElementConfig, ProcessingWarning};

    /// A page of scanned print: only OCR yields most of its text.
    pub(super) const SCAN: &str = "usgs-ofr20221090-p7.pdf";
    /// A page whose tables exist only when the staged layout model loads and finds them.
    const TABLE_PAGE: &str = "nist-fips-197-upd1-p31.pdf";
    const TABLE_PAGE_TABLES: usize = 4;
    /// The two backend names that the Tesseract conversion writes on an OCR element.
    const TESSERACT_BACKENDS: [&str; 2] = ["tesseract", "tesseract-iterator"];

    /// The page's path once its hash matches the committed list, or `None` for a local opt-out.
    pub(super) fn listed_page(name: &str) -> Option<PathBuf> {
        if switch(SKIP_VAR) {
            assert!(std::env::var_os("CI").is_none(), "{SKIP_VAR}=1 must not be set in CI");
            eprintln!("Skipping route witness: {SKIP_VAR}=1 (local opt-out)");
            return None;
        }
        let digest = include_str!("fixtures/pdf/regression_pages.sha256")
            .lines()
            .find_map(|line| line.split_once("  ").filter(|(_, listed)| *listed == name))
            .unwrap_or_else(|| panic!("{name} is not in regression_pages.sha256"))
            .0;
        let page = get_test_documents_dir().join("pdf/regression_pages").join(name);
        assert_eq!(sha256_hex(&page), digest, "{name} differs from the list. {FETCH_HINT}");
        Some(page)
    }

    fn read(page: &Path, route: Route) -> ExtractedDocument {
        let mut config = route.config();
        if let Some(ocr) = config.ocr.as_mut() {
            ocr.element_config = Some(OcrElementConfig {
                include_elements: true,
                ..Default::default()
            });
        }
        extract_uri_document_blocking(page, Some("application/pdf"), &config)
            .unwrap_or_else(|e| panic!("extract {page:?}: {e}"))
    }

    /// What is wrong with a read that should come from Tesseract, as one message per problem.
    fn scan_problems(document: &ExtractedDocument) -> Vec<String> {
        let mut problems = Vec::new();
        if document.extraction_method != Some(ExtractionMethod::Ocr) {
            problems.push(format!(
                "extraction method is {:?}, expected Ocr",
                document.extraction_method
            ));
        }
        let elements = document.ocr_elements.as_slice();
        if elements.is_empty() {
            problems.push("the read holds no OCR element".to_string());
        }
        let others: BTreeSet<String> = elements
            .iter()
            .map(|element| element.backend_metadata.get("backend"))
            .filter(|backend| {
                !backend
                    .and_then(|name| name.as_str())
                    .is_some_and(|name| TESSERACT_BACKENDS.contains(&name))
            })
            .map(|backend| format!("{backend:?}"))
            .collect();
        if !others.is_empty() {
            problems.push(format!(
                "OCR elements carry the backends {others:?}, expected Tesseract on every element"
            ));
        }
        problems
    }

    /// What is wrong with a read that should carry the layout model's tables.
    fn table_problems(document: &ExtractedDocument) -> Vec<String> {
        let mut problems: Vec<String> = document
            .processing_warnings
            .iter()
            .filter(|warning| warning.source == "layout")
            .map(|warning| format!("the layout stage reported: {}", warning.message))
            .collect();
        if document.tables.len() != TABLE_PAGE_TABLES {
            let rows: Vec<usize> = document.tables.iter().map(|table| table.cells.len()).collect();
            problems.push(format!(
                "found {} tables with {rows:?} rows, expected {TABLE_PAGE_TABLES}",
                document.tables.len()
            ));
        }
        problems
    }

    #[test]
    fn ocr_route_reads_a_known_scan_with_tesseract() {
        let Some(page) = listed_page(SCAN) else { return };
        let problems = scan_problems(&read(&page, Route::OcrLayout));
        assert!(problems.is_empty(), "{SCAN}: {problems:?}");
    }

    #[test]
    fn staged_layout_model_serves_a_known_table_page() {
        let Some(page) = listed_page(TABLE_PAGE) else { return };
        let problems = table_problems(&read(&page, Route::OcrLayout));
        assert!(
            problems.is_empty(),
            "{TABLE_PAGE}: {problems:?}{}",
            Route::OcrLayout.environment_note()
        );
    }

    /// One element read by Tesseract must not vouch for another: the read cut to two elements
    /// fails when the second carries no backend, a backend that is not a string, or another name,
    /// also one that holds "tesseract" before or after other text. Each exact Tesseract name passes.
    #[test]
    fn scan_witness_refuses_an_untagged_ocr_element() {
        let Some(page) = listed_page(SCAN) else { return };
        let mut two = read(&page, Route::OcrLayout);
        let elements = &mut two.ocr_elements;
        assert!(elements.len() >= 2, "{SCAN} has fewer than two OCR elements");
        elements.truncate(2);
        let problems = scan_problems(&two);
        assert!(problems.is_empty(), "two Tesseract elements must pass: {problems:?}");
        for name in ["tesseract", "tesseract-iterator"] {
            let mut tagged = two.clone();
            tagged.ocr_elements[1]
                .backend_metadata
                .insert("backend".to_string(), serde_json::json!(name));
            let problems = scan_problems(&tagged);
            assert!(
                problems.is_empty(),
                "an element tagged {name:?} must pass: {problems:?}"
            );
        }
        let others =
            ["paddleocr", "paddleocr-tesseract", "tesseract-impostor"].map(|name| Some(serde_json::json!(name)));
        for backend in [None, Some(serde_json::json!(7))].into_iter().chain(others) {
            let mut cut = two.clone();
            let metadata = &mut cut.ocr_elements[1].backend_metadata;
            match backend.clone() {
                None => metadata.remove("backend"),
                Some(value) => metadata.insert("backend".to_string(), value),
            };
            assert!(
                !scan_problems(&cut).is_empty(),
                "one Tesseract element and one with backend {backend:?} passed"
            );
            cut.ocr_elements.reverse();
            assert!(
                !scan_problems(&cut).is_empty(),
                "one element with backend {backend:?} before a Tesseract element passed"
            );
        }
    }

    /// An OCR read that holds no OCR element names no engine, so it cannot pass.
    #[test]
    fn scan_witness_refuses_a_read_without_ocr_elements() {
        let Some(page) = listed_page(SCAN) else { return };
        let mut document = read(&page, Route::OcrLayout);
        document.ocr_elements = Vec::new();
        assert!(
            !scan_problems(&document).is_empty(),
            "a read without OCR elements passed"
        );
    }

    /// The native read of the same pages has no OCR and no layout model, so both witnesses must fail.
    #[test]
    fn witnesses_reject_the_native_read_of_their_pages() {
        let (Some(scan), Some(table)) = (listed_page(SCAN), listed_page(TABLE_PAGE)) else {
            return;
        };
        let problems = scan_problems(&read(&scan, Route::Native));
        assert!(
            problems.iter().any(|problem| problem.contains("Native")),
            "{problems:?}"
        );
        let problems = table_problems(&read(&table, Route::Native));
        assert!(problems.iter().any(|problem| problem.contains("found")), "{problems:?}");
    }

    /// A failed layout stage leaves the tables of the page to other readers and adds a warning.
    #[test]
    fn table_witness_names_a_failed_layout_stage() {
        let Some(page) = listed_page(TABLE_PAGE) else { return };
        let mut document = read(&page, Route::OcrLayout);
        document.processing_warnings.push(ProcessingWarning {
            source: "layout".into(),
            message: "layout detection failed: model missing".into(),
        });
        let problems = table_problems(&document);
        assert!(
            problems.iter().any(|problem| problem.contains("model missing")),
            "{problems:?}"
        );
    }
}

/// Caller-threshold assertions for pages whose OCR route is not snapshotted. The page stays
/// listed and hashed as an input; only the default-route content snapshot is replaced by a test
/// that forces the embedded-image retry and checks the caller's noise policy.
#[cfg(all(feature = "ocr", feature = "layout-detection", feature = "bundle-tessdata-eng"))]
mod ocr_threshold_pages {
    use super::*;
    use crate::helpers::extract_uri_document_with_options_blocking;
    use xberg::cancellation::ExtractOptions;
    use xberg::types::ExtractionMethod;

    /// Under 104 MiB the 4050 x 2700 progressive JPEG render is refused (it needs about 118 MB of
    /// rasters and canvas) while the embedded-image retry at its proven 300 dpi fits (about 94
    /// MB). Tesseract's heavy-grain read is dominated by one- and two-character words, so the
    /// embedded-image retry is judged as suspected recognition noise by the caller's thresholds.
    const RETRY_BUDGET: usize = 104 * 1024 * 1024;

    fn config(discard_suspected_ocr_noise: bool) -> ExtractionConfig {
        let mut config: ExtractionConfig = serde_json::from_value(serde_json::json!({
            "use_cache": false,
            "output_format": "plain",
            "ocr": {
                "backend": "tesseract",
                "language": ["eng"],
                "pipeline": {"stages": [{"backend": "tesseract", "priority": 100}]},
                "quality_thresholds": {"discard_suspected_ocr_noise": discard_suspected_ocr_noise},
            },
            "pages": {"extract_pages": true},
        }))
        .expect("Tesseract configuration");
        config
            .security_limits
            .get_or_insert_with(Default::default)
            .max_content_size = RETRY_BUDGET;
        config
    }

    /// Reads `page` with a one-thread fan-out, the budget the retry assertions were written for.
    fn read(page: &Path, discard_suspected_ocr_noise: bool) -> xberg::Result<xberg::ExtractedDocument> {
        extract_uri_document_with_options_blocking(
            page,
            Some("application/pdf"),
            &config(discard_suspected_ocr_noise),
            &ExtractOptions::new().with_max_threads(1),
        )
    }

    fn warnings_containing<'a>(document: &'a xberg::ExtractedDocument, part: &str) -> Vec<&'a str> {
        document
            .processing_warnings
            .iter()
            .map(|warning| warning.message.as_ref())
            .filter(|message| message.contains(part))
            .collect()
    }

    #[test]
    fn embedded_image_retry_follows_the_callers_noise_threshold() {
        if switch(SKIP_VAR) {
            assert!(std::env::var_os("CI").is_none(), "{SKIP_VAR}=1 must not be set in CI");
            eprintln!("Skipping regression page: {SKIP_VAR}=1 (local opt-out)");
            return;
        }
        let file_name = "synthetic-xobject-noise-thresholds-3691.pdf";
        assert!(
            OCR_TARGETED_PAGES.iter().any(|&(name, _)| name == file_name),
            "{file_name} must be listed in OCR_TARGETED_PAGES"
        );
        let page = get_test_documents_dir().join("pdf/regression_pages").join(file_name);
        let digest = include_str!("fixtures/pdf/regression_pages.sha256")
            .lines()
            .find_map(|line| line.split_once("  ").filter(|(_, listed)| *listed == file_name))
            .expect("pinned regression page")
            .0;
        assert_eq!(sha256_hex(&page), digest);

        let kept = read(&page, false)
            .unwrap_or_else(|error| panic!("{file_name}: discard=false failed: {error}. {FETCH_HINT}"));
        assert_eq!(kept.extraction_method, Some(ExtractionMethod::Ocr));
        assert!(!kept.content.trim().is_empty(), "{file_name}: kept read has no text");
        let recovered = warnings_containing(&kept, "OCR was retried on the embedded image bytes");
        assert_eq!(recovered.len(), 1, "{:?}", kept.processing_warnings);
        let noise = warnings_containing(&kept, "suspected OCR recognition noise");
        assert_eq!(noise.len(), 1, "{:?}", kept.processing_warnings);
        assert!(noise[0].contains("its text was retained"), "{}", noise[0]);

        let error = read(&page, true)
            .expect_err("discard_suspected_ocr_noise = true must refuse the noisy embedded-image retry")
            .to_string();
        assert!(error.contains("All OCR pipeline backends failed"), "{error}");
        assert!(error.contains("image working budget"), "{error}");
    }
}

/// Negative controls for the bracket check of the math-span test: only a closer that matches the
/// innermost opener passes.
#[test]
fn the_bracket_check_rejects_a_closer_of_another_kind_and_an_unclosed_opener() {
    for balanced in ["(a) + [b] \u{2212} {c}", "f(x[i], {j})"] {
        assert_eq!(bracket_fault(balanced), None, "{balanced:?}");
    }
    for faulty in ["(a]", "[a)", "{(a}", "a)", "(a", "(a)("] {
        assert!(bracket_fault(faulty).is_some(), "{faulty:?} passes the bracket check");
    }
}

/// A number with a thousands group, such as `18,900`, with nothing around it.
fn is_grouped_value(word: &str) -> bool {
    word.split_once(',').is_some_and(|(head, tail)| {
        (1..=3).contains(&head.len()) && tail.len() == 3 && head.chars().chain(tail.chars()).all(|c| c.is_ascii_digit())
    })
}

/// The grouped values that a table row holds and a line outside every table row repeats.
fn table_values_repeated_outside_tables(markdown: &str) -> Vec<String> {
    let (table, prose): (Vec<&str>, Vec<&str>) = markdown.lines().partition(|line| line.starts_with('|'));
    let held: BTreeSet<&str> = table
        .iter()
        .flat_map(|line| line.split_whitespace())
        .filter(|word| is_grouped_value(word))
        .collect();
    prose
        .iter()
        .flat_map(|line| line.split_whitespace())
        .map(|word| word.trim_matches('*'))
        .filter(|word| is_grouped_value(word) && held.contains(word))
        .map(str::to_owned)
        .collect()
}

/// The band boundary values of the six tax-table pages are the row labels of the table. A heading
/// that is read in one piece must not bring them back as text after the table.
#[test]
fn tax_band_values_appear_only_in_the_table_on_the_six_irs_pages() {
    if switch(SKIP_VAR) {
        assert!(std::env::var_os("CI").is_none(), "{SKIP_VAR}=1 must not be set in CI");
        return;
    }
    assert_eq!(
        table_values_repeated_outside_tables("| 18,900 18,950 |\n\n**18,900 18,950 19,100**"),
        ["18,900", "18,950"],
        "the check finds a value repeated outside the table"
    );
    assert!(table_values_repeated_outside_tables("| 18,900 |\n\nat least $18,900 or 7,830").is_empty());
    for number in [19, 20, 23, 24, 25, 26] {
        let name = format!("irs-i1040tt--2024-p{number}.pdf");
        let page = get_test_documents_dir().join("pdf/regression_pages").join(&name);
        let (_, content) = extract_all(&[page]).pop().expect("one extracted page");
        let content = content.unwrap_or_else(|error| panic!("{name}: {error}. {FETCH_HINT}"));
        let in_table = content
            .lines()
            .filter(|line| line.starts_with('|'))
            .flat_map(|line| line.split_whitespace())
            .filter(|word| is_grouped_value(word))
            .count();
        assert!(in_table > 100, "{name}: the table holds {in_table} grouped values");
        let repeated = table_values_repeated_outside_tables(&content);
        assert!(
            repeated.is_empty(),
            "{name}: {} table values are repeated outside the table, first {:?}",
            repeated.len(),
            &repeated[..repeated.len().min(6)]
        );
    }
}
