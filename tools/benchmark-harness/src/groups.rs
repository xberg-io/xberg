//! Fast benchmark groups: curated document subsets for targeted iteration.

use std::path::Path;

use crate::Result;
use crate::corpus::{CorpusDocument, CorpusFilter, build_corpus};

/// A named benchmark group backed by exact document IDs and/or fixture metadata.
pub struct BenchmarkGroup {
    pub name: &'static str,
    pub description: &'static str,
    /// Exact fixture stems. These are intentionally not substring patterns.
    pub docs: &'static [&'static str],
    /// Match any fixture whose `metadata.size_tier` is one of these values.
    pub size_tiers: &'static [&'static str],
    /// Match any fixture whose `metadata.role` is one of these values.
    pub roles: &'static [&'static str],
    /// Reject fixtures whose `metadata.role` is one of these values.
    /// Exclusions take precedence over every positive selector.
    pub excluded_roles: &'static [&'static str],
    /// Match any fixture containing one of these `metadata.cohorts` values.
    pub cohorts: &'static [&'static str],
    /// Select from every fixture format instead of only the PDF corpus. Such a group resolves to
    /// fixture paths relative to the fixtures root, since stems repeat across formats.
    pub all_formats: bool,
}

const PROMOTION_VALIDATION_DOCS: &[&str] = &[
    "0903.1810",
    "10075815",
    "113012366",
    "167647146",
    "2001.09113",
    "2026-13845",
    "2026-14578",
    "2211.13451",
    "26614980",
    concat!("ft_B", "AX_2012_page_100_t1"),
    concat!("ft_C", "B_2008_page_102_t0"),
    concat!("pb_1948bb0c-01f1-aa67-a1bd-", "4d54323f4f0d_page2"),
    concat!("pb_203924_", "fb04e77929bf4bbc93dbd659653a4f01_page26"),
    concat!("pb_B", "RWS-134565917_page1171"),
    concat!("pb_S", "ERFF_TX_random_pages_1_page650"),
    concat!("pb_f", "qr-retail-blackrock-global-allocation-fund-inc_page8"),
];

/// Issue #1406 regressions awaiting post-fix baseline/layout guardrail calibration.
///
/// Keep this exact set as the focused comparison integration point. Add score contracts to
/// `guardrails.json` only after fresh fixed outputs have been measured.
const PDF_REGRESSION_DOCS: &[&str] = &[
    "issue-1147-example",
    "nougat_004",
    "pdfa_001",
    "pdfa_031",
    "pdfa_045",
    "pr-136-example",
];

pub const GROUPS: &[BenchmarkGroup] = &[
    BenchmarkGroup {
        name: "hotspot",
        description: "Maintained fast loop for current PDF quality hotspots",
        docs: &[
            "160428551",
            "2309.17020",
            "24231810",
            "681693",
            concat!("ft_A", "CN_2009_page_102_t0"),
            "pb_FBLB-134215544_page147",
            "pb_fqr-retail-blackrock-global-allocation-fund-inc_page4",
            "pb_sample_page_16_page1",
        ],
        size_tiers: &[],
        roles: &[],
        excluded_roles: &[],
        cohorts: &[],
        all_formats: false,
    },
    BenchmarkGroup {
        name: "pdf-regressions",
        description: "Exact issue #1406 PDF quality regression cohort",
        docs: PDF_REGRESSION_DOCS,
        size_tiers: &[],
        roles: &[],
        excluded_roles: &[],
        cohorts: &[],
        all_formats: false,
    },
    BenchmarkGroup {
        name: "smoke",
        description: "Corpus-maintained smoke/tune tier, excluding evaluation holdouts",
        docs: &[],
        size_tiers: &["smoke"],
        roles: &[],
        excluded_roles: &["eval"],
        cohorts: &[],
        all_formats: false,
    },
    BenchmarkGroup {
        name: "promotion",
        description: "Smoke/tune tier plus the frozen exact validation gate, excluding evaluation holdouts",
        docs: PROMOTION_VALIDATION_DOCS,
        size_tiers: &["smoke"],
        roles: &[],
        excluded_roles: &["eval"],
        cohorts: &[],
        all_formats: false,
    },
    BenchmarkGroup {
        name: "holdout",
        description: "Final-only held-out evaluation fixtures of every format (metadata.role=eval)",
        docs: &[],
        size_tiers: &[],
        roles: &["eval"],
        excluded_roles: &[],
        cohorts: &[],
        all_formats: true,
    },
    BenchmarkGroup {
        name: "tables",
        description: "All fixtures tagged with the tables cohort",
        docs: &[],
        size_tiers: &[],
        roles: &[],
        excluded_roles: &[],
        cohorts: &["tables"],
        all_formats: false,
    },
    BenchmarkGroup {
        name: "structure",
        description: "All fixtures tagged with nested heading structure",
        docs: &[],
        size_tiers: &[],
        roles: &[],
        excluded_roles: &[],
        cohorts: &["nested-heading"],
        all_formats: false,
    },
    BenchmarkGroup {
        name: "lists",
        description: "All fixtures tagged with nested lists",
        docs: &[],
        size_tiers: &[],
        roles: &[],
        excluded_roles: &[],
        cohorts: &["nested-list"],
        all_formats: false,
    },
];

impl BenchmarkGroup {
    pub fn matches(&self, doc: &CorpusDocument) -> bool {
        let included = self.docs.contains(&doc.name.as_str())
            || metadata_string_matches(&doc.metadata, "size_tier", self.size_tiers)
            || metadata_string_matches(&doc.metadata, "role", self.roles)
            || metadata_array_matches(&doc.metadata, "cohorts", self.cohorts);
        included && !metadata_string_matches(&doc.metadata, "role", self.excluded_roles)
    }
}

fn metadata_string_matches(
    metadata: &std::collections::HashMap<String, serde_json::Value>,
    key: &str,
    expected: &[&str],
) -> bool {
    !expected.is_empty()
        && metadata
            .get(key)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| expected.contains(&value))
}

fn metadata_array_matches(
    metadata: &std::collections::HashMap<String, serde_json::Value>,
    key: &str,
    expected: &[&str],
) -> bool {
    !expected.is_empty()
        && metadata
            .get(key)
            .and_then(serde_json::Value::as_array)
            .is_some_and(|values| {
                values
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .any(|value| expected.contains(&value))
            })
}

/// Resolve a group to exact document selectors using current corpus metadata: fixture stems for
/// a PDF group, fixture paths relative to `fixtures_dir` for an
/// [`all_formats`](BenchmarkGroup::all_formats) one.
pub fn resolve_group_docs(fixtures_dir: &Path, group: &BenchmarkGroup) -> Result<Vec<String>> {
    let pdf_dir = fixtures_dir.join("pdf");
    let corpus_root = if !group.all_formats && pdf_dir.is_dir() {
        pdf_dir.as_path()
    } else {
        fixtures_dir
    };
    let docs = build_corpus(
        corpus_root,
        &CorpusFilter {
            file_types: (!group.all_formats).then(|| vec!["pdf".to_string()]),
            require_ground_truth: true,
            ..Default::default()
        },
    )?;
    let matches: Vec<String> = docs
        .into_iter()
        .filter(|doc| group.matches(doc))
        .map(|doc| {
            if group.all_formats {
                let relative = doc.fixture_path.strip_prefix(corpus_root).unwrap_or(&doc.fixture_path);
                relative.to_string_lossy().into_owned()
            } else {
                doc.name
            }
        })
        .collect();
    if matches.is_empty() {
        return Err(crate::Error::Config(format!(
            "benchmark group '{}' matched zero documents in {}",
            group.name,
            corpus_root.display()
        )));
    }
    Ok(matches)
}

/// Find a group by name, case-insensitive.
pub fn find_group(name: &str) -> Option<&'static BenchmarkGroup> {
    GROUPS.iter().find(|g| g.name.eq_ignore_ascii_case(name))
}

/// List all available group names.
pub fn group_names() -> Vec<&'static str> {
    GROUPS.iter().map(|g| g.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeSet, HashMap};
    use std::fs;
    use std::path::PathBuf;

    fn doc(name: &str, metadata: serde_json::Value) -> CorpusDocument {
        CorpusDocument {
            name: name.to_string(),
            document_path: PathBuf::new(),
            file_type: "pdf".to_string(),
            file_size: 0,
            ground_truth_text: None,
            ground_truth_markdown: None,
            metadata: serde_json::from_value::<HashMap<String, serde_json::Value>>(metadata).unwrap(),
            fixture_path: PathBuf::new(),
        }
    }

    fn write_fixture(root: &Path, name: &str, file_type: &str, metadata: serde_json::Value) {
        let document = format!("{name}.{file_type}");
        let ground_truth = format!("{name}.txt");
        fs::write(root.join(&document), "source").unwrap();
        fs::write(root.join(&ground_truth), "ground truth").unwrap();
        fs::write(
            root.join(format!("{name}.json")),
            serde_json::to_vec(&serde_json::json!({
                "document": document,
                "file_type": file_type,
                "file_size": 6,
                "metadata": metadata,
                "ground_truth": {
                    "text_file": ground_truth,
                    "source": "manual"
                }
            }))
            .unwrap(),
        )
        .unwrap();
    }

    fn resolve_maintained_group(fixtures: &Path, name: &str) -> Vec<String> {
        let group = find_group(name).unwrap();
        resolve_group_docs(fixtures, group).unwrap_or_else(|error| {
            panic!(
                "failed to resolve maintained '{name}' gate; ensure benchmark fixtures and LFS documents are available: {error}"
            )
        })
    }

    fn assert_maintained_group_size(fixtures: &Path, name: &str, expected: usize) {
        let docs = resolve_maintained_group(fixtures, name);
        assert_eq!(
            docs.len(),
            expected,
            "benchmark corpus rebuild changed maintained '{name}' gate size; review its membership before updating this assertion"
        );
    }

    #[test]
    fn fast_gates_exclude_evaluation_holdouts() {
        let smoke = find_group("smoke").unwrap();
        let promotion = find_group("promotion").unwrap();
        let holdout = find_group("holdout").unwrap();
        let tune_smoke = doc("a", serde_json::json!({"size_tier": "smoke", "role": "tune"}));
        let eval_smoke = doc("b", serde_json::json!({"size_tier": "smoke", "role": "eval"}));
        assert!(smoke.matches(&tune_smoke));
        assert!(!smoke.matches(&eval_smoke));
        assert!(promotion.matches(&tune_smoke));
        assert!(!promotion.matches(&eval_smoke));
        assert!(holdout.matches(&eval_smoke));
        assert!(!holdout.matches(&tune_smoke));
    }

    #[test]
    fn excluded_role_overrides_exact_document_match() {
        let promotion = find_group("promotion").unwrap();
        let validation_doc = promotion.docs[0];
        let eval = doc(validation_doc, serde_json::json!({"role": "eval"}));
        assert!(!promotion.matches(&eval));
    }

    #[test]
    fn thematic_group_matches_cohort() {
        let tables = find_group("tables").unwrap();
        let table_doc = doc("a", serde_json::json!({"cohorts": ["native-clean", "tables"]}));
        assert!(tables.matches(&table_doc));
    }

    #[test]
    fn group_resolution_is_limited_to_pdf_fixtures() {
        let fixtures = tempfile::tempdir().unwrap();
        let metadata = serde_json::json!({"size_tier": "smoke", "role": "tune"});
        write_fixture(fixtures.path(), "pdf_doc", "pdf", metadata.clone());
        write_fixture(fixtures.path(), "text_doc", "txt", metadata);

        let docs = resolve_group_docs(fixtures.path(), find_group("smoke").unwrap()).unwrap();
        assert_eq!(docs, ["pdf_doc"]);
    }

    #[test]
    fn all_format_group_resolves_relative_fixture_paths_across_formats() {
        let fixtures = tempfile::tempdir().unwrap();
        fs::create_dir(fixtures.path().join("pdf")).unwrap();
        fs::create_dir(fixtures.path().join("txt")).unwrap();
        let eval = serde_json::json!({"role": "eval"});
        write_fixture(&fixtures.path().join("pdf"), "shared", "pdf", eval.clone());
        write_fixture(&fixtures.path().join("txt"), "shared", "txt", eval);
        write_fixture(fixtures.path(), "tuned", "txt", serde_json::json!({"role": "tune"}));

        let docs: BTreeSet<String> = resolve_group_docs(fixtures.path(), find_group("holdout").unwrap())
            .unwrap()
            .into_iter()
            .collect();

        let expected = BTreeSet::from([
            Path::new("pdf").join("shared.json").to_string_lossy().into_owned(),
            Path::new("txt").join("shared.json").to_string_lossy().into_owned(),
        ]);
        assert_eq!(docs, expected);
    }

    #[test]
    fn zero_match_group_is_an_error() {
        let fixtures = tempfile::tempdir().unwrap();
        let error = resolve_group_docs(fixtures.path(), find_group("smoke").unwrap()).unwrap_err();
        assert!(matches!(error, crate::Error::Config(_)));
    }

    #[test]
    fn maintained_pdf_corpus_resolves_frozen_fast_gates() {
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        assert_maintained_group_size(&fixtures, "smoke", 10);
        assert_maintained_group_size(&fixtures, "promotion", 26);
        assert_maintained_group_size(&fixtures, "holdout", 98);

        let smoke: BTreeSet<String> = resolve_maintained_group(&fixtures, "smoke").into_iter().collect();
        let promotion: BTreeSet<String> = resolve_maintained_group(&fixtures, "promotion").into_iter().collect();
        let expected: BTreeSet<String> = PROMOTION_VALIDATION_DOCS
            .iter()
            .map(|name| (*name).to_string())
            .collect();

        assert_eq!(
            expected.len(),
            PROMOTION_VALIDATION_DOCS.len(),
            "frozen promotion validation fixture IDs must be unique"
        );
        assert_eq!(
            promotion.difference(&smoke).cloned().collect::<BTreeSet<_>>(),
            expected,
            "promotion-minus-smoke must remain the frozen validation set"
        );
    }

    /// One in `HOLDOUT_BUCKETS` eligible holdout keys is `role=eval` (README "Holdout fixtures").
    const HOLDOUT_BUCKETS: u64 = 5;
    const HOLDOUT_SALT: &str = "holdout-v1:";

    fn holdout_key_is_eval(key: &str) -> bool {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(format!("{HOLDOUT_SALT}{key}").as_bytes());
        let prefix = u64::from_be_bytes(digest[..8].try_into().unwrap());
        prefix < u64::MAX / HOLDOUT_BUCKETS
    }

    fn collect_descriptors(dir: &Path, descriptors: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect_descriptors(&path, descriptors);
            } else if path.extension().is_some_and(|extension| extension == "json") {
                descriptors.push(path);
            }
        }
    }

    #[test]
    fn hand_written_fixtures_follow_the_hashed_holdout_rule() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let gate_docs: BTreeSet<&str> = GROUPS.iter().flat_map(|group| group.docs.iter().copied()).collect();
        let mut descriptors = Vec::new();
        collect_descriptors(&root, &mut descriptors);

        let (mut eligible, mut held_out, mut mismatches) = (0, 0, Vec::new());
        for path in descriptors {
            let descriptor: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            if descriptor.get("file_type").is_none() {
                continue;
            }
            let empty = serde_json::Map::new();
            let metadata = descriptor["metadata"].as_object().unwrap_or(&empty);
            // build_corpus.py writes size_tier and assigns those fixtures' roles itself.
            if metadata.contains_key("size_tier") {
                continue;
            }
            let relative: Vec<String> = path
                .strip_prefix(&root)
                .unwrap()
                .with_extension("")
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect();
            let source = descriptor["ground_truth"]["source"].as_str();
            let is_eligible = descriptor["ground_truth"]["text_file"].is_string()
                && source.is_some_and(|source| source != "pandoc")
                && metadata.get("opt_in").and_then(serde_json::Value::as_bool) != Some(true)
                && !gate_docs.contains(relative.last().unwrap().as_str());
            let key = match metadata.get("family").and_then(serde_json::Value::as_str) {
                Some(family) => format!("family:{family}"),
                None => relative.join("/"),
            };
            let expected_eval = is_eligible && holdout_key_is_eval(&key);
            let actual_eval = metadata.get("role").and_then(serde_json::Value::as_str) == Some("eval");
            eligible += usize::from(is_eligible);
            held_out += usize::from(actual_eval);
            if expected_eval != actual_eval {
                mismatches.push(format!("{} (expected eval: {expected_eval})", relative.join("/")));
            }
        }

        assert!(
            eligible > 0 && held_out > 0,
            "holdout rule examined {eligible} eligible fixtures"
        );
        assert!(
            mismatches.is_empty(),
            "fixtures violating the holdout rule: {mismatches:#?}"
        );
    }

    /// Covers the generated PDF fixtures too: `build_corpus.py` parses these `docs` lists to keep them tune.
    #[test]
    fn no_gate_document_is_held_out() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let gate_docs: BTreeSet<&str> = GROUPS.iter().flat_map(|group| group.docs.iter().copied()).collect();
        let mut descriptors = Vec::new();
        collect_descriptors(&root, &mut descriptors);

        let (mut gated, mut held_out) = (0, Vec::new());
        for path in descriptors {
            let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
            if !gate_docs.contains(stem.as_str()) {
                continue;
            }
            gated += 1;
            let descriptor: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            if descriptor["metadata"]["role"].as_str() == Some("eval") {
                held_out.push(path.strip_prefix(&root).unwrap().display().to_string());
            }
        }

        assert!(gated >= gate_docs.len(), "examined {gated} gate fixtures");
        assert!(held_out.is_empty(), "gate documents marked role=eval: {held_out:#?}");
    }

    #[test]
    fn pdf_regression_group_resolves_exact_public_fixtures() {
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf");
        let group = find_group("pdf-regressions").unwrap();
        let mut resolved = BTreeSet::new();

        for name in PDF_REGRESSION_DOCS {
            let fixture = crate::fixture::Fixture::from_file(fixtures.join(format!("{name}.json")))
                .unwrap_or_else(|error| panic!("failed to load public PDF regression fixture {name}: {error}"));
            let document = doc(name, serde_json::to_value(fixture.metadata).unwrap());
            assert!(group.matches(&document), "PDF regression group must match {name}");
            resolved.insert((*name).to_string());
        }

        let expected = PDF_REGRESSION_DOCS.iter().map(|name| (*name).to_string()).collect();
        assert_eq!(resolved, expected);
    }
}
