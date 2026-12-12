//! `std::time::Instant::now()` traps on wasm32-unknown-unknown ("time not implemented on this
//! platform"), aborting the whole module. Core code uses `web_time::Instant`, which is the std
//! type on native targets and `performance.now` on wasm. A clippy `disallowed-types` entry cannot
//! enforce this: on native targets `web_time::Instant` is a re-export of the std type, so the
//! lint would flag every compliant use. This scan runs on every target instead.

use std::fs;
use std::path::Path;

fn rust_sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(dir).expect("read src directory") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn names_std_instant(line: &str) -> bool {
    let code = line.trim_start();
    if code.starts_with("//") {
        return false;
    }
    if code.contains("std::time::Instant") {
        return true;
    }
    code.contains("std::time::{")
        && code.split("std::time::{").nth(1).is_some_and(|rest| {
            rest.split('}')
                .next()
                .is_some_and(|names| names.split(',').any(|name| name.trim() == "Instant"))
        })
}

#[test]
fn core_sources_use_web_time_instant() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_sources(&src, &mut files);
    assert!(
        files.len() > 100,
        "scanned only {} files under {}",
        files.len(),
        src.display()
    );

    let offenders: Vec<String> = files
        .iter()
        .flat_map(|file| {
            let text = fs::read_to_string(file).expect("read source file");
            text.lines()
                .enumerate()
                .filter(|(_, line)| names_std_instant(line))
                .map(|(index, line)| format!("{}:{}: {}", file.display(), index + 1, line.trim()))
                .collect::<Vec<_>>()
        })
        .collect();

    assert!(
        offenders.is_empty(),
        "use web_time::Instant instead of std::time::Instant:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn detector_flags_both_import_forms_and_ignores_comments() {
    assert!(names_std_instant("let t = std::time::Instant::now();"));
    assert!(names_std_instant("use std::time::{Duration, Instant};"));
    assert!(!names_std_instant("use std::time::{Duration, SystemTime};"));
    assert!(!names_std_instant("use web_time::Instant;"));
    assert!(!names_std_instant("// where `std::time::Instant::now()` panics"));
}
