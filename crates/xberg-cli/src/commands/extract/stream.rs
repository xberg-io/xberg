//! `xberg batch --stream`: write each input's output as soon as it finishes, so peak memory is
//! the inputs in flight rather than the whole batch. Output arrives in completion order;
//! `metadata.source.index` on each result and `index` on each error name the input.

use anyhow::{Context, Result};
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;
use xberg::{
    ExtractInput, ExtractedDocument, ExtractionConfig, ExtractionErrorItem, ExtractionErrorType, ExtractionResult,
};

use crate::exit::{CliError, CliExit};
use crate::{WireFormat, output::write_processing_warnings, style};

use super::batch::{
    ContentFiles, check_output_destinations, fail_batch_errors, refuse_binary_text_output, write_batch_errors,
};
use super::images::{namespace_batch_images, write_extracted_images};
use super::manifest::build_batch_inputs;
use super::runtime::{BatchStream, block_on_extract_batch_streaming};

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
            let Some(source) = result.metadata.source.as_ref() else {
                continue;
            };
            let source_index =
                usize::try_from(source.index).context("Batch extraction result has an invalid source_index")?;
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

    /// Fails when an input that did not fail has no timing.
    fn check(&self) -> Result<()> {
        for (index, (timing, failed)) in self.timings.iter().zip(&self.failed).enumerate() {
            if timing.is_none() && !failed {
                anyhow::bail!("Batch extraction omitted timing for input {index}");
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<Vec<Option<f64>>> {
        self.check()?;
        Ok(self.timings)
    }

    /// The timings gathered so far, aligned with the inputs, `None` where none was measured.
    fn into_partial(self) -> Vec<Option<f64>> {
        self.timings
    }
}

pub(super) fn stream_batch(
    uris: &[String],
    file_configs_map: Option<&std::collections::HashMap<String, serde_json::Value>>,
    config: &ExtractionConfig,
    format: WireFormat,
    image_dir: Option<&Path>,
    output_dir: Option<&Path>,
) -> Result<()> {
    let inputs = build_batch_inputs(uris, file_configs_map, config)?;
    match format {
        WireFormat::Json => stream_json(uris, inputs, config, output_dir),
        WireFormat::Text => {
            refuse_binary_text_output(config, &inputs, output_dir.is_some())?;
            stream_text(uris, inputs, config, image_dir, output_dir, false)
        }
        WireFormat::Toon => Err(CliError::tagged(
            CliExit::Usage,
            anyhow::anyhow!(
                "--stream supports --format json (one JSON object per line) and --format text; \
                 TOON is a single document and cannot be emitted incrementally"
            ),
        )),
    }
}

fn stream_json(
    uris: &[String],
    inputs: Vec<ExtractInput>,
    config: &ExtractionConfig,
    output_dir: Option<&Path>,
) -> Result<()> {
    if let Some(dir) = output_dir {
        check_output_destinations(uris, &inputs, config, dir)?;
    }
    let total_t0 = Instant::now();
    let input_count = inputs.len();
    let mut out = std::io::BufWriter::new(std::io::stdout());
    // Not locked for the whole run: extraction workers log to stderr, and a lock held here would block them. ~keep
    let mut diagnostics = std::io::stderr();
    let mut content_files = ContentFiles::new(false);
    let (mut result_count, mut error_count) = (0, 0);
    let mut timings = TimingRecorder::new(input_count);

    block_on_extract_batch_streaming(inputs, config, |item| {
        timings.record(&item)?;
        if let Some(dir) = output_dir {
            content_files.write(uris, &item.results, config, dir)?;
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
    fail_batch_errors(error_count, result_count)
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
    inputs: Vec<ExtractInput>,
    config: &ExtractionConfig,
    image_dir: Option<&Path>,
    output_dir: Option<&Path>,
    in_input_order: bool,
) -> Result<()> {
    if let Some(content_dir) = output_dir {
        check_output_destinations(uris, &inputs, config, content_dir)?;
    }
    let dir: PathBuf = image_dir.map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    // Not locked for the whole run: extraction workers log to stderr, and a lock held here would block them. ~keep
    let mut diagnostics = std::io::stderr();
    // A batch printed in input order is also committed as a unit: its content files are staged and
    // only renamed into place once every document, discovered ones included, was written. ~keep
    let mut content_files = ContentFiles::new(in_input_order);
    let mut document_number = 0;
    let mut error_count = 0;

    let input_count = inputs.len();
    let mut ordering = in_input_order.then(|| InputOrder::new(input_count));
    let mut emit = |mut item: ExtractionResult| -> Result<()> {
        // Before anything holding a reference is written.
        let image_prefixes: Vec<String> = item
            .results
            .iter_mut()
            .enumerate()
            .map(|(offset, result)| namespace_batch_images(result, document_number + offset + 1))
            .collect();
        if let Some(content_dir) = output_dir {
            content_files.write(uris, &item.results, config, content_dir)?;
        }
        for (result, prefix) in item.results.iter().zip(&image_prefixes) {
            document_number += 1;
            if !result.images.is_empty() {
                let images = &result.images;
                // With content files the batch commits as a unit, so images are staged with them.
                if output_dir.is_some() {
                    content_files.write_images(images, &dir, prefix)?;
                } else {
                    write_extracted_images(images, &dir, prefix)?;
                }
            }
            if output_dir.is_none() {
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
    content_files.commit()?;
    fail_batch_errors(error_count, document_number)
}

/// Releases streamed items in input order while the batch is live.
///
/// An item is keyed by the lowest input it covers and is released once every lower input is
/// accounted for, either released already or covered by an earlier item. Coverage is tracked per
/// input, so an item naming sparse or overlapping indices (`{0, 5}`) marks exactly those inputs
/// and never skips the uncovered ones between them. Documents and errors of URLs discovered by
/// following links (indices at or past `input_count`) are split off and released last, after every
/// original input, as the buffered path orders them.
///
/// Order is exact, so memory is not bounded: a slow early input holds back every later finished
/// item until it completes (or the batch ends), because the batch path delivers in completion
/// order and nothing says an input is still outstanding rather than absent. Spilling or giving up
/// on the input would print later results first. An input that yields no item at all, which the
/// extraction layer reports as an error item, therefore only matters at `finish`. Items whose
/// every input was already released are emitted at once; items naming no input (no
/// `metadata.source`) cannot be placed and are released after the originals, before discovered URLs.
struct InputOrder {
    input_count: usize,
    /// Lowest input not yet released or covered.
    next: usize,
    covered: Vec<bool>,
    /// Keyed by the lowest not-yet-released input the item covers, in arrival order per key.
    held: std::collections::BTreeMap<usize, Vec<(Vec<usize>, ExtractionResult)>>,
    unkeyed: Vec<ExtractionResult>,
    discovered: Vec<ExtractionResult>,
}

impl InputOrder {
    fn new(input_count: usize) -> Self {
        Self {
            input_count,
            next: 0,
            covered: vec![false; input_count],
            held: std::collections::BTreeMap::new(),
            unkeyed: Vec::new(),
            discovered: Vec::new(),
        }
    }

    fn source_index(result: &ExtractedDocument) -> Option<usize> {
        usize::try_from(result.metadata.source.as_ref()?.index).ok()
    }

    /// Move the documents and errors of discovered URLs out of `item` into their own item.
    fn split_discovered(&self, item: &mut ExtractionResult) -> Option<ExtractionResult> {
        let is_discovered =
            |result: &ExtractedDocument| Self::source_index(result).is_some_and(|index| index >= self.input_count);
        let (discovered_results, results) = std::mem::take(&mut item.results)
            .into_iter()
            .partition::<Vec<_>, _>(|result| is_discovered(result));
        item.results = results;
        let (discovered_errors, errors) = std::mem::take(&mut item.errors)
            .into_iter()
            .partition::<Vec<_>, _>(|error| error.index >= self.input_count);
        item.errors = errors;
        if discovered_results.is_empty() && discovered_errors.is_empty() {
            return None;
        }
        item.summary.results = item.results.len();
        item.summary.errors = item.errors.len();
        let mut discovered = ExtractionResult {
            results: discovered_results,
            errors: discovered_errors,
            ..Default::default()
        };
        discovered.summary.results = discovered.results.len();
        discovered.summary.errors = discovered.errors.len();
        Some(discovered)
    }

    /// The sorted original inputs the item covers.
    fn covered_inputs(&self, item: &ExtractionResult) -> Vec<usize> {
        let mut indices: Vec<usize> = item
            .results
            .iter()
            .filter_map(Self::source_index)
            .chain(item.errors.iter().map(|error| error.index))
            .filter(|index| *index < self.input_count)
            .collect();
        indices.sort_unstable();
        indices.dedup();
        indices
    }

    fn release(&mut self, indices: Vec<usize>, item: ExtractionResult, ready: &mut Vec<ExtractionResult>) {
        for index in indices {
            self.covered[index] = true;
        }
        ready.push(item);
    }

    /// Accept one finished item and return the items now releasable, in input order.
    fn push(&mut self, mut item: ExtractionResult) -> Vec<ExtractionResult> {
        if let Some(discovered) = self.split_discovered(&mut item) {
            self.discovered.push(discovered);
        }
        let mut indices = self.covered_inputs(&item);
        let had_inputs = !indices.is_empty();
        indices.retain(|index| !self.covered[*index]);
        let mut ready = Vec::new();
        match indices.first() {
            Some(&start) => self.held.entry(start).or_default().push((indices, item)),
            // Every input it names was already released: nothing left to wait for.
            None if had_inputs => ready.push(item),
            None => self.unkeyed.push(item),
        }
        loop {
            while self.next < self.input_count && self.covered[self.next] {
                self.next += 1;
            }
            // A held item is due once every input below its key is accounted for; a key that
            // another item's range already covered (`key < next`) is due as well.
            match self.held.first_entry() {
                Some(entry) if *entry.key() <= self.next => {
                    for (indices, item) in entry.remove() {
                        self.release(indices, item, &mut ready);
                    }
                }
                _ => break,
            }
        }
        ready
    }

    /// Everything still held once the batch ended: original inputs in order, then discovered URLs.
    fn finish(mut self) -> Vec<ExtractionResult> {
        let mut rest: Vec<_> = std::mem::take(&mut self.held)
            .into_values()
            .flatten()
            .map(|(_, item)| item)
            .collect();
        rest.append(&mut self.unkeyed);
        rest.append(&mut self.discovered);
        rest
    }
}

/// `xberg batch --format json` without `--stream`: the same single pretty-printed envelope as
/// ever, but written while the batch runs. Results are released in input order and serialised
/// one by one, so peak memory is the inputs in flight plus the out-of-order backlog, not the
/// whole batch. The trailing `total_ms`, `per_file_ms` and `errors` fields follow the array.
pub(super) fn write_json_envelope<W: Write>(
    out: W,
    uris: &[String],
    inputs: Vec<ExtractInput>,
    config: &ExtractionConfig,
    output_dir: Option<&Path>,
) -> Result<()> {
    let total_t0 = Instant::now();
    let live = LiveEnvelope {
        uris,
        config,
        output_dir,
        total_t0,
        state: std::cell::RefCell::new(LiveState {
            order: InputOrder::new(inputs.len()),
            timings: Some(TimingRecorder::new(inputs.len())),
            stream: Some(BatchStream::start(inputs, config)),
            released: std::collections::VecDeque::new(),
            documents: std::collections::VecDeque::new(),
            errors: Vec::new(),
            succeeded: 0,
            content_files: ContentFiles::new(true),
            failure: None,
            driver_failure: None,
            order_finished: false,
        }),
    };
    let mut out = std::io::BufWriter::new(out);
    let written = serde_json::to_writer_pretty(&mut out, &live);
    let LiveState {
        errors,
        succeeded,
        failure,
        mut content_files,
        ..
    } = live.state.into_inner();
    // A failure inside the stream outranks the serializer error it provoked. The envelope was
    // still closed with a synthetic entry in `errors`, so stdout stays valid JSON; only an I/O
    // error on stdout itself can leave a truncated envelope.
    if let Some(failure) = failure {
        if written.is_ok() {
            let _ = writeln!(out).and_then(|()| out.flush());
        }
        return Err(failure);
    }
    written.context("Failed to serialize batch extraction results to JSON")?;
    writeln!(out).context("Failed to write batch extraction results to stdout")?;
    out.flush()
        .context("Failed to write batch extraction results to stdout")?;
    // The driver was joined when the stream ended; only now is every destination known to be
    // writable, so the staged content files are moved into place.
    content_files.commit()?;
    // Dropped before the diagnostics so a closed stdout cannot hide the extraction errors.
    drop(out);
    let mut diagnostics = std::io::stderr().lock();
    write_batch_errors(&errors, &mut diagnostics).context("Failed to write batch errors")?;
    fail_batch_errors(errors.len(), succeeded)
}

struct LiveState {
    order: InputOrder,
    timings: Option<TimingRecorder>,
    stream: Option<BatchStream>,
    /// Items released by `order` that are not yet unpacked.
    released: std::collections::VecDeque<ExtractionResult>,
    /// Documents of the current item, not yet serialised.
    documents: std::collections::VecDeque<ExtractedDocument>,
    errors: Vec<ExtractionErrorItem>,
    /// Documents extracted so far.
    succeeded: usize,
    content_files: ContentFiles,
    failure: Option<anyhow::Error>,
    /// The driver's own failure, kept apart so the results it did deliver are still released.
    driver_failure: Option<anyhow::Error>,
    order_finished: bool,
}

struct LiveEnvelope<'a> {
    uris: &'a [String],
    config: &'a ExtractionConfig,
    output_dir: Option<&'a Path>,
    total_t0: Instant,
    state: std::cell::RefCell<LiveState>,
}

impl LiveEnvelope<'_> {
    fn take_item(&self, state: &mut LiveState) -> Option<ExtractionResult> {
        loop {
            if let Some(item) = state.released.pop_front() {
                return Some(item);
            }
            if state.order_finished {
                return None;
            }
            match state.stream.as_ref().and_then(BatchStream::next_item) {
                Some(item) => state.released.extend(state.order.push(item)),
                None => {
                    // The channel closed: join the driver now so its own failure (cancellation,
                    // validation) is reported, not the timing gap that failure leaves behind.
                    if let Some(stream) = state.stream.take() {
                        state.driver_failure = stream.finish().err();
                    }
                    state.order_finished = true;
                    let order = std::mem::replace(&mut state.order, InputOrder::new(0));
                    state.released.extend(order.finish());
                }
            }
        }
    }

    fn accept(&self, state: &mut LiveState, item: ExtractionResult) -> Result<()> {
        if let Some(timings) = state.timings.as_mut() {
            timings.record(&item)?;
        }
        if let Some(dir) = self.output_dir {
            state.content_files.write(self.uris, &item.results, self.config, dir)?;
        }
        state.errors.extend(item.errors);
        state.succeeded += item.results.len();
        state.documents.extend(item.results);
        Ok(())
    }

    fn next_document(&self) -> Option<ExtractedDocument> {
        let mut state = self.state.borrow_mut();
        loop {
            if state.failure.is_some() {
                return None;
            }
            if let Some(document) = state.documents.pop_front() {
                return Some(document);
            }
            let item = self.take_item(&mut state)?;
            if let Err(error) = self.accept(&mut state, item) {
                state.failure = Some(error);
                return None;
            }
        }
    }
}

struct LiveResults<'a, 'b>(&'a LiveEnvelope<'b>);

impl Serialize for LiveResults<'_, '_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(None)?;
        while let Some(document) = self.0.next_document() {
            seq.serialize_element(&document)?;
        }
        seq.end()
    }
}

impl Serialize for LiveEnvelope<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut envelope = serializer.serialize_struct("BatchEnvelope", 4)?;
        envelope.serialize_field("results", &LiveResults(self))?;
        let mut state = self.state.borrow_mut();
        envelope.serialize_field("total_ms", &(self.total_t0.elapsed().as_secs_f64() * 1000.0))?;
        if state.failure.is_none() {
            state.failure = state.driver_failure.take();
        }
        // On failure the timings measured so far stay aligned with the inputs (`null` for the
        // rest) instead of being dropped, so the envelope keeps its one-entry-per-input shape.
        let per_file_ms = match state.timings.take() {
            Some(timings) => {
                if state.failure.is_none()
                    && let Err(error) = timings.check()
                {
                    state.failure = Some(error);
                }
                timings.into_partial()
            }
            None => Vec::new(),
        };
        envelope.serialize_field("per_file_ms", &per_file_ms)?;
        // Content files are committed before the envelope is closed, so a commit that fails is
        // reported inside it (`batch_failed`) instead of after a complete-looking envelope.
        if state.failure.is_none()
            && let Err(error) = state.content_files.commit()
        {
            state.failure = Some(error);
        }
        // The batch died mid-stream: close the envelope with an entry naming why, so consumers
        // still receive parseable JSON, and let the caller return the real error.
        if let Some(failure) = state.failure.as_ref() {
            let mut errors = state.errors.clone();
            errors.push(ExtractionErrorItem {
                index: self.uris.len(),
                code: 0,
                error_type: ExtractionErrorType::BatchFailed,
                source: "batch".into(),
                message: format!("{failure:#}"),
            });
            envelope.serialize_field("errors", &errors)?;
        } else if state.errors.is_empty() {
            envelope.skip_field("errors")?;
        } else {
            envelope.serialize_field("errors", &state.errors)?;
        }
        envelope.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn text_inputs(dir: &Path, count: usize) -> (Vec<String>, Vec<ExtractInput>) {
        let uris: Vec<String> = (0..count)
            .map(|index| {
                let path = dir.join(format!("doc{index:02}.txt"));
                std::fs::write(&path, format!("document {index}")).unwrap();
                path.display().to_string()
            })
            .collect();
        let inputs = build_batch_inputs(&uris, None, &ExtractionConfig::default()).unwrap();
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
                let index = result.metadata.source.as_ref().unwrap().index as usize;
                seen.push((index, result.content.clone()));
            }
            Ok(())
        })
        .unwrap();

        seen.sort();
        let expected: Vec<_> = (0..BATCH).map(|index| (index, format!("document {index}\n"))).collect();
        assert_eq!(seen, expected);
        assert_eq!(timings.finish().unwrap().len(), BATCH);
    }

    #[test]
    fn a_failed_input_arrives_as_an_error_with_its_global_index() {
        let dir = tempdir().unwrap();
        let (_, mut inputs) = text_inputs(dir.path(), BATCH);
        inputs[BATCH - 1] = xberg::ExtractInput::from_uri("/definitely/missing/xberg-stream-input.txt");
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
            document.metadata.source = Some(xberg::SourceInfo {
                index: index as u64,
                ..Default::default()
            });
            ExtractionResult {
                results: vec![document],
                ..Default::default()
            }
        };
        let indices = |items: &[ExtractionResult]| -> Vec<u64> {
            items
                .iter()
                .map(|item| item.results[0].metadata.source.as_ref().unwrap().index)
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
    fn input_order_advances_past_an_item_covering_many_inputs() {
        let item = |indices: &[usize]| ExtractionResult {
            results: indices
                .iter()
                .map(|index| {
                    let mut document = ExtractedDocument::default();
                    document.metadata.source = Some(xberg::SourceInfo {
                        index: *index as u64,
                        ..Default::default()
                    });
                    document
                })
                .collect(),
            ..Default::default()
        };
        let mut order = InputOrder::new(40);
        // Two windows of 16 arrive back to back; each must release immediately, not wait for
        // the inputs its range already covers.
        assert_eq!(order.push(item(&(0..16).collect::<Vec<_>>())).len(), 1);
        assert_eq!(order.push(item(&(16..32).collect::<Vec<_>>())).len(), 1);
        assert!(order.held.is_empty() && order.unkeyed.is_empty());
        assert_eq!(order.push(item(&(32..40).collect::<Vec<_>>())).len(), 1);
        assert!(order.finish().is_empty());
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
        inputs[BATCH - 1] = build_batch_inputs(&uris[BATCH - 1..], None, &ExtractionConfig::default())
            .unwrap()
            .remove(0);

        let error = stream_json(&uris, inputs, &ExtractionConfig::default(), Some(out.path())).unwrap_err();

        assert!(error.to_string().contains("name collision"), "{error}");
    }

    #[test]
    fn a_mid_stream_failure_still_leaves_valid_json_on_stdout() {
        let dir = tempdir().unwrap();
        let out = tempdir().unwrap();
        let (mut uris, mut inputs) = text_inputs(dir.path(), BATCH);
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let clash = sub.join("doc00.txt");
        std::fs::write(&clash, "clash").unwrap();
        uris[BATCH - 1] = clash.display().to_string();
        inputs[BATCH - 1] = build_batch_inputs(&uris[BATCH - 1..], None, &ExtractionConfig::default())
            .unwrap()
            .remove(0);

        let mut written = Vec::new();
        let error = write_json_envelope(
            &mut written,
            &uris,
            inputs,
            &ExtractionConfig::default(),
            Some(out.path()),
        )
        .unwrap_err();

        assert!(error.to_string().contains("name collision"), "{error}");
        let envelope: serde_json::Value = serde_json::from_slice(&written).expect("stdout must stay valid JSON");
        let errors = envelope["errors"].as_array().unwrap();
        assert_eq!(errors.last().unwrap()["error_type"], "batch_failed");
        assert!(
            errors.last().unwrap()["message"]
                .as_str()
                .unwrap()
                .contains("name collision")
        );
        // Partial timings stay aligned with the inputs rather than being dropped.
        assert_eq!(envelope["per_file_ms"].as_array().unwrap().len(), BATCH);
        // Nothing was committed: the collision was found after earlier documents were staged.
        let left: Vec<_> = std::fs::read_dir(out.path()).unwrap().collect();
        assert!(left.is_empty(), "content files leaked after a failed batch: {left:?}");
    }

    #[test]
    fn a_successful_envelope_commits_every_staged_content_file() {
        let dir = tempdir().unwrap();
        let out = tempdir().unwrap();
        let (uris, inputs) = text_inputs(dir.path(), 3);

        let mut written = Vec::new();
        write_json_envelope(
            &mut written,
            &uris,
            inputs,
            &ExtractionConfig::default(),
            Some(out.path()),
        )
        .unwrap();

        let mut names: Vec<_> = std::fs::read_dir(out.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["doc00.md", "doc01.md", "doc02.md"]);
    }

    #[test]
    fn a_failed_commit_is_reported_inside_the_envelope() {
        let dir = tempdir().unwrap();
        let out = tempdir().unwrap();
        let (uris, inputs) = text_inputs(dir.path(), 2);
        let taken = out.path().join("doc00.md");
        let hook_target = taken.clone();
        super::super::batch::BEFORE_COMMIT.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                std::fs::write(&hook_target, "created meanwhile").unwrap();
            }));
        });

        let mut written = Vec::new();
        let result = write_json_envelope(
            &mut written,
            &uris,
            inputs,
            &ExtractionConfig::default(),
            Some(out.path()),
        );
        super::super::batch::BEFORE_COMMIT.with(|hook| *hook.borrow_mut() = None);

        assert!(result.is_err());
        let envelope: serde_json::Value = serde_json::from_slice(&written).unwrap();
        let errors = envelope["errors"].as_array().expect("failure is inside the envelope");
        assert_eq!(errors.last().unwrap()["error_type"], "batch_failed");
        assert_eq!(std::fs::read_to_string(&taken).unwrap(), "created meanwhile");
        let left: Vec<_> = std::fs::read_dir(out.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "nothing but the foreign file remains: {left:?}");
    }

    #[test]
    fn a_driver_failure_is_reported_instead_of_a_timing_gap() {
        let dir = tempdir().unwrap();
        let (uris, inputs) = text_inputs(dir.path(), 3);
        let config = ExtractionConfig {
            extraction_timeout_secs: u64::MAX,
            ..Default::default()
        };

        let mut written = Vec::new();
        let error = write_json_envelope(&mut written, &uris, inputs, &config, None).unwrap_err();

        let message = format!("{error:#}");
        assert!(!message.contains("omitted timing"), "{message}");
        let envelope: serde_json::Value = serde_json::from_slice(&written).expect("stdout must stay valid JSON");
        let errors = envelope["errors"].as_array().unwrap();
        let failure = errors.last().unwrap();
        assert_eq!(failure["error_type"], "batch_failed");
        assert!(
            !failure["message"].as_str().unwrap().contains("omitted timing"),
            "{failure}"
        );
        assert_eq!(envelope["per_file_ms"], serde_json::json!([null, null, null]));
    }

    fn doc_item(indices: &[usize]) -> ExtractionResult {
        ExtractionResult {
            results: indices
                .iter()
                .map(|index| {
                    let mut document = ExtractedDocument::default();
                    document.metadata.source = Some(xberg::SourceInfo {
                        index: *index as u64,
                        ..Default::default()
                    });
                    document
                })
                .collect(),
            ..Default::default()
        }
    }

    fn released_indices(items: &[ExtractionResult]) -> Vec<Vec<u64>> {
        items
            .iter()
            .map(|item| {
                item.results
                    .iter()
                    .map(|result| result.metadata.source.as_ref().unwrap().index)
                    .collect()
            })
            .collect()
    }

    #[test]
    fn discovered_documents_are_released_after_every_original_input() {
        // 17 inputs: the first recursive window holds inputs 0..16 and a document discovered
        // from them (numbered 17); input 16 arrives in the second window.
        let mut order = InputOrder::new(17);
        let first = order.push(doc_item(&(0..16).chain([17]).collect::<Vec<_>>()));
        assert_eq!(released_indices(&first), vec![(0..16).collect::<Vec<u64>>()]);
        let second = order.push(doc_item(&[16]));
        assert_eq!(released_indices(&second), vec![vec![16]]);
        assert_eq!(released_indices(&order.finish()), vec![vec![17]]);
    }

    #[test]
    fn discovered_errors_are_deferred_with_the_discovered_documents() {
        let mut order = InputOrder::new(2);
        let mut item = doc_item(&[0]);
        item.errors.push(ExtractionErrorItem {
            index: 2,
            code: 0,
            error_type: ExtractionErrorType::Other,
            source: "s".into(),
            message: "m".into(),
        });
        let released = order.push(item);
        assert_eq!(released.len(), 1);
        assert!(released[0].errors.is_empty());
        order.push(doc_item(&[1]));
        let rest = order.finish();
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].errors.len(), 1);
    }

    #[test]
    fn sparse_index_ranges_do_not_skip_uncovered_inputs() {
        let mut order = InputOrder::new(8);
        assert_eq!(released_indices(&order.push(doc_item(&[0, 5]))), vec![vec![0, 5]]);
        // Inputs 1..4 were not covered by the item above and must still release as they arrive.
        for index in 1..5 {
            assert_eq!(
                released_indices(&order.push(doc_item(&[index]))),
                vec![vec![index as u64]]
            );
        }
        assert!(order.held.is_empty() && order.unkeyed.is_empty());
    }

    #[test]
    fn a_slow_early_input_holds_back_every_later_result_until_it_arrives() {
        let mut order = InputOrder::new(200);
        for index in 1..150 {
            assert!(
                order.push(doc_item(&[index])).is_empty(),
                "input {index} jumped the queue"
            );
        }
        let released = released_indices(&order.push(doc_item(&[0])));
        assert_eq!(released.len(), 150);
        assert_eq!(released.concat(), (0..150).collect::<Vec<u64>>());
    }

    #[test]
    fn a_missing_input_is_released_in_order_at_finish() {
        let mut order = InputOrder::new(300);
        for index in 1..120 {
            assert!(order.push(doc_item(&[index])).is_empty());
        }
        assert_eq!(
            released_indices(&order.finish()).concat(),
            (1..120).collect::<Vec<u64>>()
        );
    }

    #[test]
    fn an_item_whose_start_is_already_held_keeps_its_place() {
        let mut order = InputOrder::new(6);
        assert!(order.push(doc_item(&[3, 4])).is_empty());
        assert!(order.push(doc_item(&[3])).is_empty());
        assert!(order.unkeyed.is_empty());
        let out = released_indices(&order.push(doc_item(&[0, 1, 2])));
        assert_eq!(out, vec![vec![0, 1, 2], vec![3, 4], vec![3]]);
    }

    #[test]
    fn an_item_overlapping_a_released_range_is_placed_by_its_uncovered_inputs() {
        let mut order = InputOrder::new(6);
        assert!(order.push(doc_item(&[5])).is_empty());
        // 2 is released with this item; the held item keyed 5 stays behind 3 and 4.
        assert_eq!(released_indices(&order.push(doc_item(&[0, 1, 2]))), vec![vec![0, 1, 2]]);
        assert!(order.push(doc_item(&[2, 4])).is_empty());
        assert_eq!(
            released_indices(&order.push(doc_item(&[3]))),
            vec![vec![3], vec![2, 4], vec![5]]
        );
        // Everything it names is already out: emitted at once rather than parked.
        assert_eq!(released_indices(&order.push(doc_item(&[1]))), vec![vec![1]]);
    }
}
