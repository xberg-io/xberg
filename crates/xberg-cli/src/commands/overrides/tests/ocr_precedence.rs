#[cfg(feature = "ocr-surface")]
use super::super::*;
#[cfg(feature = "ocr-surface")]
use super::default_overrides;
#[cfg(feature = "ocr-surface")]
use xberg::{ExtractionConfig, OcrMode};

#[cfg(feature = "ocr-surface")]
#[test]
fn should_enable_ocr_when_cli_true_overrides_loaded_disable() {
    let mut config = ExtractionConfig {
        ocr_mode: OcrMode::Disabled,
        ..ExtractionConfig::default()
    };
    let overrides = ExtractionOverrides {
        ocr: Some(true),
        ..default_overrides()
    };

    overrides.apply(&mut config);

    assert!(
        !config.ocr_mode.is_disabled(),
        "explicit --ocr true should override a loaded disabled OCR mode"
    );
    assert!(config.ocr.expect("--ocr true should configure OCR").enabled);
}

#[cfg(feature = "ocr-surface")]
#[test]
fn should_preserve_loaded_disable_ocr_when_ocr_flag_is_absent() {
    let mut config = ExtractionConfig {
        ocr_mode: OcrMode::Disabled,
        ..ExtractionConfig::default()
    };

    default_overrides().apply(&mut config);

    assert!(
        config.ocr_mode.is_disabled(),
        "an absent OCR flag should preserve loaded config"
    );
}

#[cfg(feature = "ocr-surface")]
#[test]
fn should_clear_loaded_ocr_routing_when_cli_false_hard_disables_ocr() {
    let mut config = ExtractionConfig {
        ocr_mode: OcrMode::ForcePages { pages: vec![2, 4] },
        ..ExtractionConfig::default()
    };
    let overrides = ExtractionOverrides {
        ocr: Some(false),
        ..default_overrides()
    };

    overrides.apply(&mut config);

    assert_eq!(
        config.ocr_mode,
        OcrMode::Disabled,
        "--ocr false should replace the loaded forced page selection"
    );
}

#[cfg(feature = "ocr-surface")]
#[test]
fn should_reject_ocr_false_with_force_ocr_true() {
    let overrides = ExtractionOverrides {
        ocr: Some(false),
        force_ocr: Some(true),
        ..default_overrides()
    };

    assert_eq!(
        overrides
            .validate()
            .expect_err("disabling and forcing OCR should conflict")
            .to_string(),
        "--ocr false cannot be combined with --force-ocr true"
    );
}

#[cfg(feature = "ocr-surface")]
#[test]
fn should_reject_ocr_false_with_scanned_pages() {
    let overrides = ExtractionOverrides {
        ocr: Some(false),
        ocr_scanned_pages: true,
        ..default_overrides()
    };

    assert_eq!(
        overrides
            .validate()
            .expect_err("disabling OCR and selecting scanned pages should conflict")
            .to_string(),
        "--ocr false cannot be combined with --ocr-scanned-pages"
    );
}

#[cfg(feature = "ocr-surface")]
#[test]
fn should_reject_contradictory_ocr_and_disable_ocr_values() {
    for (ocr, disable_ocr) in [(true, true), (false, false)] {
        let overrides = ExtractionOverrides {
            ocr: Some(ocr),
            disable_ocr: Some(disable_ocr),
            ..default_overrides()
        };

        assert_eq!(
            overrides
                .validate()
                .expect_err("contradictory OCR flags should be rejected")
                .to_string(),
            "--ocr and --disable-ocr specify contradictory values"
        );
    }
}

#[cfg(feature = "ocr-surface")]
#[test]
fn test_validate_invalid_ocr_backend() {
    let overrides = ExtractionOverrides {
        ocr_backend: Some("invalid-backend".to_string()),
        ..default_overrides()
    };
    let err = overrides.validate().unwrap_err();
    assert!(err.to_string().contains("Invalid OCR backend"));
}

#[cfg(feature = "ocr-surface")]
#[test]
fn test_validate_valid_ocr_backends() {
    for backend in &["tesseract", "paddle-ocr", "sceptre"] {
        let overrides = ExtractionOverrides {
            ocr_backend: Some(backend.to_string()),
            ..default_overrides()
        };
        assert!(overrides.validate().is_ok(), "Expected backend '{backend}' to be valid");
    }
}

/// A config as a 1.x config file loads it.
#[cfg(feature = "ocr-surface")]
fn loaded(file: &str) -> ExtractionConfig {
    serde_json::from_str(file).expect("1.x config")
}

/// The mode and the switches in effect after the flags apply over `file`.
#[cfg(feature = "ocr-surface")]
fn applied(file: &str, overrides: ExtractionOverrides) -> (OcrMode, bool, bool) {
    let mut config = loaded(file);
    overrides.apply(&mut config);
    let switches = config.ocr_switches();
    (config.ocr_mode.clone(), switches.force_ocr, switches.disable_ocr)
}

#[cfg(feature = "ocr-surface")]
#[allow(deprecated)]
#[test]
fn should_keep_a_contradiction_between_the_config_file_and_a_flag() {
    let force = || ExtractionOverrides {
        force_ocr: Some(true),
        ..default_overrides()
    };
    let disable = || ExtractionOverrides {
        disable_ocr: Some(true),
        ..default_overrides()
    };
    let conflicted = (OcrMode::Disabled, true, true);

    assert_eq!(applied(r#"{"disable_ocr": true}"#, force()), conflicted);
    assert_eq!(applied(r#"{"force_ocr": true}"#, disable()), conflicted);

    let mut config = loaded(r#"{"disable_ocr": true}"#);
    ExtractionOverrides {
        ocr_scanned_pages: true,
        ..default_overrides()
    }
    .apply(&mut config);
    assert!(config.ocr_mode.is_disabled());
    assert!(matches!(
        config.ocr_switches().ocr_strategy,
        xberg::OcrStrategy::ScannedPages { .. }
    ));
}

#[cfg(feature = "ocr-surface")]
#[test]
fn should_lift_only_the_switch_a_false_flag_names() {
    let not_forced = ExtractionOverrides {
        force_ocr: Some(false),
        ..default_overrides()
    };
    assert_eq!(
        applied(r#"{"force_ocr": true, "force_ocr_pages": [2]}"#, not_forced).0,
        OcrMode::ForcePages { pages: vec![2] }
    );

    let not_disabled = ExtractionOverrides {
        disable_ocr: Some(false),
        ..default_overrides()
    };
    assert_eq!(
        applied(r#"{"disable_ocr": true, "force_ocr_pages": [2]}"#, not_disabled).0,
        OcrMode::ForcePages { pages: vec![2] }
    );
}
