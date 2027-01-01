#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "layout-detection",
    feature = "bundle-tessdata-eng"
))]

mod helpers;

use helpers::{extract_uri_document_blocking, get_test_documents_dir};
use pulldown_cmark::{Event, Options, Parser};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization as _;
use xberg::{ExtractionConfig, OcrConfig, OutputFormat};

const STALE_PAGES: &[&str] = &[
    "arxiv-2305.08917v2-p12",
    "arxiv-2403.00970v1-p3",
    "arxiv-2403.01153v1-p2",
    "arxiv-2403.01153v1-p3",
    "arxiv-2403.01153v1-p4",
    "arxiv-2403.01333v1-p5",
    "arxiv-2403.02507v1-p3",
    "arxiv-2403.02894v1-p2",
    "arxiv-2403.02894v1-p4",
    "arxiv-2403.02894v1-p5",
    "arxiv-2405.00569v2-p12",
    "arxiv-2405.00569v2-p21",
    "arxiv-2405.00569v2-p4",
    "arxiv-2405.00569v2-p9",
    "budget-fy1997-historical-tables-p23",
    "budget-fy2012-historical-tables-p355",
    "budget-fy2012-historical-tables-p50",
    "fr-2025-04604-nofa-p5",
    "fr-2026-08190-hcbs-p12",
    "gsa-sf1449-p1",
    "gsa-sf1449-p2",
    "gutenberg-36670-p133",
    "gutenberg-38769-p281",
    "gutenberg-38769-p319",
    "gutenberg-38769-p412",
    "gutenberg-38769-p437",
    "gutenberg-38769-p490",
    "irs-f1040--2024-p2",
    "irs-f4562--2024-p1",
    "irs-f8829--2024-p1",
    "irs-f941--2024-p3",
    "irs-fw9--2024-p4",
    "irs-p946--2024-p4",
    "nasa-naca-report-1135-p25",
    "nasa-naca-report-1135-p40",
    "nist-fips-197-upd1-p31",
    "nist-sp800-22r1a-p126",
    "nist-sp800-22r1a-p17",
    "nist-sp800-22r1a-p34",
    "nist-sp800-22r1a-p64",
    "nist-sp800-22r1a-p74",
    "nist-sp811-2008-p34",
    "nist-sp811-2008-p7",
    "plos-journal.pcbi.1010783-p11",
    "plos-journal.pcbi.1010783-p15",
    "plos-journal.pcbi.1012696-p8",
    "synthetic-display-math-escapes-3705",
    "synthetic-low-confidence-retry-3667",
    "treasury-frusg-fy2025-p66",
    "treasury-frusg-fy2025-p67",
    "usgs-dr1160-p14",
    "usgs-dr1160-p25",
    "usgs-mcs2024-copper-p2",
    "usgs-ofr20221090-p26",
];

const PROTECTED_PAGES: &[&str] = &[
    "arxiv-2302.00681v1-p3",
    "arxiv-2302.00681v1-p5",
    "arxiv-2305.08917v2-p2",
    "arxiv-2403.02163v1-p5",
    "arxiv-2403.02163v1-p7",
    "arxiv-2405.00399v1-p16",
    "fr-2025-20251-partb-rates-p7",
    "gutenberg-33283-p84",
    "gutenberg-38769-p458",
    "gutenberg-38769-p74",
    "synthetic-symbol-bracket-pieces-3685",
];

const CANDIDATES: &[(&str, &str)] = &[
    (
        "nasa-naca-report-1135-p25.pdf",
        "1696465613177c9059fea2edd8a109c753c649fdfb80cf33712d9d890f0a3ed0",
    ),
    (
        "usgs-ofr20221090-p26.pdf",
        "c3d70969dab0e73621ffdd9e7b770d64e250840a5bd49fbd00c6d70da0b0947e",
    ),
    (
        "gsa-sf1449-p2.pdf",
        "d0215541132aa27ca81242dd2872ddeeff6a4627944f709c7dd21cca2f3b6d39",
    ),
    (
        "gutenberg-38769-p281.pdf",
        "f1eec65c83ef463e4f28424a4e82b38e0e83be577dbc58337995cabba1c4e393",
    ),
    (
        "irs-p946--2024-p4.pdf",
        "fab06dc4b3478e30e6978c00da0e69afd83b8a41a1b65d401ea3a44437e945e3",
    ),
];

struct CandidateOutput {
    name: &'static str,
    pdf_sha256: &'static str,
    snapshot: PathBuf,
    old_markdown_sha256: String,
    current_markdown_sha256: String,
    nonspace_sha256: String,
    structure_sha256: String,
    whitespace_edits: Option<Vec<WhitespaceEdit>>,
    current_markdown: String,
}

struct WhitespaceEdit {
    nonspace_scalar_boundary: usize,
    old_ascii_hex: String,
    new_ascii_hex: String,
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pdf")
}

fn route_config() -> ExtractionConfig {
    let base = ExtractionConfig {
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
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
    }
}

fn digest(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn fixture_sha256(path: &Path) -> String {
    digest(std::fs::read(path).unwrap_or_else(|_| {
        panic!(
            "candidate PDF is unavailable: {}",
            path.file_stem().unwrap_or_default().to_string_lossy()
        )
    }))
}

fn nonspace_sha256(markdown: &str) -> String {
    let mut digest = Sha256::new();
    for scalar in markdown.chars().filter(|scalar| !scalar.is_whitespace()) {
        let mut encoded = [0; 4];
        digest.update(scalar.encode_utf8(&mut encoded).as_bytes());
    }
    hex::encode(digest.finalize())
}

fn markdown_structure(markdown: &str) -> Vec<String> {
    Parser::new_ext(markdown, Options::all())
        .filter_map(|event| match event {
            Event::Start(tag) => Some(format!("start:{tag:?}\n")),
            Event::End(tag) => Some(format!("end:{tag:?}\n")),
            Event::SoftBreak => Some("soft-break\n".to_string()),
            Event::HardBreak => Some("hard-break\n".to_string()),
            Event::Rule => Some("rule\n".to_string()),
            Event::TaskListMarker(checked) => Some(format!("task:{checked}\n")),
            Event::Code(code) => Some(format!("code:{code:?}\n")),
            Event::Html(html) => Some(format!("html:{html:?}\n")),
            Event::InlineHtml(html) => Some(format!("inline-html:{html:?}\n")),
            Event::InlineMath(math) => Some(format!("inline-math:{math:?}\n")),
            Event::DisplayMath(math) => Some(format!("display-math:{math:?}\n")),
            _ => None,
        })
        .collect()
}

#[derive(Default)]
struct StructureInventory {
    kinds: Vec<&'static str>,
    skeleton: Vec<String>,
    tables: usize,
    rows: usize,
    cells: usize,
}

fn structure_inventory(markdown: &str) -> StructureInventory {
    use pulldown_cmark::{Tag, TagEnd};

    let mut result = StructureInventory::default();
    for event in Parser::new_ext(markdown, Options::all()) {
        let kind = match event {
            Event::Start(ref tag) => {
                let end = tag.to_end();
                if !matches!(
                    end,
                    TagEnd::Emphasis
                        | TagEnd::Strong
                        | TagEnd::Strikethrough
                        | TagEnd::Superscript
                        | TagEnd::Subscript
                        | TagEnd::Link
                        | TagEnd::Image
                ) {
                    result.skeleton.push(format!("start:{end:?}\n"));
                }
                match tag {
                    Tag::Table(alignments) => {
                        result.tables += 1;
                        result.skeleton.push(format!("alignment:{alignments:?}\n"));
                        "table_start"
                    }
                    Tag::TableRow => {
                        result.rows += 1;
                        "row_start"
                    }
                    Tag::TableCell => {
                        result.cells += 1;
                        "cell_start"
                    }
                    Tag::Paragraph => "paragraph_start",
                    _ => "other_start",
                }
            }
            Event::End(tag) => {
                if !matches!(
                    tag,
                    TagEnd::Emphasis
                        | TagEnd::Strong
                        | TagEnd::Strikethrough
                        | TagEnd::Superscript
                        | TagEnd::Subscript
                        | TagEnd::Link
                        | TagEnd::Image
                ) {
                    result.skeleton.push(format!("end:{tag:?}\n"));
                }
                match tag {
                    TagEnd::Table => "table_end",
                    TagEnd::TableRow => "row_end",
                    TagEnd::TableCell => "cell_end",
                    TagEnd::Paragraph => "paragraph_end",
                    _ => "other_end",
                }
            }
            Event::SoftBreak => "soft_break",
            Event::HardBreak => "hard_break",
            Event::Rule => {
                result.skeleton.push("rule\n".into());
                "rule"
            }
            Event::TaskListMarker(_) => "task",
            Event::Code(_) => "code",
            Event::Html(_) => "html",
            Event::InlineHtml(_) => "inline_html",
            Event::InlineMath(_) => "inline_math",
            Event::DisplayMath(_) => {
                result.skeleton.push("display_math\n".into());
                "display_math"
            }
            _ => continue,
        };
        result.kinds.push(kind);
    }
    result
}

fn trace_structure(
    page: &str,
    previous: &str,
    current: &str,
    strict: (&[String], &[String]),
    document: &xberg::types::ExtractedDocument,
) {
    let old = structure_inventory(previous);
    let new = structure_inventory(current);
    let first = strict.0.iter().zip(strict.1).position(|(a, b)| a != b);
    let first = first.or_else(|| (strict.0.len() != strict.1.len()).then_some(strict.0.len().min(strict.1.len())));
    let at = first.map_or(-1, |index| index as i64);
    let kind =
        |receipt: &StructureInventory| first.map_or("none", |index| receipt.kinds.get(index).copied().unwrap_or("eof"));
    let route = document
        .extraction_method
        .map_or("unrecorded", xberg::types::ExtractionMethod::as_str);
    let layout_warnings = document
        .processing_warnings
        .iter()
        .filter(|warning| {
            matches!(
                warning.source.as_ref(),
                "layout" | "layout-ocr" | "pdf_tables" | "image_tables"
            )
        })
        .count();
    println!(
        "5996_structure page={page} route={route} dto_tables={} layout_warnings={layout_warnings} old={} new={} old_nonspace={} new_nonspace={} old_strict={} new_strict={} old_skeleton={} new_skeleton={} old_events={} new_events={} old_blocks={} new_blocks={} old_tables={} new_tables={} old_rows={} new_rows={} old_cells={} new_cells={} first={at} old_kind={} new_kind={}",
        document.tables.len(),
        digest(previous),
        digest(current),
        nonspace_sha256(previous),
        nonspace_sha256(current),
        structure_sha256(strict.0),
        structure_sha256(strict.1),
        structure_sha256(&old.skeleton),
        structure_sha256(&new.skeleton),
        old.kinds.len(),
        new.kinds.len(),
        old.skeleton.len(),
        new.skeleton.len(),
        old.tables,
        new.tables,
        old.rows,
        new.rows,
        old.cells,
        new.cells,
        kind(&old),
        kind(&new),
    );
}

fn structure_sha256(structure: &[String]) -> String {
    let mut digest = Sha256::new();
    for shape in structure {
        digest.update(shape.as_bytes());
    }
    hex::encode(digest.finalize())
}

fn whitespace_runs(markdown: &str) -> Vec<String> {
    let mut runs = vec![String::new()];
    for scalar in markdown.chars() {
        if scalar.is_whitespace() {
            runs.last_mut().expect("initial whitespace run").push(scalar);
        } else {
            runs.push(String::new());
        }
    }
    runs
}

fn ascii_whitespace_hex(run: &str) -> Option<String> {
    if run
        .bytes()
        .any(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c))
    {
        return None;
    }
    if run.is_empty() {
        return Some("-".to_string());
    }
    Some(
        run.bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<Vec<_>>()
            .join(","),
    )
}

fn ascii_whitespace_edits(old: &str, current: &str) -> Option<Vec<WhitespaceEdit>> {
    let previous_runs = whitespace_runs(old);
    let current_runs = whitespace_runs(current);
    if previous_runs.len() != current_runs.len() {
        return None;
    }
    let mut edits = Vec::new();
    for (boundary, (previous, current)) in previous_runs.iter().zip(current_runs).enumerate() {
        if previous != &current {
            edits.push(WhitespaceEdit {
                nonspace_scalar_boundary: boundary,
                old_ascii_hex: ascii_whitespace_hex(previous)?,
                new_ascii_hex: ascii_whitespace_hex(&current)?,
            });
        }
    }
    Some(edits)
}

fn validate_page_sets() {
    assert_eq!(STALE_PAGES.len(), 54);
    assert_eq!(PROTECTED_PAGES.len(), 11);
    assert_eq!(CANDIDATES.len(), 5);
    let stale: BTreeSet<_> = STALE_PAGES.iter().copied().collect();
    let protected: BTreeSet<_> = PROTECTED_PAGES.iter().copied().collect();
    let candidates: BTreeSet<_> = CANDIDATES
        .iter()
        .map(|(name, _)| name.trim_end_matches(".pdf"))
        .collect();
    assert_eq!(stale.len(), STALE_PAGES.len(), "duplicate stale page");
    assert_eq!(protected.len(), PROTECTED_PAGES.len(), "duplicate protected page");
    assert_eq!(candidates.len(), CANDIDATES.len(), "duplicate candidate page");
    assert!(
        stale.is_disjoint(&protected),
        "approved stale and protected OCR page sets overlap"
    );
    for &(name, _) in CANDIDATES {
        let page = name.strip_suffix(".pdf").expect("candidate is a PDF");
        assert!(stale.contains(page), "candidate is not approved stale: {page}");
        assert!(!protected.contains(page), "candidate is protected: {page}");
    }
}

fn candidate_spec(name: &str) -> (&'static str, &'static str) {
    CANDIDATES
        .iter()
        .find(|(candidate, _)| *candidate == name || candidate.strip_suffix(".pdf") == Some(name))
        .copied()
        .unwrap_or_else(|| panic!("page is outside the five approved candidates: {name}"))
}

fn verified_candidate_output(name: &str) -> CandidateOutput {
    validate_page_sets();
    let (name, expected_pdf_sha256) = candidate_spec(name);
    let manifest = std::fs::read_to_string(fixtures_dir().join("regression_pages.sha256")).expect("read the page list");
    let pages_dir = get_test_documents_dir().join("pdf/regression_pages");
    let snapshots = fixtures_dir().join("regression_pages_ocr");
    let config = route_config();
    let page = pages_dir.join(name);
    let page_stem = name.trim_end_matches(".pdf");
    let listed = manifest
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?, fields.next()?))
        })
        .filter(|(_, listed_name)| *listed_name == name)
        .collect::<Vec<_>>();
    assert_eq!(
        listed.len(),
        1,
        "candidate is absent or duplicated in the page list: {page_stem}"
    );
    assert_eq!(
        listed[0].0, expected_pdf_sha256,
        "pinned page digest changed: {page_stem}"
    );
    assert_eq!(
        fixture_sha256(&page),
        expected_pdf_sha256,
        "fixture digest changed: {page_stem}"
    );

    let snapshot = snapshots.join(format!("{page_stem}.md"));
    let previous =
        std::fs::read_to_string(&snapshot).unwrap_or_else(|_| panic!("candidate snapshot is unavailable: {page_stem}"));
    let document = extract_uri_document_blocking(&page, Some("application/pdf"), &config)
        .unwrap_or_else(|_| panic!("candidate OCR extraction failed: {page_stem}"));
    let current = document.content.nfc().collect::<String>();
    let previous_structure = markdown_structure(&previous);
    let current_structure = markdown_structure(&current);
    trace_structure(
        page_stem,
        &previous,
        &current,
        (&previous_structure, &current_structure),
        &document,
    );

    assert!(
        previous
            .chars()
            .filter(|scalar| !scalar.is_whitespace())
            .eq(current.chars().filter(|scalar| !scalar.is_whitespace())),
        "non-whitespace Markdown changed: {page_stem}"
    );
    assert!(
        previous_structure == current_structure,
        "Markdown block/table structure changed: {page_stem}"
    );
    CandidateOutput {
        name: page_stem,
        pdf_sha256: expected_pdf_sha256,
        snapshot,
        old_markdown_sha256: digest(previous.as_bytes()),
        current_markdown_sha256: digest(current.as_bytes()),
        nonspace_sha256: nonspace_sha256(&current),
        structure_sha256: structure_sha256(&current_structure),
        whitespace_edits: ascii_whitespace_edits(&previous, &current),
        current_markdown: current,
    }
}

fn candidate_receipt(candidate: CandidateOutput) {
    println!(
        "5996_candidate page={} pdf_sha256={} old_markdown_sha256={} current_markdown_sha256={} nonspace_sha256={} structure_sha256={} changed={} ascii_whitespace_edits={}",
        candidate.name,
        candidate.pdf_sha256,
        candidate.old_markdown_sha256,
        candidate.current_markdown_sha256,
        candidate.nonspace_sha256,
        candidate.structure_sha256,
        candidate.old_markdown_sha256 != candidate.current_markdown_sha256,
        candidate
            .whitespace_edits
            .as_ref()
            .map_or_else(|| "unavailable".to_string(), |edits| edits.len().to_string()),
    );
    if let Some(edits) = candidate.whitespace_edits {
        for edit in edits {
            println!(
                "5996_ascii_ws_edit page={} old_markdown_sha256={} current_markdown_sha256={} nonspace_scalar_boundary={} old_ascii_ws_hex={} new_ascii_ws_hex={}",
                candidate.name,
                candidate.old_markdown_sha256,
                candidate.current_markdown_sha256,
                edit.nonspace_scalar_boundary,
                edit.old_ascii_hex,
                edit.new_ascii_hex,
            );
        }
    } else {
        println!(
            "5996_ascii_ws_edits_unavailable page={} old_markdown_sha256={} current_markdown_sha256={}",
            candidate.name, candidate.old_markdown_sha256, candidate.current_markdown_sha256
        );
    }
}

#[test]
fn nasa_naca_report_1135_p25() {
    candidate_receipt(verified_candidate_output(CANDIDATES[0].0));
}

#[test]
fn usgs_ofr20221090_p26() {
    candidate_receipt(verified_candidate_output(CANDIDATES[1].0));
}

#[test]
fn gsa_sf1449_p2() {
    candidate_receipt(verified_candidate_output(CANDIDATES[2].0));
}

#[test]
fn gutenberg_38769_p281() {
    candidate_receipt(verified_candidate_output(CANDIDATES[3].0));
}

#[test]
fn irs_p946_2024_p4() {
    candidate_receipt(verified_candidate_output(CANDIDATES[4].0));
}

#[test]
fn write_approved_5996_whitespace_candidate_snapshots() {
    const WRITE_VAR: &str = "XBERG_PDF_PAGES_5996_GOLDEN_WRITE";
    const PAGES_VAR: &str = "XBERG_PDF_PAGES_5996_GOLDEN_PAGES";
    assert!(
        std::env::var_os(WRITE_VAR).is_some_and(|value| value == "1"),
        "set {WRITE_VAR}=1 to write the five reviewed snapshots"
    );
    assert!(
        std::env::var_os("XBERG_PDF_PAGES_GOLDEN_WRITE").is_none(),
        "the whole-suite write switch must not be set for a bounded candidate refresh"
    );
    assert!(
        std::env::var_os("CI").is_none(),
        "candidate refresh is local-only; CI may collect proof receipts but must not write fixtures"
    );

    let selection = std::env::var(PAGES_VAR)
        .unwrap_or_else(|_| panic!("set {PAGES_VAR} to a comma-separated subset of the five reviewed page IDs"));
    let selected = selection.split(',').collect::<BTreeSet<_>>();
    assert_eq!(
        selected.len(),
        selection.split(',').count(),
        "duplicate selected candidate page"
    );
    assert!(!selected.is_empty(), "select at least one candidate page");
    let candidates = selected
        .iter()
        .map(|name| verified_candidate_output(name))
        .collect::<Vec<_>>();
    for candidate in &candidates {
        assert!(
            candidate.whitespace_edits.is_some(),
            "candidate has no ASCII whitespace-only edit receipt: {}",
            candidate.name
        );
    }
    let changed = candidates
        .iter()
        .filter(|candidate| candidate.old_markdown_sha256 != candidate.current_markdown_sha256)
        .filter(|candidate| candidate.whitespace_edits.is_some())
        .filter(|candidate| !matches_a_variant(candidate.name, &candidate.current_markdown))
        .collect::<Vec<_>>();
    for candidate in &changed {
        let metadata = std::fs::symlink_metadata(&candidate.snapshot)
            .unwrap_or_else(|_| panic!("candidate output is unavailable: {}", candidate.name));
        assert!(
            metadata.file_type().is_file(),
            "candidate output is not a regular file: {}",
            candidate.name
        );
    }
    for candidate in &changed {
        std::fs::write(&candidate.snapshot, &candidate.current_markdown)
            .unwrap_or_else(|_| panic!("candidate snapshot write failed: {}", candidate.name));
    }
    println!("5996_candidate_snapshots_written={}", changed.len());
}

fn matches_a_variant(name: &str, actual: &str) -> bool {
    let dir = fixtures_dir().join("regression_pages_ocr/variants").join(name);
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            entry.path().extension().is_some_and(|extension| extension == "md")
                && std::fs::read_to_string(entry.path()).is_ok_and(|variant| variant == actual)
        })
    })
}
