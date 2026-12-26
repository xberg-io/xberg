use super::*;

#[test]
fn the_probe_reads_the_pinned_snapshot_in_the_cache() {
    let cache = tempfile::tempdir().unwrap();
    let config = OcrConfig {
        backend_options: Some(serde_json::json!({"cache_dir": cache.path()})),
        ..Default::default()
    };
    let probe = || {
        let check = DeepseekOcrBackend::new().probe(&config);
        (check.status, check.message)
    };
    assert_eq!(
        probe(),
        (
            crate::doctor::ProbeStatus::Skip,
            "models not cached locally (will download on first use)".to_string()
        )
    );

    let snapshot = cache
        .path()
        .join("models--deepseek-ai--DeepSeek-OCR/snapshots/9f30c71f441d010e5429c532364a86705536c53a");
    std::fs::create_dir_all(&snapshot).unwrap();
    for line in include_str!("../deepseek-ocr.sha256").lines() {
        if let Some((_, file)) = line.split_once("  ").filter(|_| !line.starts_with('#')) {
            std::fs::write(snapshot.join(file.trim()), "x").unwrap();
        }
    }

    assert_eq!(
        probe(),
        (crate::doctor::ProbeStatus::Pass, "all models cached".to_string())
    );
}

#[test]
fn the_probe_fails_a_local_model_path_that_is_not_a_directory() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("absent");
    let config = OcrConfig {
        backend_options: Some(serde_json::json!({"model_path": missing})),
        ..Default::default()
    };

    let check = DeepseekOcrBackend::new().probe(&config);

    assert_eq!(
        (check.status, check.message),
        (
            crate::doctor::ProbeStatus::Fail,
            format!("backend_options.model_path is not a directory: {}", missing.display())
        )
    );
}
