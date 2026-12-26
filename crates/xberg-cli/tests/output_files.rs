use std::process::Command;

fn xberg_bin() -> &'static str {
    env!("CARGO_BIN_EXE_xberg")
}

#[cfg(feature = "pdf-surface")]
#[test]
fn extract_pdf_page_limit_keeps_the_original_page_count() {
    let input = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/repros/blank-page-coverage/empty-middle.pdf");
    let output = Command::new(xberg_bin())
        .args([
            "extract",
            input.to_str().unwrap(),
            "--no-config-discovery",
            "--pdf-page-limit",
            "2",
            "--config-json",
            r#"{"disable_ocr":true,"use_cache":false}"#,
            "--format",
            "json",
        ])
        .output()
        .unwrap();

    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let result = &envelope["result"];
    let content = result["content"].as_str().unwrap();
    assert!(content.contains("First page body"), "{content}");
    assert!(!content.contains("Last page body"), "{content}");
    assert_eq!(result["counts"]["pages"], 3);
    assert!(result["processing_warnings"].as_array().unwrap().iter().any(|warning| {
        warning["source"] == "pdf_page_limit" && warning["message"].as_str().unwrap().contains("1 through 2 of 3")
    }));
}

#[cfg(feature = "pdf-surface")]
#[test]
fn extract_pdf_page_limit_applies_to_stdin() {
    use std::io::Write;
    use std::process::Stdio;

    let pdf = include_bytes!("../../../fixtures/repros/blank-page-coverage/empty-middle.pdf");
    let mut child = Command::new(xberg_bin())
        .args([
            "extract",
            "--stdin",
            "--mime-type",
            "application/pdf",
            "--no-config-discovery",
            "--config-json",
            r#"{"disable_ocr":true,"use_cache":false}"#,
            "--pdf-page-limit",
            "1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(pdf).unwrap();
    let output = child.wait_with_output().unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let content = String::from_utf8_lossy(&output.stdout);
    assert!(content.contains("First page body"), "{content}");
    assert!(!content.contains("Last page body"), "{content}");
    assert!(stderr.contains("1 through 1 of 3"), "{stderr}");
}

#[test]
fn extract_pdf_page_limit_rejects_zero() {
    let output = Command::new(xberg_bin())
        .args(["extract", "--stdin", "--pdf-page-limit", "0"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--pdf-page-limit"));
}

#[cfg(feature = "formats-no-heic")]
fn html_input(dir: &tempfile::TempDir, name: &str, heading: &str) -> std::path::PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, format!("<h1>{heading}</h1><p>Converted body.</p>")).expect("write HTML input");
    path
}

#[cfg(feature = "formats-no-heic")]
#[test]
fn extract_output_writes_converted_content_without_printing_it() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let input = html_input(&dir, "source.html", "Converted heading");
    let destination = dir.path().join("converted.md");

    let output = Command::new(xberg_bin())
        .args([
            "extract",
            &input.to_string_lossy(),
            "--content-format",
            "markdown",
            "--output",
            &destination.to_string_lossy(),
        ])
        .output()
        .expect("run xberg extract");

    assert!(
        output.status.success(),
        "extract failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"");
    assert_eq!(
        std::fs::read_to_string(destination).expect("read converted output"),
        "# Converted heading\n\nConverted body.\n"
    );
}

#[cfg(feature = "formats-no-heic")]
#[test]
fn extract_output_refuses_to_overwrite_an_existing_file() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let input = html_input(&dir, "source.html", "New heading");
    let destination = dir.path().join("converted.md");
    std::fs::write(&destination, "keep me").expect("seed destination");

    let output = Command::new(xberg_bin())
        .args([
            "extract",
            &input.to_string_lossy(),
            "--content-format",
            "markdown",
            "--output",
            &destination.to_string_lossy(),
        ])
        .output()
        .expect("run xberg extract");

    assert!(!output.status.success(), "extract overwrote an existing file");
    assert_eq!(std::fs::read_to_string(destination).unwrap(), "keep me");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("already exists"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(feature = "formats-no-heic")]
#[test]
fn extract_output_preserves_the_json_envelope_on_stdout() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let input = html_input(&dir, "source.html", "Converted heading");
    let destination = dir.path().join("converted.md");

    let output = Command::new(xberg_bin())
        .args([
            "extract",
            &input.to_string_lossy(),
            "--content-format",
            "markdown",
            "--format",
            "json",
            "--output",
            &destination.to_string_lossy(),
        ])
        .output()
        .expect("run xberg extract");

    assert!(
        output.status.success(),
        "extract failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).expect("stdout must remain JSON");
    assert_eq!(
        envelope["result"]["content"],
        "# Converted heading\n\nConverted body.\n"
    );
    assert_eq!(
        std::fs::read_to_string(destination).unwrap(),
        "# Converted heading\n\nConverted body.\n"
    );
}

#[cfg(feature = "formats-no-heic")]
#[test]
fn batch_output_writes_one_converted_file_per_input() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let first = html_input(&dir, "first.html", "First heading");
    let second = html_input(&dir, "second.html", "Second heading");
    let destination = dir.path().join("converted");
    std::fs::create_dir(&destination).expect("create output directory");

    let output = Command::new(xberg_bin())
        .args([
            "batch",
            &first.to_string_lossy(),
            &second.to_string_lossy(),
            "--format",
            "text",
            "--content-format",
            "markdown",
            "--output-dir",
            &destination.to_string_lossy(),
        ])
        .output()
        .expect("run xberg batch");

    assert!(
        output.status.success(),
        "batch failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"");
    assert_eq!(
        std::fs::read_to_string(destination.join("first.md")).unwrap(),
        "# First heading\n\nConverted body.\n"
    );
    assert_eq!(
        std::fs::read_to_string(destination.join("second.md")).unwrap(),
        "# Second heading\n\nConverted body.\n"
    );
}

#[cfg(feature = "formats-no-heic")]
#[test]
fn batch_output_refuses_colliding_input_names_without_writing_files() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let first_dir = dir.path().join("one");
    let second_dir = dir.path().join("two");
    let destination = dir.path().join("converted");
    std::fs::create_dir(&first_dir).unwrap();
    std::fs::create_dir(&second_dir).unwrap();
    std::fs::create_dir(&destination).unwrap();
    let first = first_dir.join("same.html");
    let second = second_dir.join("same.html");
    std::fs::write(&first, "<p>First</p>").unwrap();
    std::fs::write(&second, "<p>Second</p>").unwrap();

    let output = Command::new(xberg_bin())
        .args([
            "batch",
            &first.to_string_lossy(),
            &second.to_string_lossy(),
            "--format",
            "text",
            "--content-format",
            "markdown",
            "--output-dir",
            &destination.to_string_lossy(),
        ])
        .output()
        .expect("run xberg batch");

    assert!(!output.status.success(), "batch accepted colliding output names");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("same.md"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read_dir(destination).unwrap().count(), 0);
}
