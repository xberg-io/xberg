use super::*;

#[test]
fn the_probe_fails_a_local_model_path_that_is_not_a_file() {
    let cache = tempfile::tempdir().unwrap();
    for option in ["detector_path", "recognizer_path"] {
        let missing = cache.path().join("absent.onnx");
        let mut model = serde_json::json!({"cache_dir": cache.path()});
        model[option] = serde_json::json!(missing);
        let config = OcrConfig {
            backend_options: Some(serde_json::json!({"model": model})),
            ..Default::default()
        };

        let check = SceptreOcrBackend::default().probe(&config);

        assert_eq!(
            (check.status, check.message),
            (
                crate::doctor::ProbeStatus::Fail,
                format!("backend_options.model.{option} is not a file: {}", missing.display())
            )
        );
    }
}

#[test]
fn a_local_model_file_replaces_the_download_of_its_own_role_only() {
    use crate::doctor::ProbeStatus;

    let cache = tempfile::tempdir().unwrap();
    let file = cache.path().join("local.onnx");
    std::fs::write(&file, b"model").unwrap();
    let download = (
        ProbeStatus::Skip,
        "models not cached locally (will download on first use)".to_string(),
    );
    let cases: [(&[&str], _); 3] = [
        (&["detector_path"], download.clone()),
        (&["recognizer_path"], download),
        (
            &["detector_path", "recognizer_path"],
            (ProbeStatus::Pass, "all models cached".to_string()),
        ),
    ];
    for (options, expected) in cases {
        let mut model = serde_json::json!({"cache_dir": cache.path()});
        for option in options {
            model[*option] = serde_json::json!(file);
        }
        let config = OcrConfig {
            backend_options: Some(serde_json::json!({"model": model})),
            ..Default::default()
        };

        let check = SceptreOcrBackend::default().probe(&config);

        assert_eq!((check.status, check.message), expected, "{options:?}");
    }
}
