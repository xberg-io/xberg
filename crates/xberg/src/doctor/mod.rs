//! Environment diagnostics: probe configured backends and report what will
//! actually execute on this host.
//!
//! `doctor` answers "is it my document or my environment?" before the first
//! document is processed. Each configured backend gets a `probe()` pass /
//! warn / fail / skip verdict with a one-line reason; config-level misconfigurations
//! and cache hygiene are reported alongside. Nothing is downloaded and no
//! billable API call is made.

mod cache;
mod config_lint;
mod credentials;
#[cfg(all(layout_detection, not(target_arch = "wasm32")))]
mod layout;
#[cfg(not(all(layout_detection, not(target_arch = "wasm32"))))]
mod layout_unavailable;
mod models;
mod ocr;
mod runtime;
#[cfg(feature = "api-types")]
mod server_auth;
mod writable;

pub use cache::{CleanOutcome, clean_obsolete};
#[cfg(any(
    sceptre_ocr,
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    feature = "ocr-candle-glm",
    feature = "ocr-candle-deepseek"
))]
pub(crate) use models::ocr_backend_check;

use crate::core::config::ExtractionConfig;
use serde::{Deserialize, Serialize};

/// Outcome of a single doctor check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProbeStatus {
    /// The backend or setting will work as configured.
    Pass,
    /// The check ran and found something actionable, but nothing is broken
    /// (e.g. stray cache files, stale model revisions). Never fails the report.
    Warn,
    /// The configured setup will not work (or will silently degrade) on this host.
    Fail,
    /// The check cannot run locally (e.g. model not cached, feature not compiled in);
    /// first real use decides, possibly after a download.
    Skip,
}

/// A single doctor verdict: what was checked, the outcome, and why.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorCheck {
    /// Check identifier, e.g. `ocr.tesseract` or `layout.rtdetr`.
    pub name: String,
    /// Pass / warn / fail / skip verdict.
    pub status: ProbeStatus,
    /// One-line reason or detail (e.g. missing language, resolved path, error).
    pub message: String,
}

impl DoctorCheck {
    /// A [`ProbeStatus::Pass`] verdict: the checked backend or setting will
    /// work as configured on this host.
    pub fn pass(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: ProbeStatus::Pass,
            message: message.into(),
        }
    }

    /// A [`ProbeStatus::Warn`] verdict: the check ran and found something
    /// actionable, but nothing is broken. Never fails the report.
    pub fn warn(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: ProbeStatus::Warn,
            message: message.into(),
        }
    }

    /// A [`ProbeStatus::Fail`] verdict: the configured setup will not work (or
    /// will silently degrade) on this host.
    pub fn fail(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: ProbeStatus::Fail,
            message: message.into(),
        }
    }

    /// A [`ProbeStatus::Skip`] verdict: the check cannot run locally; first
    /// real use decides, possibly after a download.
    pub fn skip(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: ProbeStatus::Skip,
            message: message.into(),
        }
    }
}

/// Aggregate doctor report over all configured backends and settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DoctorReport {
    /// Individual check verdicts, in execution order.
    pub checks: Vec<DoctorCheck>,
}

impl DoctorReport {
    /// Whether no check failed. Warnings and skips do not count as failures,
    /// so the report stays usable as a scripting/CI gate.
    pub fn is_ok(&self) -> bool {
        self.checks.iter().all(|c| c.status != ProbeStatus::Fail)
    }
}

/// Probe the backends and settings in `config` and report what will actually
/// execute on this host.
///
/// Also checks the runtime libraries, cached models and LLM credentials the
/// configuration needs, and that the cache base is writable (a temporary file is
/// created and removed). Runs no downloads and no billable API calls. Backends that are not compiled
/// in or whose models are not cached report `Skip` rather than failing.
pub fn doctor(config: &ExtractionConfig) -> DoctorReport {
    let mut checks = Vec::new();
    checks.extend(config_lint::lint_config(config));
    checks.extend(ocr::probe_ocr(config));
    #[cfg(all(layout_detection, not(target_arch = "wasm32")))]
    checks.extend(layout::probe_layout(config));
    #[cfg(not(all(layout_detection, not(target_arch = "wasm32"))))]
    checks.extend(layout_unavailable::probe_layout(config));
    checks.extend(cache::check_cache(config));
    checks.extend(writable::check(
        &crate::cache_dir::resolve_cache_base(),
        &writable::write_probe_file,
    ));
    checks.extend(runtime::check_onnxruntime(config, &runtime::bind_onnxruntime));
    checks.extend(runtime::check_pdfium(config, &runtime::bind_pdfium));
    checks.extend(models::check(config, &models::is_cached));
    checks.extend(credentials::check(
        config,
        &credentials::provider_key,
        &credentials::variable_is_set,
    ));
    DoctorReport { checks }
}

/// [`doctor`], plus the `server.auth` check of the API server that `server` describes.
///
/// `server` is taken as it is: apply the environment overrides first, as `serve` does.
#[cfg(feature = "api-types")]
#[cfg_attr(alef, alef(skip))]
pub fn doctor_with_server_config(config: &ExtractionConfig, server: &crate::core::ServerConfig) -> DoctorReport {
    let mut report = doctor(config);
    report.checks.push(server_auth::check(server));
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_reports_layout_as_unconfigured() {
        let report = doctor(&ExtractionConfig::default());

        assert!(
            report
                .checks
                .iter()
                .any(|check| check.name.starts_with("layout") && check.status == ProbeStatus::Skip),
            "default doctor report must distinguish unconfigured layout from a successful probe"
        );
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn default_config_probes_compiled_native_ocr_backend() {
        let report = doctor(&ExtractionConfig::default());
        let check = report
            .checks
            .iter()
            .find(|check| check.name == "ocr.tesseract")
            .unwrap_or_else(|| {
                panic!(
                    "default doctor report must probe the compiled OCR backend: {:?}",
                    report.checks
                )
            });

        assert!(matches!(check.status, ProbeStatus::Pass | ProbeStatus::Skip));
        assert!(
            check.message.starts_with("tesseract ") || check.message.starts_with("tessdata "),
            "compiled backend probe must report its runtime or tessdata result: {}",
            check.message
        );
    }

    #[cfg(all(not(feature = "ocr"), feature = "ocr-wasm"))]
    #[test]
    fn default_config_probes_compiled_wasm_ocr_backend() {
        let report = doctor(&ExtractionConfig::default());
        let check = report
            .checks
            .iter()
            .find(|check| check.name == "ocr.tesseract")
            .unwrap_or_else(|| {
                panic!(
                    "default doctor report must probe the compiled OCR backend: {:?}",
                    report.checks
                )
            });

        assert_eq!(check.status, ProbeStatus::Skip);
        assert_eq!(check.message, "no probe implemented for this backend");
    }

    #[cfg(not(any(feature = "ocr", feature = "ocr-wasm")))]
    #[test]
    fn default_config_skips_when_default_ocr_backend_is_not_compiled() {
        let report = doctor(&ExtractionConfig::default());
        let check = report
            .checks
            .iter()
            .find(|check| check.name == "ocr.tesseract")
            .expect("default doctor report must describe the unavailable default OCR backend");

        assert_eq!(check.status, ProbeStatus::Skip);
        assert_eq!(
            check.message,
            "default OCR backend is not compiled in (enable `ocr` or `ocr-wasm`)"
        );
        assert!(report.is_ok(), "an unavailable inferred default must not fail doctor");
    }

    #[cfg(not(any(feature = "ocr", feature = "ocr-wasm")))]
    #[test]
    fn explicitly_configured_unavailable_ocr_backend_fails() {
        let config = ExtractionConfig {
            ocr: Some(crate::core::config::OcrConfig::default()),
            ..Default::default()
        };
        let report = doctor(&config);
        let check = report
            .checks
            .iter()
            .find(|check| check.name == "ocr.tesseract")
            .expect("doctor must report the explicitly configured OCR backend");

        assert_eq!(check.status, ProbeStatus::Fail);
        assert!(!report.is_ok(), "an unavailable configured backend must fail doctor");
    }

    #[cfg(not(any(feature = "ocr", feature = "ocr-wasm")))]
    #[test]
    fn forced_ocr_without_backend_support_fails() {
        let config = ExtractionConfig {
            ocr_mode: crate::OcrMode::Force,
            ..Default::default()
        };
        let report = doctor(&config);
        let check = report
            .checks
            .iter()
            .find(|check| check.name == "ocr.tesseract")
            .expect("doctor must report the backend required by forced OCR");

        assert_eq!(check.status, ProbeStatus::Fail);
        assert!(!report.is_ok(), "forced OCR without backend support must fail doctor");
    }

    #[test]
    fn effective_disabled_ocr_is_reported_as_skipped() {
        let shorthand_disabled = ExtractionConfig {
            ocr: Some(crate::core::config::OcrConfig {
                enabled: false,
                ..Default::default()
            }),
            ..Default::default()
        };
        let top_level_disabled = ExtractionConfig {
            ocr_mode: crate::OcrMode::Disabled,
            ..Default::default()
        };

        for config in [shorthand_disabled, top_level_disabled] {
            let report = doctor(&config);
            let check = report
                .checks
                .iter()
                .find(|check| check.name == "ocr.tesseract")
                .expect("disabled OCR must remain visible in the report");
            assert_eq!(check.status, ProbeStatus::Skip);
            assert_eq!(check.message, "OCR is disabled by configuration");
        }
    }

    #[test]
    fn report_ok_only_without_failures() {
        let mut report = DoctorReport::default();
        assert!(report.is_ok());
        report.checks.push(DoctorCheck::pass("a", "fine"));
        report.checks.push(DoctorCheck::skip("b", "not cached"));
        report.checks.push(DoctorCheck::warn("c", "stray files"));
        assert!(report.is_ok());
        report.checks.push(DoctorCheck::fail("d", "broken"));
        assert!(!report.is_ok());
    }

    #[test]
    fn probe_status_serializes_lowercase() {
        let check = DoctorCheck::fail("ocr.vlm", "no key");
        let json = serde_json::to_value(&check).unwrap();
        assert_eq!(json["status"], "fail");
        let roundtrip: DoctorCheck = serde_json::from_value(json).unwrap();
        assert_eq!(roundtrip.status, ProbeStatus::Fail);
        assert_eq!(roundtrip.message, "no key");

        let warn = serde_json::to_value(DoctorCheck::warn("cache.xberg", "stray")).unwrap();
        assert_eq!(warn["status"], "warn");
    }
}
