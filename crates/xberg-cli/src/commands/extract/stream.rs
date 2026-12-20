//! `xberg batch --stream`: write each input's output as soon as it finishes, so peak memory is
//! the inputs in flight rather than the whole batch. Output arrives in completion order;
//! `source_index` on each result and `index` on each error name the input.

use anyhow::{Context, Result};
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;
use xberg::{ExtractInputWithOptions, ExtractedDocument, ExtractionConfig, ExtractionErrorItem, ExtractionResult};

use crate::{WireFormat, output::write_processing_warnings, style};

use super::batch::{
    check_output_destinations, refuse_binary_text_output, write_batch_documents_tracked, write_batch_errors,
};
use super::images::write_extracted_images;
use super::manifest::build_batch_inputs;
use super::runtime::block_on_extract_batch_streaming;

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

/// Per-input timings gathered as items arrive, in input order once the batch ends.
struct TimingRecorder {
    timings: Vec<Option<f64>>,
    failed: Vec<bool>,
}

impl TimingRecorder {
    fn new(input_count: usize) -> Self {
        Self {
            timings: vec![None; input_count],
            failed: vec![false; input_count],
        }
    }

    fn record(&mut self, item: &ExtractionResult) -> Result<()> {
        // Indices at or past `input_count` belong to URLs discovered while following links; they
        // have no original input to time or mark failed.
        for error in &item.errors {
            if let Some(failed) = self.failed.get_mut(error.index) {
                *failed = true;
            }
        }
        for result in &item.results {
            let Some(source_index) = result.metadata.additional.get("source_index") else {
                continue;
            };
            let source_index = source_index
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
                .context("Batch extraction result has an invalid source_index")?;
            let Some(slot) = self.timings.get_mut(source_index) else {
                continue;
            };
            if slot.is_none() {
                *slot = Some(
                    result
                        .metadata
                        .extraction_duration_ms
                        .context("Batch extraction result is missing extraction_duration_ms")?
                        as f64,
                );
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<Vec<Option<f64>>> {
        for (index, (timing, failed)) in self.timings.iter().zip(&self.failed).enumerate() {
            if timing.is_none() && !failed {
                anyhow::bail!("Batch extraction omitted timing for input {index}");
            }
        }
        Ok(self.timings)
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
            stream_text(uris, inputs, config, output_dir, content_output_dir, false)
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
    if let Some(dir) = content_output_dir {
        check_output_destinations(uris, &inputs, config, dir)?;
    }
    let total_t0 = Instant::now();
    let input_count = inputs.len();
    let mut out = std::io::BufWriter::new(std::io::stdout());
    // Not locked for the whole run: extraction workers log to stderr, and a lock held here would block them. ~keep
    let mut diagnostics = std::io::stderr();
    let mut destinations = std::collections::HashSet::new();
    let (mut result_count, mut error_count) = (0, 0);
    let mut timings = TimingRecorder::new(input_count);

    block_on_extract_batch_streaming(inputs, config, |item| {
        timings.record(&item)?;
        if let Some(dir) = content_output_dir {
            write_batch_documents_tracked(uris, &item.results, config, dir, &mut destinations)?;
        }
        for result in &item.results {
            write_line(&mut out, &StreamLine::Result(result))?;
        }
        for error in &item.errors {
            write_line(&mut out, &StreamLine::Error(error))?;
        }
        out.flush()
            .context("Failed to write batch extraction results to stdout")?;
        write_batch_errors(&item.errors, &mut diagnostics).context("Failed to write batch errors")?;
        result_count += item.results.len();
        error_count += item.errors.len();
        Ok(())
    })?;

    let summary = StreamSummary {
        inputs: input_count,
        results: result_count,
        errors: error_count,
        total_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
        per_file_ms: timings.finish()?,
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
pub(super) fn stream_text(
    uris: &[String],
    inputs: Vec<ExtractInputWithOptions>,
    config: &ExtractionConfig,
    output_dir: Option<&Path>,
    content_output_dir: Option<&Path>,
    in_input_order: bool,
) -> Result<()> {
    if let Some(content_dir) = content_output_dir {
        check_output_destinations(uris, &inputs, config, content_dir)?;
    }
    let dir: PathBuf = output_dir.map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    // Not locked for the whole run: extraction workers log to stderr, and a lock held here would block them. ~keep
    let mut diagnostics = std::io::stderr();
    let mut destinations = std::collections::HashSet::new();
    let mut document_number = 0;
    let mut error_count = 0;

    let input_count = inputs.len();
    let mut ordering = in_input_order.then(|| InputOrder::new(input_count));
    let mut emit = |item: ExtractionResult| -> Result<()> {
        if let Some(content_dir) = content_output_dir {
            write_batch_documents_tracked(uris, &item.results, config, content_dir, &mut destinations)?;
        }
        for result in &item.results {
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
        write_batch_errors(&item.errors, &mut diagnostics).context("Failed to write batch errors")?;
        error_count += item.errors.len();
        Ok(())
    };

    block_on_extract_batch_streaming(inputs, config, |item| match ordering.as_mut() {
        Some(order) => order.push(item).into_iter().try_for_each(&mut emit),
        None => emit(item),
    })?;
    if let Some(order) = ordering {
        order.finish().into_iter().try_for_each(&mut emit)?;
    }
    fail_error_count(error_count)
}

/// Releases streamed items in input order: an item is held only until every lower-indexed
/// input has been delivered, so memory is bounded by the out-of-order window, not the batch.
/// Items that name no input below `input_count` (discovered URLs, empty outputs) are held to the end.
struct InputOrder {
    input_count: usize,
    next: usize,
    held: std::collections::BTreeMap<usize, ExtractionResult>,
    unkeyed: Vec<ExtractionResult>,
}

impl InputOrder {
    fn new(input_count: usize) -> Self {
        Self {
            input_count,
            next: 0,
            held: std::collections::BTreeMap::new(),
            unkeyed: Vec::new(),
        }
    }

    fn key(&self, item: &ExtractionResult) -> Option<usize> {
        item.results
            .iter()
            .filter_map(|result| {
                let index = result.metadata.additional.get("source_index")?.as_u64()?;
                usize::try_from(index).ok()
            })
            .chain(item.errors.iter().map(|error| error.index))
            .min()
            .filter(|index| *index < self.input_count)
    }

    /// Accept one finished item and return the items now releasable, in input order.
    fn push(&mut self, item: ExtractionResult) -> Vec<ExtractionResult> {
        match self.key(&item) {
            Some(index) if index >= self.next && !self.held.contains_key(&index) => {
                self.held.insert(index, item);
            }
            _ => self.unkeyed.push(item),
        }
        let mut ready = Vec::new();
        while let Some(item) = self.held.remove(&self.next) {
            ready.push(item);
            self.next += 1;
        }
        ready
    }

    /// Everything still held once the batch ended, in input order.
    fn finish(mut self) -> Vec<ExtractionResult> {
        let mut rest: Vec<_> = std::mem::take(&mut self.held).into_values().collect();
        rest.append(&mut self.unkeyed);
        rest
    }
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

    const BATCH: usize = 40;

    #[test]
    fn every_input_is_delivered_once_with_its_global_index() {
        let dir = tempdir().unwrap();
        let (_, inputs) = text_inputs(dir.path(), BATCH);
        let mut timings = TimingRecorder::new(BATCH);
        let mut seen = Vec::new();

        block_on_extract_batch_streaming(inputs, &ExtractionConfig::default(), |item| {
            timings.record(&item)?;
            for result in &item.results {
                let index = result.metadata.additional["source_index"].as_u64().unwrap() as usize;
                seen.push((index, result.content.clone()));
            }
            Ok(())
        })
        .unwrap();

        seen.sort();
        let expected: Vec<_> = (0..BATCH).map(|index| (index, format!("document {index}"))).collect();
        assert_eq!(seen, expected);
        assert_eq!(timings.finish().unwrap().len(), BATCH);
    }

    #[test]
    fn a_failed_input_arrives_as_an_error_with_its_global_index() {
        let dir = tempdir().unwrap();
        let (_, mut inputs) = text_inputs(dir.path(), BATCH);
        inputs[BATCH - 1] = ExtractInputWithOptions::new(xberg::ExtractInput::from_uri(
            "/definitely/missing/xberg-stream-input.txt",
        ));
        let mut timings = TimingRecorder::new(BATCH);
        let mut error_indices = Vec::new();
        let mut results = 0;

        block_on_extract_batch_streaming(inputs, &ExtractionConfig::default(), |item| {
            timings.record(&item)?;
            error_indices.extend(item.errors.iter().map(|error| error.index));
            results += item.results.len();
            Ok(())
        })
        .unwrap();

        assert_eq!(error_indices, vec![BATCH - 1]);
        assert_eq!(results, BATCH - 1);
        let per_file = timings.finish().unwrap();
        assert_eq!(per_file[BATCH - 1], None);
        assert!(per_file[..BATCH - 1].iter().all(Option::is_some));
    }

    #[test]
    fn input_order_releases_items_as_the_gap_closes() {
        let item = |index: usize| {
            let mut document = ExtractedDocument::default();
            document.metadata.additional.insert("source_index".into(), index.into());
            ExtractionResult {
                results: vec![document],
                ..Default::default()
            }
        };
        let indices = |items: &[ExtractionResult]| -> Vec<u64> {
            items
                .iter()
                .map(|item| item.results[0].metadata.additional["source_index"].as_u64().unwrap())
                .collect()
        };
        let mut order = InputOrder::new(4);
        assert!(order.push(item(2)).is_empty());
        assert!(order.push(item(1)).is_empty());
        assert_eq!(indices(&order.push(item(0))), vec![0, 1, 2]);
        assert_eq!(order.push(item(3)).len(), 1);
        assert!(order.finish().is_empty());

        let mut order = InputOrder::new(3);
        assert!(order.push(item(2)).is_empty());
        assert_eq!(indices(&order.finish()), vec![2]);
    }

    #[test]
    fn a_writer_error_stops_the_stream_and_surfaces() {
        let dir = tempdir().unwrap();
        let (_, inputs) = text_inputs(dir.path(), BATCH);

        let error =
            block_on_extract_batch_streaming(inputs, &ExtractionConfig::default(), |_| anyhow::bail!("disk full"))
                .unwrap_err();

        assert!(error.to_string().contains("disk full"), "{error}");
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
    fn content_dir_collisions_are_detected_across_items() {
        let dir = tempdir().unwrap();
        let out = tempdir().unwrap();
        let (mut uris, mut inputs) = text_inputs(dir.path(), BATCH);
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let clash = sub.join("doc00.txt");
        std::fs::write(&clash, "clash").unwrap();
        uris[BATCH - 1] = clash.display().to_string();
        inputs[BATCH - 1] = build_batch_inputs(&uris[BATCH - 1..], None).unwrap().remove(0);

        let error = stream_json(&uris, inputs, &ExtractionConfig::default(), Some(out.path())).unwrap_err();

        assert!(error.to_string().contains("name collision"), "{error}");
    }
}
