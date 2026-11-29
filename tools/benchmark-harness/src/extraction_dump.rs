//! Opt-in dump of every extraction's output (`run --save-extractions DIR`), for evaluators that
//! score the outputs themselves, such as OmniDocBench's official evaluator
//! (`omnidocbench_official/`).
//!
//! Layout: `DIR/<framework>/<document stem>.<md|txt>` holds each output, and `DIR/extractions.json`
//! lists every result, including failed ones (which have no file), so a consumer can tell a failed
//! extraction from one that was never scheduled. Outputs can derive from reference-only documents:
//! the directory must be absent or empty, and belongs outside every Git checkout.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::types::{BenchmarkResult, OutputFormat};
use crate::{Error, Result};

/// File name of the manifest written beside the outputs.
pub const MANIFEST_FILE: &str = "extractions.json";
/// Version of the manifest layout.
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

/// The manifest of one dump.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractionManifest {
    pub schema_version: u32,
    pub output_format: OutputFormat,
    pub entries: Vec<ExtractionEntry>,
}

/// One result of the run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractionEntry {
    pub framework: String,
    /// The document path the result was produced for.
    pub document: String,
    /// The document's file stem, the key consumers match fixtures by.
    pub stem: String,
    pub success: bool,
    pub error_kind: String,
    /// Output file relative to the dump directory; `None` when the result carried no output.
    pub file: Option<String>,
}

fn io_error(context: &str, path: &Path, error: std::io::Error) -> Error {
    Error::Benchmark(format!("{context} {}: {error}", path.display()))
}

/// A path component for a framework name: anything outside `[A-Za-z0-9._-]` becomes `_`.
fn framework_dir(framework: &str) -> String {
    framework
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Fail unless `dir` is absent or an empty directory; checked before a run so it cannot waste one.
pub fn require_absent_or_empty(dir: &Path) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let mut entries = std::fs::read_dir(dir).map_err(|error| io_error("cannot read", dir, error))?;
    if entries.next().is_some() {
        return Err(Error::Benchmark(format!(
            "--save-extractions directory {} must be absent or empty",
            dir.display()
        )));
    }
    Ok(())
}

/// Write every result's output under `dir` with its manifest.
pub fn write_extractions(results: &[BenchmarkResult], dir: &Path, output_format: OutputFormat) -> Result<()> {
    require_absent_or_empty(dir)?;
    let extension = match output_format {
        OutputFormat::Markdown => "md",
        OutputFormat::Plaintext => "txt",
    };
    let mut seen = BTreeSet::new();
    let mut entries = Vec::with_capacity(results.len());
    for result in results {
        let stem = result
            .file_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| Error::Benchmark(format!("document without a stem: {}", result.file_path.display())))?
            .to_string();
        if !seen.insert((result.framework.clone(), stem.clone())) {
            return Err(Error::Benchmark(format!(
                "two results of {} share the document stem {stem}",
                result.framework
            )));
        }
        let file = match &result.extracted_text {
            Some(text) => {
                let relative = format!("{}/{stem}.{extension}", framework_dir(&result.framework));
                let path = dir.join(&relative);
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| io_error("cannot create", parent, error))?;
                }
                std::fs::write(&path, text).map_err(|error| io_error("cannot write", &path, error))?;
                Some(relative)
            }
            None => None,
        };
        entries.push(ExtractionEntry {
            framework: result.framework.clone(),
            document: result.file_path.display().to_string(),
            stem,
            success: result.success,
            error_kind: format!("{:?}", result.error_kind),
            file,
        });
    }
    let manifest = ExtractionManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        output_format,
        entries,
    };
    std::fs::create_dir_all(dir).map_err(|error| io_error("cannot create", dir, error))?;
    let path = dir.join(MANIFEST_FILE);
    let json = serde_json::to_string_pretty(&manifest)
        .map_err(|error| Error::Benchmark(format!("cannot serialize the extraction manifest: {error}")))?;
    std::fs::write(&path, json).map_err(|error| io_error("cannot write", &path, error))
}

#[cfg(test)]
#[path = "extraction_dump/tests.rs"]
mod tests;
