#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "bundle-tessdata-eng",
    feature = "tokio-runtime"
))]

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use xberg::types::TesseractConfig;
use xberg::{ExtractInput, ExtractionConfig, OcrConfig, OcrMode, extract};

fn words(text: &str) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for word in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        *counts.entry(word.to_lowercase()).or_default() += 1;
    }
    counts
}

fn oracle(path: &Path) -> Option<BTreeMap<String, usize>> {
    let result = Command::new("pdftotext").arg("-layout").arg(path).arg("-").output().ok()?;
    result.status.success().then_some(())?;
    Some(words(std::str::from_utf8(&result.stdout).ok()?))
}

#[tokio::test]
#[ignore = "synthetic-only PSM comparison"]
async fn audit_4953_synthetic_psm_comparison() {
    let pages = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ocr/audit_4953_psm");
    let models = tempfile::tempdir().expect("temporary model directory");
    std::fs::write(
        models.path().join("eng.traineddata"),
        xberg_tesseract::bundled_eng_traineddata().expect("bundled English model"),
    )
    .expect("write English model");
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(models.path().to_owned()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let native = ExtractionConfig {
        ocr_mode: OcrMode::Disabled,
        use_cache: false,
        ..Default::default()
    };
    let mut valid = true;
    for (case, expected_count) in [("parts-wide-4", 482), ("roster-wide-4", 422)] {
        let path = pages.join(format!("{case}.pdf"));
        let Some(expected) = oracle(&path).filter(|words| words.values().sum::<usize>() == expected_count) else {
            eprintln!("AUDIT4953 case={case} status=oracle-error");
            valid = false;
            continue;
        };
        let Ok(pdf) = std::fs::read(path) else {
            eprintln!("AUDIT4953 case={case} status=fixture-error");
            valid = false;
            continue;
        };
        valid &= measure(case, "native", &pdf, &expected, &native).await;
        for (mode, psm) in [("default", None), ("psm3", Some(3)), ("psm11", Some(11))] {
            let mut forced = config.clone();
            forced.ocr.as_mut().expect("forced template has OCR").tesseract_config =
                psm.map(|psm| {
                    let mut tesseract = TesseractConfig::default();
                    tesseract.psm = Some(psm);
                    tesseract
                });
            valid &= measure(case, mode, &pdf, &expected, &forced).await;
        }
    }
    assert!(valid, "one or more diagnostic cases could not run");
}

async fn measure(
    case: &str,
    mode: &str,
    pdf: &[u8],
    expected: &BTreeMap<String, usize>,
    config: &ExtractionConfig,
) -> bool {
    let start = std::time::Instant::now();
    let Ok(output) = extract(ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None), config).await else {
        eprintln!("AUDIT4953 case={case} mode={mode} status=extract-error");
        return false;
    };
    let Ok([document]) = <[_; 1]>::try_from(output.results) else {
        eprintln!("AUDIT4953 case={case} mode={mode} status=output-error");
        return false;
    };
    if !output.errors.is_empty() || document.metadata.ocr_used != (mode != "native") {
        eprintln!("AUDIT4953 case={case} mode={mode} status=output-error");
        return false;
    }
    let actual = words(&document.content);
    let extra: usize = expected
        .iter()
        .map(|(word, count)| actual.get(word).copied().unwrap_or(0).saturating_sub(*count))
        .sum();
    let missing: usize = expected
        .iter()
        .map(|(word, count)| count.saturating_sub(actual.get(word).copied().unwrap_or(0)))
        .sum();
    let unrecognized: usize = actual
        .iter()
        .filter(|(word, _)| !expected.contains_key(*word))
        .map(|(_, count)| count)
        .sum();
    let psm = document.metadata.additional.get("psm")
        .and_then(serde_json::Value::as_str)
        .and_then(|value| value.parse::<u8>().ok())
        .filter(|value| *value <= 13)
        .map_or_else(|| "absent".to_owned(), |value| value.to_string());
    eprintln!(
        "AUDIT4953 case={case} mode={mode} status=ok expected={} actual={} extra={extra} missing={missing} new={unrecognized} published_psm={psm} elapsed_ms={}",
        expected.values().sum::<usize>(),
        actual.values().sum::<usize>(),
        start.elapsed().as_millis(),
    );
    mode != "native" || (extra == 0 && missing == 0 && unrecognized == 0)
}
