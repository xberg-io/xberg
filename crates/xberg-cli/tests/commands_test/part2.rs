#[test]
fn test_no_color_env_disables_ansi_in_output() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .env("NO_COLOR", "1")
        .args(["detect", &test_file])
        .output()
        .expect("Failed to execute detect command");

    assert!(
        output.status.success(),
        "Detect failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("\x1b["),
        "Output should not contain ANSI escape sequences when NO_COLOR is set, got: {:?}",
        stdout
    );
}

#[cfg(any(feature = "core-cli", feature = "analysis"))]
#[test]
fn test_extract_chunk_size_too_large_error() {
    let (_dir, file_path) = create_temp_file();

    let output = Command::new(get_binary_path())
        .args(["extract", "--chunk-size", "2000000", &file_path])
        .output()
        .expect("Failed to execute extract command");

    assert!(!output.status.success(), "Should fail when chunk size exceeds limit");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("chunk size") || stderr.contains("Chunk size") || stderr.contains("1,000,000"),
        "Error should mention chunk size limit, got: {}",
        stderr
    );
}

#[test]
#[ignore = "requires test_documents/docx/word_image_anchors.docx fixture"]
fn test_extract_images_written_to_image_dir() {
    let test_file = get_test_file("docx/word_image_anchors.docx");
    assert!(
        PathBuf::from(&test_file).exists(),
        "Test fixture not found: {}",
        test_file
    );

    let output_dir = tempdir().expect("Failed to create temp dir");

    let output = Command::new(get_binary_path())
        .args([
            "extract",
            &test_file,
            "--extract-images",
            "--content-format",
            "markdown",
            "--image-dir",
            output_dir.path().to_str().unwrap(),
        ])
        .output()
        .expect("Failed to execute extract command");

    assert!(
        output.status.success(),
        "Extract command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("image_0."),
        "Expected image reference in markdown, got: {}",
        stdout
    );

    let image_files: Vec<_> = std::fs::read_dir(output_dir.path())
        .expect("Failed to read output dir")
        .filter_map(|e| e.ok())
        .filter(|e| {
            let name = e.file_name();
            let s = name.to_string_lossy();
            s.starts_with("image_")
                && (s.ends_with(".png") || s.ends_with(".jpeg") || s.ends_with(".jpg") || s.ends_with(".webp"))
        })
        .collect();

    assert!(
        !image_files.is_empty(),
        "Expected image files in output dir, but none were written. Markdown was:\n{}",
        stdout
    );

    for entry in &image_files {
        let meta = entry.metadata().expect("Failed to stat image file");
        assert!(
            meta.len() > 0,
            "Image file '{}' is empty",
            entry.file_name().to_string_lossy()
        );
    }
}

#[test]
#[ignore = "requires test_documents/docx/word_image_anchors.docx fixture"]
fn test_extract_images_default_to_cwd_when_no_image_dir() {
    let test_file = get_test_file("docx/word_image_anchors.docx");
    assert!(
        PathBuf::from(&test_file).exists(),
        "Test fixture not found: {}",
        test_file
    );

    let work_dir = tempdir().expect("Failed to create temp dir");

    let output = Command::new(get_binary_path())
        .args([
            "extract",
            &test_file,
            "--extract-images",
            "--content-format",
            "markdown",
        ])
        .current_dir(work_dir.path())
        .output()
        .expect("Failed to execute extract command");

    assert!(
        output.status.success(),
        "Extract command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("image_0."), "Expected image reference in markdown");

    let image_files: Vec<_> = std::fs::read_dir(work_dir.path())
        .expect("Failed to read work dir")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("image_"))
        .collect();

    assert!(
        !image_files.is_empty(),
        "Expected image files in cwd, but none were written"
    );
}

#[test]
fn test_extract_target_dpi_too_high_error() {
    let (_dir, file_path) = create_temp_file();

    let output = Command::new(get_binary_path())
        .args(["extract", "--target-dpi", "5000", &file_path])
        .output()
        .expect("Failed to execute extract command");

    assert!(!output.status.success(), "Should fail when target DPI exceeds limit");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("DPI") || stderr.contains("dpi") || stderr.contains("2400") || stderr.contains("Invalid"),
        "Error should mention DPI range, got: {}",
        stderr
    );
}

#[test]
fn test_extract_image_dir_nonexistent_error() {
    let (_dir, file_path) = create_temp_file();

    let output = Command::new(get_binary_path())
        .args([
            "extract",
            &file_path,
            "--image-dir",
            "/nonexistent/directory/that/does/not/exist",
        ])
        .output()
        .expect("Failed to execute extract command");

    assert!(
        !output.status.success(),
        "Extract should fail when --image-dir does not exist"
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Output directory not found") || stderr.contains("not found") || stderr.contains("directory"),
        "Error should mention directory not found, got: {}",
        stderr
    );
}

#[cfg(feature = "api")]
#[test]
fn should_exit_5_when_serve_cannot_load_its_server_settings() {
    let directory = tempdir().expect("tempdir");
    std::fs::create_dir_all(directory.path().join(".git")).expect("repository marker");
    std::fs::write(directory.path().join("named.toml"), "[server]\nport = \"abc\"\n").expect("write config");
    let run = |arguments: &[&str], variables: &[(&str, &str)]| {
        let output = Command::new(get_binary_path())
            .current_dir(directory.path())
            .args(arguments)
            .env_remove("XBERG_HOST")
            .env_remove("XBERG_PORT")
            .env_remove("XBERG_WARM")
            .envs(variables.iter().copied())
            .output()
            .expect("failed to execute xberg");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    let (code, stderr) = run(&["serve"], &[("XBERG_PORT", "abc")]);
    assert_eq!(code, Some(5), "{stderr}");
    assert!(stderr.contains("XBERG_PORT must be a valid u16"), "{stderr}");

    let (code, stderr) = run(&["serve", "--config", "named.toml"], &[]);
    assert_eq!(code, Some(5), "{stderr}");
    assert!(stderr.contains("Failed to load server configuration"), "{stderr}");
}

#[cfg(feature = "embeddings")]
#[test]
fn should_exit_2_for_an_unknown_embedding_preset_or_provider() {
    let directory = tempdir().expect("tempdir");
    let cases: [(&[&str], &str); 3] = [
        (
            &["embed", "--text", "x", "--preset", "nope"],
            "Unknown embedding preset 'nope'",
        ),
        (
            &["embed", "--text", "x", "--provider", "nope"],
            "Unknown embedding provider 'nope'",
        ),
        (
            &["cache", "warm", "--embedding-model", "nope", "--cache-dir", "cache"],
            "Unknown embedding preset 'nope'",
        ),
    ];
    for (arguments, message) in cases {
        let output = Command::new(get_binary_path())
            .current_dir(directory.path())
            .args(arguments)
            .output()
            .expect("failed to execute xberg");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {stderr}");
        assert!(stderr.contains(message), "{arguments:?}: {stderr}");
    }
    assert!(
        !directory.path().join("cache").exists(),
        "`cache warm` must reject the preset before it downloads anything"
    );
}

#[cfg(feature = "tree-sitter")]
#[test]
fn should_exit_2_for_a_grammar_download_that_selects_nothing() {
    let directory = tempdir().expect("tempdir");

    let code = exit_code_in(directory.path(), &["tree-sitter", "download"]);

    assert_eq!(code, Some(2));
}

#[test]
fn should_exit_2_for_an_api_key_file_that_is_unreadable_or_empty() {
    let directory = tempdir().expect("tempdir");
    std::fs::write(directory.path().join("good.txt"), "hello\n").expect("write input");
    std::fs::write(directory.path().join("empty.key"), "  \n").expect("write key file");

    #[allow(unused_mut)]
    let mut commands: Vec<&[&str]> = vec![&["extract", "good.txt"], &["batch", "good.txt"]];
    #[cfg(feature = "embeddings")]
    commands.push(&["embed", "--text", "x", "--provider", "llm", "--model", "openai/any"]);
    for command in commands {
        for (key_file, message) in [
            ("missing.key", "Failed to read the API key file 'missing.key'"),
            ("empty.key", "The API key file 'empty.key' is empty"),
        ] {
            let output = Command::new(get_binary_path())
                .current_dir(directory.path())
                .args(command)
                .args(["--api-key-file", key_file])
                .output()
                .expect("failed to execute xberg");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(2), "{command:?} {key_file}: {stderr}");
            assert!(stderr.contains(message), "{command:?} {key_file}: {stderr}");
        }
    }
}

#[test]
fn should_exit_4_when_doctor_finds_the_cache_unusable() {
    let directory = tempdir().expect("tempdir");
    let not_a_directory = directory.path().join("cache");
    std::fs::write(&not_a_directory, "a regular file\n").expect("write the file in the cache's place");

    let output = Command::new(get_binary_path())
        .current_dir(directory.path())
        .args(["doctor", "--no-config-discovery", "--format", "json"])
        .env("XBERG_CACHE_DIR", &not_a_directory)
        .env_remove("XBERG_HOST")
        .env_remove("XBERG_PORT")
        .env_remove("XBERG_OCR_TESSDATA_MODEL")
        .output()
        .expect("failed to execute xberg doctor");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(4), "{stderr}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("doctor prints JSON");
    let status_of = |name: &str| {
        report["checks"]
            .as_array()
            .expect("checks")
            .iter()
            .find(|check| check["name"] == name)
            .map(|check| check["status"].clone())
    };
    assert_eq!(status_of("cache.writable"), Some(serde_json::json!("fail")));
}
