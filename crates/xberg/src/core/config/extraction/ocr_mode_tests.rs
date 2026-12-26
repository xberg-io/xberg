//! The `OcrMode` wire shape, its 1.x compatibility and per-file inheritance.

#![allow(deprecated)]

use serde_json::json;

use super::super::ocr::{OcrMode, OcrStrategy};
use super::{ExtractionConfig, FileExtractionConfig};

fn config(value: serde_json::Value) -> Result<ExtractionConfig, serde_json::Error> {
    serde_json::from_value(value)
}

fn file(value: serde_json::Value) -> Result<FileExtractionConfig, serde_json::Error> {
    serde_json::from_value(value)
}

#[test]
fn ocr_mode_round_trips_each_variant_through_json() {
    let cases = [
        (OcrMode::Auto, json!({"mode": "auto"})),
        (
            OcrMode::ScannedPages { min_confidence: 0.7 },
            json!({"mode": "scanned_pages", "min_confidence": 0.7}),
        ),
        (
            OcrMode::ForcePages { pages: vec![1, 3] },
            json!({"mode": "force_pages", "pages": [1, 3]}),
        ),
        (OcrMode::Force, json!({"mode": "force"})),
        (OcrMode::Disabled, json!({"mode": "disabled"})),
    ];
    for (mode, wire) in cases {
        assert_eq!(serde_json::to_value(&mode).unwrap(), wire, "serializing {mode:?}");
        assert_eq!(
            serde_json::from_value::<OcrMode>(wire.clone()).unwrap(),
            mode,
            "reading {wire}"
        );

        let nested = config(json!({"ocr_mode": wire})).unwrap();
        assert_eq!(nested.ocr_mode, mode);
        let rewritten = serde_json::to_value(&nested).unwrap();
        assert_eq!(rewritten["ocr_mode"], serde_json::to_value(&mode).unwrap());
    }
}

#[test]
fn force_pages_are_deduplicated_in_first_seen_order() {
    let mode: OcrMode = serde_json::from_value(json!({"mode": "force_pages", "pages": [3, 1, 3, 1, 2]})).unwrap();
    assert_eq!(mode, OcrMode::ForcePages { pages: vec![3, 1, 2] });
}

#[test]
fn force_pages_rejects_page_zero_and_accepts_an_empty_selection() {
    let zero = config(json!({"ocr_mode": {"mode": "force_pages", "pages": [0, 2]}})).unwrap();
    assert!(zero.validate().is_err());
    let empty = config(json!({"ocr_mode": {"mode": "force_pages", "pages": []}})).unwrap();
    assert!(empty.validate().is_ok());
}

#[test]
fn unit_modes_reject_stray_fields() {
    assert!(serde_json::from_value::<OcrMode>(json!({"mode": "force", "pages": [1]})).is_err());
}

#[test]
fn a_null_ocr_mode_reads_as_the_default() {
    assert_eq!(config(json!({"ocr_mode": null})).unwrap().ocr_mode, OcrMode::Auto);
    assert_eq!(config(json!({})).unwrap().ocr_mode, OcrMode::Auto);
}

#[test]
fn legacy_switches_deserialize_into_the_equivalent_ocr_mode() {
    let scanned = json!({"mode": "scanned_pages", "min_confidence": 0.8});
    let cases = [
        (json!({}), OcrMode::Auto),
        (json!({"force_ocr": false}), OcrMode::Auto),
        (json!({"force_ocr": true}), OcrMode::Force),
        (json!({"disable_ocr": true}), OcrMode::Disabled),
        (json!({"disable_ocr": false}), OcrMode::Auto),
        (json!({"ocr_strategy": {"mode": "auto"}}), OcrMode::Auto),
        (json!({"ocr_strategy": null}), OcrMode::Auto),
        (
            json!({"ocr_strategy": scanned}),
            OcrMode::ScannedPages { min_confidence: 0.8 },
        ),
        (
            json!({"force_ocr_pages": [2, 2, 4]}),
            OcrMode::ForcePages { pages: vec![2, 4] },
        ),
        (
            json!({"force_ocr_pages": []}),
            OcrMode::ForcePages { pages: Vec::new() },
        ),
        (json!({"force_ocr": true, "force_ocr_pages": [1]}), OcrMode::Force),
        (
            json!({"force_ocr_pages": [1], "ocr_strategy": scanned}),
            OcrMode::ForcePages { pages: vec![1] },
        ),
        (json!({"force_ocr": true, "ocr_strategy": scanned}), OcrMode::Force),
        (json!({"disable_ocr": true, "force_ocr_pages": [1]}), OcrMode::Disabled),
        (
            json!({"disable_ocr": true, "ocr_strategy": {"mode": "auto"}}),
            OcrMode::Disabled,
        ),
    ];
    for (legacy, expected) in cases {
        let parsed = config(legacy.clone()).unwrap_or_else(|error| panic!("{legacy}: {error}"));
        assert_eq!(parsed.ocr_mode, expected, "{legacy}");
    }
}

#[test]
fn legacy_toml_switches_are_still_read() {
    let parsed: ExtractionConfig = toml::from_str("force_ocr_pages = [2]\n").unwrap();
    assert_eq!(parsed.ocr_mode, OcrMode::ForcePages { pages: vec![2] });
}

#[test]
fn legacy_disable_with_force_is_rejected_with_a_validation_error() {
    let error = config(json!({"force_ocr": true, "disable_ocr": true}))
        .unwrap_err()
        .to_string();
    assert!(error.contains("force_ocr") && error.contains("disable_ocr"), "{error}");

    let scanned =
        config(json!({"disable_ocr": true, "ocr_strategy": {"mode": "scanned_pages", "min_confidence": 0.5}}))
            .unwrap_err()
            .to_string();
    assert!(scanned.contains("scanned pages"), "{scanned}");

    assert!(config(json!({"force_ocr_pages": [0]})).is_err());
    assert!(file(json!({"force_ocr": true, "disable_ocr": true})).is_err());
}

#[test]
fn ocr_mode_together_with_a_legacy_switch_is_rejected() {
    for legacy in [
        json!({"force_ocr": false}),
        json!({"disable_ocr": false}),
        json!({"force_ocr_pages": [1]}),
        json!({"ocr_strategy": {"mode": "auto"}}),
    ] {
        let mut value = legacy.clone();
        value["ocr_mode"] = json!({"mode": "auto"});
        let name = legacy.as_object().unwrap().keys().next().unwrap().clone();

        let error = config(value.clone()).unwrap_err().to_string();
        assert!(error.contains("ocr_mode") && error.contains(&name), "{error}");
        assert!(
            file(value).is_err(),
            "per-file config must reject {name} next to ocr_mode"
        );
    }
}

#[test]
fn unknown_keys_are_still_rejected() {
    assert!(config(json!({"ocr_mode": {"mode": "auto"}, "no_such_key": 1})).is_err());
    assert!(file(json!({"no_such_key": 1})).is_err());
}

#[test]
fn serialized_config_writes_ocr_mode_and_no_legacy_switch() {
    let written = serde_json::to_value(config(json!({"force_ocr": true})).unwrap()).unwrap();
    assert_eq!(written["ocr_mode"], json!({"mode": "force"}));
    for key in ["force_ocr", "disable_ocr", "ocr_strategy", "force_ocr_pages"] {
        assert!(written.get(key).is_none(), "{key} must not be written");
    }

    let written = serde_json::to_value(FileExtractionConfig {
        ocr_mode: Some(OcrMode::Disabled),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(written["ocr_mode"], json!({"mode": "disabled"}));
    assert!(written.get("force_ocr").is_none());
}

#[test]
fn a_legacy_per_file_config_survives_a_serialization_round_trip() {
    let parsed = file(json!({"force_ocr": true})).unwrap();
    let again: FileExtractionConfig = serde_json::from_value(serde_json::to_value(&parsed).unwrap()).unwrap();
    let base = ExtractionConfig::default();
    assert_eq!(base.with_file_overrides(&again).ocr_mode, OcrMode::Force);
}

#[test]
fn per_file_none_inherits_the_batch_ocr_mode() {
    for batch in [
        OcrMode::Auto,
        OcrMode::Force,
        OcrMode::Disabled,
        OcrMode::ScannedPages { min_confidence: 0.6 },
        OcrMode::ForcePages { pages: vec![2] },
    ] {
        let base = ExtractionConfig {
            ocr_mode: batch.clone(),
            ..Default::default()
        };
        let resolved = base.with_file_overrides(&FileExtractionConfig::default());
        assert_eq!(resolved.ocr_mode, batch);
    }
}

#[test]
fn per_file_absent_or_null_ocr_mode_inherits_batch_min_confidence() {
    let batch = OcrMode::ScannedPages { min_confidence: 0.65 };
    let base = ExtractionConfig {
        ocr_mode: batch.clone(),
        ..Default::default()
    };
    for overrides in [
        json!({}),
        json!({"ocr_mode": null}),
        json!({"output_format": "plain"}),
        json!({"ocr": {"language": ["deu"]}}),
    ] {
        let parsed = file(overrides.clone()).unwrap_or_else(|error| panic!("{overrides}: {error}"));
        assert_eq!(
            base.with_file_overrides(&parsed).ocr_mode,
            batch,
            "{overrides} must inherit the batch min_confidence"
        );
    }
}

#[test]
fn a_json_override_touching_another_field_keeps_batch_scanned_min_confidence() {
    let base = config(json!({"ocr_mode": {"mode": "scanned_pages", "min_confidence": 0.85}})).unwrap();
    let merged = crate::core::config::merge::merge_config_json(
        &base,
        r#"{"use_cache": false, "ocr_near_empty_fallback": true}"#,
    )
    .unwrap();
    assert!(!merged.use_cache);
    assert_eq!(merged.ocr_mode, OcrMode::ScannedPages { min_confidence: 0.85 });
}

#[test]
fn per_file_some_replaces_the_batch_ocr_mode() {
    let base = ExtractionConfig {
        ocr_mode: OcrMode::ScannedPages { min_confidence: 0.6 },
        ..Default::default()
    };
    let overrides = FileExtractionConfig {
        ocr_mode: Some(OcrMode::ForcePages { pages: vec![5] }),
        ..Default::default()
    };
    assert_eq!(
        base.with_file_overrides(&overrides).ocr_mode,
        OcrMode::ForcePages { pages: vec![5] }
    );
}

#[test]
fn legacy_per_file_force_ocr_overlays_a_batch_scanned_pages_mode() {
    let base = ExtractionConfig {
        ocr_mode: OcrMode::ScannedPages { min_confidence: 0.6 },
        ..Default::default()
    };
    let forced = file(json!({"force_ocr": true})).unwrap();
    assert_eq!(base.with_file_overrides(&forced).ocr_mode, OcrMode::Force);

    let not_forced = file(json!({"force_ocr": false})).unwrap();
    assert_eq!(
        base.with_file_overrides(&not_forced).ocr_mode,
        OcrMode::ScannedPages { min_confidence: 0.6 },
        "a per-file switch overrides only itself"
    );

    let pages = file(json!({"force_ocr_pages": [3]})).unwrap();
    assert_eq!(
        base.with_file_overrides(&pages).ocr_mode,
        OcrMode::ForcePages { pages: vec![3] }
    );

    let disabled = file(json!({"disable_ocr": true})).unwrap();
    assert_eq!(base.with_file_overrides(&disabled).ocr_mode, OcrMode::Disabled);

    let batch_disabled = ExtractionConfig {
        ocr_mode: OcrMode::Disabled,
        ..Default::default()
    };
    let conflicted = batch_disabled.with_file_overrides(&forced);
    assert_eq!(conflicted.ocr_mode, OcrMode::Disabled);
    assert!(
        conflicted.requests_forced_ocr(),
        "the contradiction must survive the overlay"
    );
    let reenabled = file(json!({"disable_ocr": false})).unwrap();
    assert_eq!(batch_disabled.with_file_overrides(&reenabled).ocr_mode, OcrMode::Auto);

    let batch_forced = ExtractionConfig {
        ocr_mode: OcrMode::Force,
        ..Default::default()
    };
    let scanned = file(json!({"ocr_strategy": {"mode": "scanned_pages", "min_confidence": 0.9}})).unwrap();
    assert_eq!(
        batch_forced.with_file_overrides(&scanned).ocr_mode,
        OcrMode::Force,
        "force still outranks a scanned-pages strategy, as in 1.x"
    );
}

#[test]
fn from_switches_matches_the_1x_precedence() {
    let scanned = || OcrStrategy::ScannedPages { min_confidence: 0.7 };
    let mode =
        |force, pages: Option<Vec<u32>>, disable, strategy| OcrMode::from_switches(force, pages, disable, strategy);

    assert_eq!(mode(false, None, false, OcrStrategy::Auto).unwrap(), OcrMode::Auto);
    assert_eq!(
        mode(false, None, false, scanned()).unwrap(),
        OcrMode::ScannedPages { min_confidence: 0.7 }
    );
    assert_eq!(
        mode(false, Some(vec![2, 1, 2]), false, scanned()).unwrap(),
        OcrMode::ForcePages { pages: vec![2, 1] },
        "pages outrank the strategy"
    );
    assert_eq!(mode(true, Some(vec![1]), false, scanned()).unwrap(), OcrMode::Force);
    assert_eq!(
        mode(false, Some(vec![1]), true, OcrStrategy::Auto).unwrap(),
        OcrMode::Disabled
    );
    assert_eq!(
        mode(false, Some(Vec::new()), false, scanned()).unwrap(),
        OcrMode::ForcePages { pages: Vec::new() }
    );

    assert!(mode(true, None, true, OcrStrategy::Auto).is_err());
    assert!(mode(false, None, true, scanned()).is_err());
    assert!(mode(false, Some(vec![0]), false, OcrStrategy::Auto).is_err());
}

#[test]
fn accessors_describe_each_mode() {
    assert!(OcrMode::Force.forces_all());
    assert!(!OcrMode::Auto.forces_all());
    assert!(OcrMode::Disabled.is_disabled());
    assert_eq!(OcrMode::ForcePages { pages: vec![2] }.forced_pages(), Some(&[2u32][..]));
    assert_eq!(OcrMode::Force.forced_pages(), None);
    assert_eq!(
        OcrMode::ScannedPages { min_confidence: 0.4 }.scanned_min_confidence(),
        Some(0.4)
    );
    assert_eq!(OcrMode::Auto.scanned_min_confidence(), None);
    assert!(OcrMode::ScannedPages { min_confidence: 0.4 }.selects_scanned_pages());
}

#[test]
fn ocr_enabled_false_still_conflicts_with_a_forcing_mode() {
    let parsed = config(json!({"ocr_mode": {"mode": "force"}, "ocr": {"enabled": false}})).unwrap();
    assert!(parsed.effective_disable_ocr());
    assert!(parsed.ocr_mode.forces_all());
}

fn scanned(min_confidence: f64) -> OcrStrategy {
    OcrStrategy::ScannedPages { min_confidence }
}

#[test]
fn shadowed_switches_survive_parsing_and_a_round_trip() {
    let parsed = config(json!({
        "force_ocr": true,
        "force_ocr_pages": [2],
        "ocr_strategy": {"mode": "scanned_pages", "min_confidence": 0.9},
    }))
    .unwrap();
    let again = config(serde_json::to_value(&parsed).unwrap()).unwrap();

    for (name, value) in [("parsed", &parsed), ("round trip", &again)] {
        assert_eq!(value.ocr_mode, OcrMode::Force, "{name}");
        assert_eq!(value.requested_ocr_pages(), Some(vec![2]), "{name}");
        assert_eq!(value.requested_ocr_strategy(), scanned(0.9), "{name}");
    }
}

#[test]
fn assigning_ocr_mode_drops_the_switches_it_no_longer_matches() {
    let mut parsed = config(json!({"force_ocr": true, "force_ocr_pages": [2]})).unwrap();
    parsed.ocr_mode = OcrMode::Auto;
    assert_eq!(parsed.requested_ocr_pages(), None);
    assert!(!parsed.requests_forced_ocr());
}

#[test]
fn a_shadowed_scan_threshold_is_still_validated() {
    let parsed = config(json!({
        "force_ocr": true,
        "ocr_strategy": {"mode": "scanned_pages", "min_confidence": 1.5},
    }))
    .unwrap();
    assert!(parsed.validate().is_err());
}

#[test]
fn an_empty_page_list_keeps_an_empty_selection() {
    let parsed = config(json!({"force_ocr_pages": []})).unwrap();
    assert_eq!(parsed.requested_ocr_pages(), Some(Vec::new()));
    assert!(!parsed.requests_ocr_pages());
}

#[test]
fn requests_forced_ocr_covers_non_empty_page_selections() {
    let explicit = config(json!({"ocr_mode": {"mode": "force_pages", "pages": [2]}})).unwrap();
    assert!(explicit.requests_forced_ocr());
    let legacy = config(json!({"force_ocr_pages": [2]})).unwrap();
    assert!(legacy.requests_forced_ocr());
    let empty = config(json!({"force_ocr_pages": []})).unwrap();
    assert!(!empty.requests_forced_ocr());
    assert!(!config(json!({})).unwrap().requests_forced_ocr());
}

#[test]
fn a_json_override_layers_one_switch_at_a_time() {
    let base = config(json!({"force_ocr": true, "force_ocr_pages": [2]})).unwrap();
    let merged = crate::core::config::merge::merge_config_json(&base, r#"{"force_ocr": false}"#).unwrap();
    assert_eq!(merged.ocr_mode, OcrMode::ForcePages { pages: vec![2] });

    let cleared = crate::core::config::merge::merge_config_json(&merged, r#"{"force_ocr_pages": null}"#).unwrap();
    assert_eq!(cleared.ocr_mode, OcrMode::Auto);
}

#[test]
fn an_ocr_mode_override_replaces_every_switch() {
    let base = config(json!({"force_ocr": true, "force_ocr_pages": [2]})).unwrap();
    let merged = crate::core::config::merge::merge_config_json(&base, r#"{"ocr_mode": {"mode": "force"}}"#).unwrap();
    assert_eq!(merged.requested_ocr_pages(), None);
}

#[test]
fn a_json_override_naming_ocr_mode_and_a_switch_is_rejected() {
    let base = ExtractionConfig::default();
    let error =
        crate::core::config::merge::merge_config_json(&base, r#"{"ocr_mode": {"mode": "auto"}, "force_ocr": true}"#)
            .unwrap_err()
            .to_string();
    assert!(error.contains("cannot be combined"), "{error}");
}

/// Layered 1.x inputs that contradict each other, with the message extraction must fail with.
fn layered_conflicts() -> Vec<(&'static str, ExtractionConfig, &'static str)> {
    let merge = |base: serde_json::Value, overrides: &str| {
        crate::core::config::merge::merge_config_json(&config(base).unwrap(), overrides).unwrap()
    };
    let scan = json!({"ocr_strategy": {"mode": "scanned_pages", "min_confidence": 0.5}});
    let per_file = |base: serde_json::Value, overrides: serde_json::Value| {
        config(base).unwrap().with_file_overrides(&file(overrides).unwrap())
    };
    vec![
        (
            "disabled file, forcing override",
            merge(json!({"disable_ocr": true}), r#"{"force_ocr": true}"#),
            "forces OCR",
        ),
        (
            "forcing file, disabling override",
            merge(json!({"force_ocr": true}), r#"{"disable_ocr": true}"#),
            "forces OCR",
        ),
        (
            "scanned file, disabling override",
            merge(scan.clone(), r#"{"disable_ocr": true}"#),
            "scanned pages",
        ),
        (
            "disabled batch, scanned per file",
            per_file(json!({"disable_ocr": true}), scan),
            "scanned pages",
        ),
        (
            "forced batch, disabled per file",
            per_file(json!({"force_ocr": true}), json!({"disable_ocr": true})),
            "forces OCR",
        ),
    ]
}

#[tokio::test]
async fn layered_conflicts_are_rejected_by_byte_and_file_extraction() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("note.txt");
    std::fs::write(&path, "text").unwrap();

    for (name, config, message) in layered_conflicts() {
        let from_bytes = crate::core::extractor::extract_bytes(b"text", "text/plain", &config)
            .await
            .expect_err(name)
            .to_string();
        assert!(from_bytes.contains(message), "{name}: {from_bytes}");

        let from_file = crate::core::extractor::extract_file(&path, None, &config)
            .await
            .expect_err(name)
            .to_string();
        assert!(from_file.contains(message), "{name}: {from_file}");
    }
}

#[test]
fn a_config_with_shadowed_switches_writes_them_as_ocr_switches_beside_ocr_mode() {
    let parsed = config(json!({"force_ocr": true, "force_ocr_pages": [2]})).unwrap();
    let written = serde_json::to_value(&parsed).unwrap();
    assert_eq!(written["ocr_mode"], json!({"mode": "force"}));
    assert_eq!(written["ocr_switches"]["force_ocr_pages"], json!([2]));
    for key in ["force_ocr", "disable_ocr", "ocr_strategy", "force_ocr_pages"] {
        assert!(written.get(key).is_none(), "{key} must not be written at the top level");
    }
}

#[test]
fn ocr_switches_that_do_not_select_the_written_ocr_mode_are_rejected() {
    let error = config(json!({
        "ocr_mode": {"mode": "auto"},
        "ocr_switches": {"force_ocr": true},
    }))
    .unwrap_err()
    .to_string();
    assert!(error.contains("ocr_switches"), "{error}");
    assert!(config(json!({"ocr_switches": {"force_ocr": true}})).is_err());
    assert!(
        config(json!({
            "ocr_mode": {"mode": "force"},
            "ocr_switches": {"force_ocr": true, "force_ocr_pages": [2]},
        }))
        .is_ok()
    );
}

#[test]
fn contradictory_switches_in_one_config_are_a_parse_error() {
    assert!(config(json!({"disable_ocr": true, "force_ocr": true})).is_err());
    assert!(file(json!({"disable_ocr": true, "force_ocr": true})).is_err());
}

#[test]
fn layering_a_switch_over_a_page_list_written_as_ocr_mode_keeps_the_pages() {
    let base = config(json!({"ocr_mode": {"mode": "force_pages", "pages": [2]}})).unwrap();
    let merged = crate::core::config::merge::merge_config_json(&base, r#"{"force_ocr": true}"#).unwrap();
    assert_eq!(merged.ocr_mode, OcrMode::Force);
    assert_eq!(merged.requested_ocr_pages(), Some(vec![2]));
}

#[test]
fn a_per_file_ocr_mode_clears_the_batch_switches_it_shadows() {
    let mut batch = ExtractionConfig::default();
    batch.set_ocr_switches(super::OcrSwitches {
        force_ocr: true,
        ocr_strategy: scanned(0.9),
        ..Default::default()
    });
    let resolved = batch.with_file_overrides(&FileExtractionConfig {
        ocr_mode: Some(OcrMode::Force),
        ..Default::default()
    });
    assert_eq!(resolved.ocr_mode, OcrMode::Force);
    assert_eq!(resolved.requested_ocr_strategy(), OcrStrategy::Auto);
}
