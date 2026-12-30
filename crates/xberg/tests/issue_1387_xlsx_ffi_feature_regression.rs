//! Regression test for GitHub #1387, generalized after the same defect recurred.
//!
//! On 1.0.9-1.0.14, `crates/xberg-ffi/Cargo.toml` dropped the baked `"full"` feature from
//! the `xberg` dependency (commit cf7fa0533d, "stop forcing heic/candle into no-heic
//! consumers") and replaced it with an explicit, hand-maintained feature list for the
//! `not(android/ios/windows)` target — the block that builds the native
//! libraries shipped for linux-x64, linux-aarch64, and macos-arm64 (osx-arm64) across every
//! `xberg-ffi` consumer (C, C#, Go, Java). That list omitted `"excel"`, so the sole extractor
//! for xlsx/xlsm/xlsb/xltx/ods (`crates/xberg/src/extractors/excel.rs`, gated by
//! `#[cfg(feature = "excel")]`, see `crates/xberg/Cargo.toml:55`) was compiled out of those
//! native libraries while the static format catalogue in `crates/xberg/src/core/mime.rs`
//! kept advertising xlsx/xlsm/xlsb/xltx/ods unconditionally — producing
//! `UnsupportedFormatException` for a format `ListSupportedFormats()` still reports as
//! supported.
//!
//! The original fix for that incident hardcoded a single check for `"excel"`, which made the
//! guard structurally blind to any other omission from the same hand-maintained list. The
//! defect recurred: eleven more features present in core's `full` feature (`analysis`,
//! `candle-vlm-ocr`, `formats`, `heic`, `redaction-ml`, `redaction-rehydrate`, `services`,
//! `static-embeddings`, `summarization`, `summarization-llm`, `translation`) were missing from
//! the same desktop-target list, silently dropping capabilities such as summarization from
//! every C-FFI-based binding (Java, Go, C#, Swift, Zig, C). This file now asserts the general
//! invariant instead of one hardcoded feature name: every leaf or dependency-bearing
//! feature reachable through core's `full` must also be enabled by the desktop-target
//! `xberg` dependency, except for the documented exclusions below. The original
//! excel-specific assertions also document the original incident.
//!
//! `crates/xberg/Cargo.toml` already carries a near-identical historical fix for
//! `windows-target` (see the comment above its own `"excel"` entry, referencing "the 1.0.4
//! Windows XLSX bug") — this test locks in the analogous fix for the desktop/server target
//! and prevents a future edit of the hand-maintained feature list from silently dropping a
//! `full` feature again.
//!
//! Both manifests are parsed with the real `toml` crate (already a non-optional dependency of
//! this crate, see `crates/xberg/Cargo.toml`) rather than hand-rolled string scraping. This
//! matters for two independent reasons found while writing this test:
//!
//! - An earlier version of the excel-only test assumed the `default = [...]` feature array was
//!   always formatted one entry per line, and silently produced a single bogus entry (the whole
//!   array, as one string with embedded quotes) once `alef`'s regen reformatted it onto a single
//!   line — turning the safeguard into a false positive that no longer proved anything.
//! - Core's `full = [...]` array has `#` comments between some of its entries, and at least one
//!   of those comments itself contains a quoted string that looks like a feature name (the
//!   `candle-vlm-ocr` entry's comment discusses the `ocr.backend = "candle-glm-ocr"` config
//!   value). A naive regex over the raw array text would pick that quoted word up as if it were
//!   a feature, corrupting the extracted set. A real TOML parse ignores comments entirely and
//!   returns exactly the feature strings.
#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test binaries print by design

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use toml::Table;

/// Locates the `crates/xberg-ffi/Cargo.toml` manifest relative to this crate.
fn ffi_manifest_source() -> String {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ffi_manifest = manifest_dir
        .parent()
        .expect("crates/xberg has a parent crates/ directory")
        .join("xberg-ffi")
        .join("Cargo.toml");
    fs::read_to_string(&ffi_manifest)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", ffi_manifest.display()))
}

/// Locates this crate's own `crates/xberg/Cargo.toml` manifest, the source of truth for the
/// `full` feature.
fn core_manifest_source() -> String {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let core_manifest = manifest_dir.join("Cargo.toml");
    fs::read_to_string(&core_manifest)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", core_manifest.display()))
}

/// Parses `source` as a TOML document, panicking with the parse error on malformed input.
fn parse_manifest(source: &str) -> Table {
    source
        .parse::<Table>()
        .unwrap_or_else(|error| panic!("failed to parse manifest as TOML: {error}"))
}

/// Reads the string array at `path` (a sequence of table keys) from `manifest`, panicking
/// with a precise description of what was expected if any segment is missing or not the
/// expected shape.
fn string_array_at(manifest: &Table, path: &[&str]) -> Vec<String> {
    let mut current = manifest
        .get(path[0])
        .unwrap_or_else(|| panic!("expected top-level key `{}` in manifest", path[0]));
    for (depth, key) in path.iter().enumerate().skip(1) {
        current = current.get(key).unwrap_or_else(|| {
            let traversed = path[..depth].join(".");
            panic!("expected key `{key}` under `{traversed}` in manifest")
        });
    }
    current
        .as_array()
        .unwrap_or_else(|| panic!("expected `{}` to be a TOML array, got {current:?}", path.join(".")))
        .iter()
        .map(|entry| {
            entry
                .as_str()
                .unwrap_or_else(|| panic!("expected `{}` entries to be strings, got {entry:?}", path.join(".")))
                .to_owned()
        })
        .collect()
}

/// The exact `cfg(...)` target key (without surrounding brackets/quotes) used for the
/// default native build target: linux-x64, linux-aarch64, and macos-arm64.
const DEFAULT_NATIVE_TARGET_CFG: &str =
    r#"cfg(not(any(target_os = "android", target_os = "ios", target_os = "windows")))"#;

/// Exclude these branches from the required feature set and forbid their activation in
/// desktop FFI. Other features shared with `full`, including `api` and `mcp`, remain allowed.
const DESKTOP_FEATURE_EXCLUSIONS: &[(&str, &str)] = &[
    (
        "candle-vlm-ocr",
        "native FFI artifacts omit Candle model backends to stay lean and portable",
    ),
    (
        "candle-ocr",
        "Candle backends share this runtime, which stays opt-in on the FFI crate",
    ),
    (
        "services",
        "the aggregate activates the telemetry exporter along with the API and MCP surfaces",
    ),
    (
        "otel",
        "library users control telemetry export and the tracing subscriber",
    ),
];

fn core_features() -> Table {
    parse_manifest(&core_manifest_source())
        .remove("features")
        .and_then(|value| value.as_table().cloned())
        .expect("core manifest must have a features table")
}

/// Expand local Cargo feature references. Dependency activations such as `dep:rusqlite`
/// and `crate?/feature` are not feature names in this package.
fn feature_closure(features: &Table, mut pending: Vec<String>, excluded: &[(&str, &str)]) -> BTreeSet<String> {
    let mut enabled = BTreeSet::new();
    while let Some(feature) = pending.pop() {
        if features.contains_key(&feature)
            && !excluded.iter().any(|&(name, _)| name == feature)
            && enabled.insert(feature.clone())
        {
            pending.extend(string_array_at(features, &[&feature]));
        }
    }
    enabled
}

fn missing_desktop_features(core: &Table, desktop: Vec<String>) -> BTreeSet<String> {
    let required = feature_closure(core, vec!["full".to_owned()], DESKTOP_FEATURE_EXCLUSIONS);
    let enabled = feature_closure(core, desktop, &[]);
    required
        .difference(&enabled)
        .filter(|feature| {
            let members = string_array_at(core, &[feature]);
            // A pure aggregate is covered when its members are enabled individually.
            members.is_empty() || members.iter().any(|member| !core.contains_key(member))
        })
        .cloned()
        .collect()
}

/// Reads the desktop-target (linux-x64/linux-arm64/macos-arm64) `xberg` dependency's
/// `features` array from `crates/xberg-ffi/Cargo.toml`.
fn ffi_default_target_features() -> Vec<String> {
    let source = ffi_manifest_source();
    let manifest = parse_manifest(&source);
    string_array_at(
        &manifest,
        &["target", DEFAULT_NATIVE_TARGET_CFG, "dependencies", "xberg", "features"],
    )
}

#[test]
fn ffi_default_target_dependency_requests_every_full_feature_or_has_a_written_exclusion() {
    let missing = missing_desktop_features(&core_features(), ffi_default_target_features());

    assert!(
        missing.is_empty(),
        "desktop xberg-ffi is missing core features reachable from `full`: {missing:?}. \
         Fix the desktop feature lists in alef.toml and regenerate the bindings."
    );
}

#[test]
fn omitting_sqlite_is_detected_by_desktop_feature_parity() {
    let without_sqlite = ffi_default_target_features()
        .into_iter()
        .filter(|feature| feature != "sqlite")
        .collect();

    assert_eq!(
        missing_desktop_features(&core_features(), without_sqlite),
        BTreeSet::from(["sqlite".to_owned()])
    );
}

#[test]
fn deliberate_full_feature_exclusions_are_not_stale() {
    let core = core_features();
    let full = feature_closure(&core, vec!["full".to_owned()], &[]);
    let desktop = feature_closure(&core, ffi_default_target_features(), &[]);

    for &(feature, reason) in DESKTOP_FEATURE_EXCLUSIONS {
        assert!(!reason.is_empty(), "the exclusion for `{feature}` must have a reason");
        assert!(full.contains(feature), "`{feature}` is no longer reachable from `full`");
        assert!(
            !desktop.contains(feature),
            "desktop xberg-ffi enables excluded `{feature}`"
        );
    }
}

#[test]
fn ffi_full_no_candle_stays_opt_in() {
    let manifest = parse_manifest(&ffi_manifest_source());
    assert_eq!(
        string_array_at(&manifest, &["features", "full-no-candle"]),
        ["xberg/full-no-candle"]
    );
    let default = string_array_at(&manifest, &["features", "default"]);
    let features = manifest["features"].as_table().expect("FFI feature table");
    let enabled = feature_closure(features, default, &[]);
    assert!(!enabled.contains("full-no-candle"));
}

/// The default target — used for linux-x64/linux-arm64/macos-arm64 native builds (Go, C,
/// Java, and C# runtime packs) — must carry `"excel"`, or xlsx/xlsm/xlsb/xltx/ods extraction
/// silently regresses to `UnsupportedFormat` on those platforms while `list_supported_formats`
/// keeps advertising the formats (GH#1387).
#[test]
fn ffi_default_target_dependency_must_enable_excel_feature() {
    let features = ffi_default_target_features();

    assert!(
        features.iter().any(|feature| feature == "excel"),
        "the default (linux-x64/linux-arm64/macos-arm64) xberg-ffi target dependency must \
         request the \"excel\" feature so xlsx/xlsm/xlsb/xltx/ods extraction is compiled into \
         the shipped native library (GH#1387); got features = {features:?}"
    );
}

/// `xberg-ffi` must expose its own `excel` feature (mapping to `xberg/excel`) so binding
/// authors and CI can request it explicitly, and must enable it in its `default` feature set
/// so a plain `cargo build --release -p xberg-ffi` restores spreadsheet extraction.
#[test]
fn ffi_crate_declares_and_defaults_to_excel_feature() {
    let source = ffi_manifest_source();
    let manifest = parse_manifest(&source);

    let excel_feature = string_array_at(&manifest, &["features", "excel"]);
    assert_eq!(
        excel_feature,
        vec!["xberg/excel".to_owned()],
        "xberg-ffi must declare `excel = [\"xberg/excel\"]` in its [features] table; got {excel_feature:?}"
    );

    let default_features = string_array_at(&manifest, &["features", "default"]);
    assert!(
        default_features.iter().any(|feature| feature == "excel"),
        "xberg-ffi's default feature set must include \"excel\"; got {default_features:?}"
    );
}
