//! `xberg batch --stream`: extract in bounded windows and write each window's output as it
//! finishes, so peak memory is one window of results rather than the whole batch.

use anyhow::{Context, Result};
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;
use xberg::{ExtractInputWithOptions, ExtractedDocument, ExtractionConfig, ExtractionErrorItem};

use crate::{WireFormat, output::write_processing_warnings, style};

use super::batch::{
    batch_per_file_timings, refuse_binary_text_output, write_batch_documents_tracked, write_batch_errors,
};
use super::images::write_extracted_images;
use super::manifest::build_batch_inputs;
use super::runtime::block_on_extract_batch;

/// Inputs extracted per window. Bounds peak result memory while leaving the core's worker pool
/// enough work per window to stay busy.
const STREAM_WINDOW: usize = 16;

/// One JSONL line of `--stream --format json` output.
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum StreamLine<'a> {
    Result(&'a ExtractedDocument),
    Error(&'a ExtractionErrorItem),
    Summary(StreamSummary),
}

#[derive(Serialize)]
struct StreamSummary {
    inputs: usize,
    results: usize,
    errors: usize,
    total_ms: f64,
    per_file_ms: Vec<Option<f64>>,
}

struct Window {
    results: Vec<ExtractedDocument>,
    errors: Vec<ExtractionErrorItem>,
    per_file_ms: Vec<Option<f64>>,
}

/// Extract one window and rewrite its window-local `source_index` and error indices to the
/// positions in the whole input list.
fn extract_window(
    inputs: Vec<ExtractInputWithOptions>,
    offset: usize,
    config: &ExtractionConfig,
    with_timings: bool,
) -> Result<Window> {
    let count = inputs.len();
    let output = block_on_extract_batch(inputs, config)
        .with_context(|| format!("Failed to batch extract {count} inputs starting at input {offset}"))?;
    let per_file_ms = if with_timings {
        batch_per_file_timings(&output.results, &output.errors, count)?
    } else {
        Vec::new()
    };
    let mut results = output.results;
    for result in &mut results {
        if let Some(index) = result
            .metadata
            .additional
            .get("source_index")
            .and_then(serde_json::Value::as_u64)
        {
            result
                .metadata
                .additional
                .insert("source_index".into(), serde_json::json!(index + offset as u64));
        }
    }
    let mut errors = output.errors;
    for error in &mut errors {
        error.index += offset;
    }
    Ok(Window {
        results,
        errors,
        per_file_ms,
    })
}

fn for_each_window(
    inputs: Vec<ExtractInputWithOptions>,
    config: &ExtractionConfig,
    with_timings: bool,
    mut on_window: impl FnMut(usize, Window) -> Result<()>,
) -> Result<()> {
    let mut remaining = inputs.into_iter();
    let mut offset = 0;
    loop {
        let window: Vec<_> = remaining.by_ref().take(STREAM_WINDOW).collect();
        if window.is_empty() {
            return Ok(());
        }
        let count = window.len();
        on_window(offset, extract_window(window, offset, config, with_timings)?)?;
        offset += count;
    }
}

pub(super) fn stream_batch(
    uris: &[String],
    file_configs_map: Option<&std::collections::HashMap<String, serde_json::Value>>,
    config: &ExtractionConfig,
    format: WireFormat,
    output_dir: Option<&Path>,
    content_output_dir: Option<&Path>,
) -> Result<()> {
    let inputs = build_batch_inputs(uris, file_configs_map)?;
    match format {
        WireFormat::Json => stream_json(uris, inputs, config, content_output_dir),
        WireFormat::Text => {
            refuse_binary_text_output(config, &inputs, content_output_dir.is_some())?;
            stream_text(uris, inputs, config, output_dir, content_output_dir)
        }
        WireFormat::Toon => anyhow::bail!(
            "--stream supports --format json (one JSON object per line) and --format text; \
             TOON is a single document and cannot be emitted incrementally"
        ),
    }
}

fn stream_json(
    uris: &[String],
    inputs: Vec<ExtractInputWithOptions>,
    config: &ExtractionConfig,
    content_output_dir: Option<&Path>,
) -> Result<()> {
    let total_t0 = Instant::now();
    let input_count = inputs.len();
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let mut diagnostics = std::io::stderr().lock();
    let mut destinations = std::collections::HashSet::new();
    let (mut result_count, mut error_count) = (0, 0);
    let mut per_file_ms = Vec::with_capacity(input_count);

    for_each_window(inputs, config, true, |_, window| {
        if let Some(dir) = content_output_dir {
            write_batch_documents_tracked(uris, &window.results, config, dir, &mut destinations)?;
        }
        for result in &window.results {
            write_line(&mut out, &StreamLine::Result(result))?;
        }
        for error in &window.errors {
            write_line(&mut out, &StreamLine::Error(error))?;
        }
        out.flush()
            .context("Failed to write batch extraction results to stdout")?;
        write_batch_errors(&window.errors, &mut diagnostics).context("Failed to write batch errors")?;
        result_count += window.results.len();
        error_count += window.errors.len();
        per_file_ms.extend(window.per_file_ms);
        Ok(())
    })?;

    let summary = StreamSummary {
        inputs: input_count,
        results: result_count,
        errors: error_count,
        total_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
        per_file_ms,
    };
    write_line(&mut out, &StreamLine::Summary(summary))?;
    out.flush()
        .context("Failed to write batch extraction results to stdout")?;
    fail_error_count(error_count)
}

fn write_line<W: Write>(out: &mut W, line: &StreamLine<'_>) -> Result<()> {
    serde_json::to_writer(&mut *out, line).context("Failed to serialize batch extraction result to JSON")?;
    writeln!(out).context("Failed to write batch extraction results to stdout")
}

#[expect(
    clippy::print_stdout,
    reason = "batch extraction results are the command's stdout result output"
)]
fn stream_text(
    uris: &[String],
    inputs: Vec<ExtractInputWithOptions>,
    config: &ExtractionConfig,
    output_dir: Option<&Path>,
    content_output_dir: Option<&Path>,
) -> Result<()> {
    let dir: PathBuf = output_dir.map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let mut diagnostics = std::io::stderr().lock();
    let mut destinations = std::collections::HashSet::new();
    let mut document_number = 0;
    let mut error_count = 0;

    for_each_window(inputs, config, false, |_, window| {
        if let Some(content_dir) = content_output_dir {
            write_batch_documents_tracked(uris, &window.results, config, content_dir, &mut destinations)?;
        }
        for result in &window.results {
            document_number += 1;
            if let Some(images) = &result.images {
                write_extracted_images(images, &dir)?;
            }
            if content_output_dir.is_none() {
                println!("{}", style::header(&format!("=== Document {document_number} ===")));
                println!("{} {}", style::label("MIME Type:"), style::success(&result.mime_type));
                println!("{}\n{}", style::label("Content:"), result.content);
                println!();
            }
            write_processing_warnings(&result.processing_warnings, &mut diagnostics)
                .context("Failed to write processing warnings")?;
        }
        write_batch_errors(&window.errors, &mut diagnostics).context("Failed to write batch errors")?;
        error_count += window.errors.len();
        Ok(())
    })?;
    fail_error_count(error_count)
}

fn fail_error_count(error_count: usize) -> Result<()> {
    if error_count == 0 {
        return Ok(());
    }
    anyhow::bail!("Batch extraction completed with {error_count} error(s).")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn text_inputs(dir: &Path, count: usize) -> (Vec<String>, Vec<ExtractInputWithOptions>) {
        let uris: Vec<String> = (0..count)
            .map(|index| {
                let path = dir.join(format!("doc{index:02}.txt"));
                std::fs::write(&path, format!("document {index}")).unwrap();
                path.display().to_string()
            })
            .collect();
        let inputs = build_batch_inputs(&uris, None).unwrap();
        (uris, inputs)
    }

    #[test]
    fn windows_keep_global_input_order_and_indices_across_window_boundaries() {
        let dir = tempdir().unwrap();
        let count = STREAM_WINDOW * 2 + 3;
        let (_, inputs) = text_inputs(dir.path(), count);
        let mut windows = 0;
        let mut seen = Vec::new();

        for_each_window(inputs, &ExtractionConfig::default(), true, |offset, window| {
            windows += 1;
            assert_eq!(window.per_file_ms.len(), window.results.len());
            for result in &window.results {
                let index = result.metadata.additional["source_index"].as_u64().unwrap() as usize;
                assert!(index >= offset, "source_index {index} must be global, offset {offset}");
                seen.push((index, result.content.clone()));
            }
            Ok(())
        })
        .unwrap();

        assert_eq!(windows, 3);
        let expected: Vec<_> = (0..count).map(|index| (index, format!("document {index}"))).collect();
        assert_eq!(seen, expected);
    }

    #[test]
    fn window_errors_carry_the_global_input_index() {
        let dir = tempdir().unwrap();
        let (_, mut inputs) = text_inputs(dir.path(), STREAM_WINDOW + 1);
        inputs[STREAM_WINDOW] = ExtractInputWithOptions::new(xberg::ExtractInput::from_uri(
            "/definitely/missing/xberg-stream-input.txt",
        ));
        let mut error_indices = Vec::new();

        for_each_window(inputs, &ExtractionConfig::default(), true, |_, window| {
            error_indices.extend(window.errors.iter().map(|error| error.index));
            Ok(())
        })
        .unwrap();

        assert_eq!(error_indices, vec![STREAM_WINDOW]);
    }

    #[test]
    fn stream_lines_are_one_json_object_each() {
        let mut document = ExtractedDocument::default();
        document.content = "line one\nline two".into();
        let mut out = Vec::new();
        write_line(&mut out, &StreamLine::Result(&document)).unwrap();
        write_line(
            &mut out,
            &StreamLine::Summary(StreamSummary {
                inputs: 1,
                results: 1,
                errors: 0,
                total_ms: 1.5,
                per_file_ms: vec![Some(1.0)],
            }),
        )
        .unwrap();

        let text = String::from_utf8(out).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        let first: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["result"]["content"], "line one\nline two");
        let last: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(last["summary"]["inputs"], 1);
        assert_eq!(last["summary"]["per_file_ms"], serde_json::json!([1.0]));
    }

    #[test]
    fn content_dir_collisions_are_detected_across_windows() {
        let dir = tempdir().unwrap();
        let out = tempdir().unwrap();
        let (mut uris, mut inputs) = text_inputs(dir.path(), STREAM_WINDOW + 1);
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let clash = sub.join("doc00.txt");
        std::fs::write(&clash, "clash").unwrap();
        uris[STREAM_WINDOW] = clash.display().to_string();
        inputs[STREAM_WINDOW] = build_batch_inputs(&uris[STREAM_WINDOW..], None).unwrap().remove(0);

        let error = stream_json(&uris, inputs, &ExtractionConfig::default(), Some(out.path())).unwrap_err();

        assert!(error.to_string().contains("name collision"), "{error}");
    }
}
