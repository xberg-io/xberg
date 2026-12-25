//! The batch extraction command and its result/timing aggregation.

use anyhow::{Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;
use tempfile::{NamedTempFile, TempPath};
use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, ExtractionErrorItem, ExtractionResult};

use crate::exit::{CliError, CliExit};
use crate::{WireFormat, output::BatchEnvelope};

use super::images::{image_file_name, namespace_batch_images, write_extracted_images};
use super::manifest::build_batch_inputs;
use super::runtime::block_on_extract_batch;

/// Execute batch extraction command with optional per-file configuration overrides
pub fn batch_command(
    uris: Vec<String>,
    file_configs_map: Option<std::collections::HashMap<String, serde_json::Value>>,
    config: ExtractionConfig,
    format: WireFormat,
    image_dir: Option<PathBuf>,
    output_dir: Option<PathBuf>,
    stream: bool,
) -> Result<()> {
    if stream {
        return super::stream::stream_batch(
            &uris,
            file_configs_map.as_ref(),
            &config,
            format,
            image_dir.as_deref(),
            output_dir.as_deref(),
        );
    }
    match format {
        WireFormat::Json => {
            let inputs = build_batch_inputs(&uris, file_configs_map.as_ref(), &config)?;
            if let Some(dir) = &output_dir {
                check_output_destinations(&uris, &inputs, &config, dir)?;
            }
            let input_count = inputs.len();
            super::stream::write_json_envelope(std::io::stdout(), &uris, inputs, &config, output_dir.as_deref())
                .with_context(|| format!("Failed to batch extract {input_count} inputs"))?;
        }
        WireFormat::Text => batch_text_output(
            &uris,
            file_configs_map.as_ref(),
            &config,
            image_dir.as_deref(),
            output_dir.as_deref(),
        )?,
        WireFormat::Toon => batch_toon_output(
            &uris,
            file_configs_map.as_ref(),
            &config,
            image_dir.as_deref(),
            output_dir.as_deref(),
        )?,
    }

    Ok(())
}

fn batch_text_output(
    uris: &[String],
    file_configs_map: Option<&std::collections::HashMap<String, serde_json::Value>>,
    config: &ExtractionConfig,
    image_dir: Option<&Path>,
    output_dir: Option<&Path>,
) -> Result<()> {
    let inputs = build_batch_inputs(uris, file_configs_map, config)?;
    refuse_binary_text_output(config, &inputs, output_dir.is_some())?;
    // Items are written as they finish (in input order), so peak memory is the inputs in flight
    // plus any out-of-order backlog rather than the whole batch.
    let input_count = inputs.len();
    super::stream::stream_text(uris, inputs, config, image_dir, output_dir, true)
        .with_context(|| format!("Failed to batch extract {input_count} inputs"))
}

#[expect(
    clippy::print_stdout,
    reason = "batch extraction results are the command's stdout result output"
)]
fn batch_toon_output(
    uris: &[String],
    file_configs_map: Option<&std::collections::HashMap<String, serde_json::Value>>,
    config: &ExtractionConfig,
    image_dir: Option<&Path>,
    output_dir: Option<&Path>,
) -> Result<()> {
    let total_t0 = Instant::now();
    let inputs = build_batch_inputs(uris, file_configs_map, config)?;
    if let Some(dir) = output_dir {
        check_output_destinations(uris, &inputs, config, dir)?;
    }
    let (mut output, per_file_ms) = run_json_batch_sync(inputs, config)?;
    let total_ms = total_t0.elapsed().as_secs_f64() * 1000.0;
    let image_prefixes: Vec<String> = output
        .results
        .iter_mut()
        .enumerate()
        .map(|(index, result)| namespace_batch_images(result, index + 1))
        .collect();
    if let Some(dir) = output_dir {
        write_batch_documents(uris, &output.results, config, dir)?;
    }
    let dir = image_dir.unwrap_or(Path::new("."));
    for (result, prefix) in output.results.iter().zip(&image_prefixes) {
        if let Some(images) = &result.images {
            write_extracted_images(images, dir, prefix)?;
        }
    }
    let envelope = BatchEnvelope {
        results: output.results,
        total_ms,
        per_file_ms,
        errors: output.errors,
    };
    println!(
        "{}",
        serde_toon::to_string(&envelope).context("Failed to serialize batch extraction results to TOON")?
    );
    let mut diagnostics = std::io::stderr().lock();
    write_batch_errors(&envelope.errors, &mut diagnostics).context("Failed to write batch errors")?;
    fail_batch_errors(envelope.errors.len(), envelope.results.len())?;
    Ok(())
}

/// The batch text output joins documents under headers, which a binary document cannot be.
pub(super) fn refuse_binary_text_output<'a>(
    config: &'a ExtractionConfig,
    inputs: &'a [ExtractInput],
    writes_files: bool,
) -> Result<()> {
    let per_file_binary_format = inputs.iter().find_map(|input| {
        let xberg::OutputFormat::Custom(name) = input.config.as_ref()?.output_format.as_ref()? else {
            return None;
        };
        (name == super::DOCX_CONTENT_FORMAT || name == super::PDF_CONTENT_FORMAT).then_some(name.as_str())
    });
    if let Some(binary_format) = super::requested_binary_format(config).or(per_file_binary_format)
        && !writes_files
    {
        return Err(CliError::tagged(
            CliExit::Usage,
            anyhow::anyhow!(
                "--content-format {binary_format} produces one binary document per file, which the text \
                 output cannot hold; use --format json, where each result's `content` is the \
                 base64-encoded {}",
                binary_format.to_uppercase()
            ),
        ));
    }
    Ok(())
}

fn write_batch_documents(
    uris: &[String],
    results: &[ExtractedDocument],
    config: &ExtractionConfig,
    output_dir: &Path,
) -> Result<()> {
    let mut files = ContentFiles::new(false);
    files.write(uris, results, config, output_dir)
}

/// Content files of a batch written under `--output-dir`.
///
/// Every destination of a call is validated before its first byte is written, and `seen` carries
/// across calls so a streamed batch detects collisions between windows. With `defer` set the files
/// are written to tempfile staging paths and only published by [`ContentFiles::commit`] without
/// replacing a file already there, so a collision or failure found late (a discovered document, a
/// driver error) leaves no content files behind, as the buffered writer guaranteed by checking
/// every destination before writing any.
pub(super) struct ContentFiles {
    seen: std::collections::HashSet<PathBuf>,
    defer: bool,
    /// Content files written but not yet committed.
    staged: Vec<Staged>,
    /// Extracted images staged the same way; unlike content they replace what is at their
    /// destination, as writing them directly always did, but only once the whole batch committed.
    staged_images: Vec<Staged>,
}

#[cfg(test)]
type CommitHook = std::cell::RefCell<Option<Box<dyn Fn()>>>;

#[cfg(test)]
thread_local! {
    /// Runs at the start of every commit on this thread, so a test can stage a race deterministically.
    pub(super) static BEFORE_COMMIT: CommitHook = const { std::cell::RefCell::new(None) };
    /// Runs after the staging ownership check, before images are published.
    pub(super) static AFTER_OWNERSHIP_CHECK: CommitHook = const { std::cell::RefCell::new(None) };
}

/// A staged file: the tempfile path this run created, the destination it is published to, and the
/// identity of the file created so commit and cleanup only touch their own.
struct Staged {
    /// The staged path, taken once it is persisted or discarded. Dropping it removes the file
    /// while it is still ours.
    staging: Option<TempPath>,
    destination: PathBuf,
    identity: Option<FileIdentity>,
}

impl Staged {
    fn staging_path(&self) -> Option<&Path> {
        self.staging.as_deref()
    }

    /// Whether the staged path is still the file this run created, not one another run put in its
    /// place. Fails closed: without a recorded identity, or when the file's identity cannot be
    /// read, the file is not treated as ours, so it is neither moved into place nor deleted.
    fn is_ours(&self) -> bool {
        self.is_ours_by(file_identity)
    }

    fn is_ours_by(&self, identify: impl Fn(&std::fs::Metadata) -> Option<FileIdentity>) -> bool {
        let Some(staging) = self.staging_path() else {
            return false;
        };
        match (self.identity, std::fs::symlink_metadata(staging)) {
            (Some(created), Ok(now)) => identify(&now) == Some(created),
            _ => false,
        }
    }

    /// Remove the published `destination`, but only if it is still the exact file this run
    /// published (same identity as the staged file); a successor's file is left alone.
    fn remove_published(&self) {
        let still_ours = match (self.identity, std::fs::symlink_metadata(&self.destination)) {
            (Some(created), Ok(now)) => file_identity(&now) == Some(created),
            _ => false,
        };
        if still_ours {
            let _ = std::fs::remove_file(&self.destination);
        }
    }

    /// Apply `permissions` to the staged file through an opened handle, after checking that the
    /// handle is the file this run created (a symlink swapped in at the path opens its target,
    /// whose identity differs, and is refused).
    fn set_staged_permissions(&self, permissions: std::fs::Permissions) -> std::io::Result<()> {
        let Some(staging) = self.staging_path() else {
            return Err(std::io::Error::other("staging file is gone"));
        };
        // Write-only: the staged file carries the destination's mode, which may deny reading.
        let file = std::fs::OpenOptions::new().write(true).open(staging)?;
        let identity = file_identity(&file.metadata()?);
        if self.identity.is_none() || identity != self.identity {
            return Err(std::io::Error::other("staging file was replaced"));
        }
        file.set_permissions(permissions)
    }

    /// Publish the staged file without replacing a file at the destination.
    fn persist_noclobber(&mut self) -> std::io::Result<()> {
        self.persist(false)
    }

    /// Publish the staged file, replacing a file at the destination.
    fn persist_replace(&mut self) -> std::io::Result<()> {
        self.persist(true)
    }

    fn persist(&mut self, replace: bool) -> std::io::Result<()> {
        let Some(staging) = self.staging.take() else {
            return Err(std::io::Error::other("staging file is gone"));
        };
        let outcome = if replace {
            staging.persist(&self.destination)
        } else {
            staging.persist_noclobber(&self.destination)
        };
        match outcome {
            Ok(()) => Ok(()),
            Err(tempfile::PathPersistError { error, path }) => {
                discard_temp_path(path, self.identity);
                Err(error)
            }
        }
    }

    /// Drop the staged file if it is still ours; a path another writer replaced or an unverifiable
    /// one is left alone.
    fn remove(&mut self) {
        if let Some(path) = self.staging.take() {
            discard_temp_path(path, self.identity);
        }
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        self.remove();
    }
}

/// Whether `path` is still the file this run created with `identity`, never trusting a path whose
/// identity is unavailable.
fn is_our_file(identity: Option<FileIdentity>, path: &Path) -> bool {
    match (identity, std::fs::symlink_metadata(path)) {
        (Some(created), Ok(now)) => file_identity(&now) == Some(created),
        _ => false,
    }
}

/// Clean up a temporary path this run staged, unless it is no longer the file this run created; a
/// foreign or unverifiable path is kept.
fn discard_temp_path(mut path: TempPath, identity: Option<FileIdentity>) {
    if !is_our_file(identity, &path) {
        path.disable_cleanup(true);
    }
    drop(path);
}

/// Device, inode and creation time of a file.
type FileIdentity = (u64, u64, Option<std::time::SystemTime>);

/// The creation time tells apart a file that took over the inode of a deleted one, which ext4 hands
/// out again at once. It is `None` where the filesystem does not record it.
#[cfg(unix)]
fn file_identity(metadata: &std::fs::Metadata) -> Option<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    Some((metadata.dev(), metadata.ino(), metadata.created().ok()))
}

/// Without inode numbers the file's creation time identifies it. Where the platform cannot report
/// one the identity is unavailable and ownership checks fail closed (the staging file is left alone).
#[cfg(not(unix))]
fn file_identity(metadata: &std::fs::Metadata) -> Option<FileIdentity> {
    Some((0, 0, Some(metadata.created().ok()?)))
}

/// A staging file still open for writing; finishing it closes the handle and yields the [`Staged`]
/// ownership record used by commit and cleanup.
struct Staging {
    file: Option<NamedTempFile>,
    destination: PathBuf,
    identity: Option<FileIdentity>,
}

impl Drop for Staging {
    fn drop(&mut self) {
        if let Some(file) = self.file.as_mut()
            && !is_our_file(self.identity, file.path())
        {
            file.disable_cleanup(true);
        }
    }
}

impl Staging {
    /// Create a new, short, uniquely named tempfile in `dir`, failing if the name is taken. The
    /// name does not derive from the destination, so a destination at the filesystem's name limit
    /// still stages.
    fn create(dir: &Path, destination: &Path) -> Result<Self> {
        let mut builder = tempfile::Builder::new();
        builder.prefix(".xb").suffix(".part");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // The mode a direct output write creates: 0666 narrowed by the process umask, not
            // tempfile's owner-only default.
            builder.permissions(std::fs::Permissions::from_mode(0o666));
        }
        let file = builder
            .tempfile_in(dir)
            .with_context(|| format!("Failed to create staging file in '{}'", dir.display()))?;
        let identity = file
            .as_file()
            .metadata()
            .ok()
            .and_then(|metadata| file_identity(&metadata));
        Ok(Self {
            file: Some(file),
            destination: destination.to_path_buf(),
            identity,
        })
    }

    #[cfg(test)]
    fn path(&self) -> &Path {
        self.file.as_ref().expect("staging file is open").path()
    }

    fn file_mut(&mut self) -> &mut std::fs::File {
        self.file.as_mut().expect("staging file is open").as_file_mut()
    }

    fn finish(mut self) -> Staged {
        let file = self.file.take().expect("staging file is open");
        Staged {
            staging: Some(file.into_temp_path()),
            destination: std::mem::take(&mut self.destination),
            identity: self.identity,
        }
    }
}

impl ContentFiles {
    pub(super) fn new(defer: bool) -> Self {
        Self {
            seen: std::collections::HashSet::new(),
            defer,
            staged: Vec::new(),
            staged_images: Vec::new(),
        }
    }

    /// Write extracted images. A deferred batch stages them, so an image is only put in place
    /// (replacing what is there) once the whole batch committed; otherwise a later rejection would
    /// leave images behind or overwrite existing ones.
    pub(super) fn write_images(
        &mut self,
        images: &[xberg::ExtractedImage],
        image_dir: &Path,
        prefix: &str,
    ) -> Result<()> {
        if !self.defer {
            return write_extracted_images(images, image_dir, prefix);
        }
        for image in images.iter().filter(|image| !image.data.is_empty()) {
            let destination = image_dir.join(image_file_name(prefix, image));
            // A rename would replace a symlink itself rather than write through it, as a direct
            // write does, so a symlinked destination is refused instead of silently swapped out.
            if std::fs::symlink_metadata(&destination).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
                anyhow::bail!(
                    "Refusing to replace image file '{}': it is a symbolic link",
                    destination.display()
                );
            }
            // The direct writer opened an existing image for writing, enforcing its permissions; a
            // rename would replace it even when this process cannot write it, so check that first.
            match std::fs::OpenOptions::new().write(true).open(&destination) {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("Refusing to replace image file '{}'", destination.display()));
                }
            }
            // The staging file removes itself if permission setup or writing fails; it is
            // registered only once fully written.
            let mut staging = Staging::create(image_dir, &destination)?;
            // The staged file is created with the umask's mode; publishing it over an existing
            // image would loosen that image's permissions, so it takes the destination's instead.
            match std::fs::metadata(&destination) {
                Ok(existing) => staging
                    .file_mut()
                    .set_permissions(existing.permissions())
                    .with_context(|| {
                        format!(
                            "Failed to preserve permissions of image file '{}'",
                            destination.display()
                        )
                    })?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("Failed to inspect image file '{}'", destination.display()));
                }
            }
            staging
                .file_mut()
                .write_all(&image.data)
                .with_context(|| format!("Failed to write image file '{}'", destination.display()))?;
            self.staged_images.push(staging.finish());
        }
        Ok(())
    }

    pub(super) fn write(
        &mut self,
        uris: &[String],
        results: &[ExtractedDocument],
        config: &ExtractionConfig,
        output_dir: &Path,
    ) -> Result<()> {
        let mut destinations = Vec::with_capacity(results.len());
        let mut claimed = std::collections::HashSet::with_capacity(results.len());
        for result in results {
            let source_index = result
                .metadata
                .source
                .as_ref()
                .and_then(|source| usize::try_from(source.index).ok())
                .context("Batch extraction result has no valid source_index for file output")?;
            let stem = output_stem(uris, source_index)?;
            let extension = content_extension(result, config);
            let destination = output_dir.join(format!("{stem}.{extension}"));
            if self.seen.contains(&destination) || claimed.contains(&destination) {
                anyhow::bail!(
                    "Batch output name collision for '{}'; rename the inputs so each output name is unique",
                    destination.display()
                );
            }
            if destination.exists() {
                anyhow::bail!("Output file already exists: '{}'", destination.display());
            }
            claimed.insert(destination.clone());
            destinations.push(destination);
        }
        self.seen.extend(claimed);

        for (result, destination) in results.iter().zip(destinations) {
            let binary_format = result
                .metadata
                .output_format
                .as_deref()
                .filter(|name| *name == super::DOCX_CONTENT_FORMAT || *name == super::PDF_CONTENT_FORMAT);
            if self.defer {
                let dir = destination.parent().unwrap_or(Path::new("."));
                let bytes = super::document_bytes(result, binary_format)?;
                let mut staging = Staging::create(dir, &destination)?;
                staging
                    .file_mut()
                    .write_all(&bytes)
                    .with_context(|| format!("Failed to write output file '{}'", destination.display()))?;
                self.staged.push(staging.finish());
            } else {
                super::write_document_file(result, binary_format, &destination)?;
            }
        }
        Ok(())
    }

    /// Publish every staged file. Fails, leaving nothing behind, if a destination appeared since
    /// it was validated, including one created while the files are being published: nothing
    /// already at a destination is ever replaced.
    pub(super) fn commit(&mut self) -> Result<()> {
        #[cfg(test)]
        BEFORE_COMMIT.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
        if let Some(staged) = self.staged.iter().find(|staged| staged.destination.exists()) {
            anyhow::bail!("Output file already exists: '{}'", staged.destination.display());
        }
        if let Some(foreign) = self
            .staged
            .iter()
            .chain(&self.staged_images)
            .find(|staged| !staged.is_ours())
        {
            let staging = foreign
                .staging_path()
                .map_or_else(|| "<missing>".to_string(), |path| path.display().to_string());
            self.discard();
            anyhow::bail!("Staging file '{}' was removed or replaced while the batch ran", staging);
        }
        let mut staged = std::mem::take(&mut self.staged);
        let mut images = std::mem::take(&mut self.staged_images);
        #[cfg(test)]
        AFTER_OWNERSHIP_CHECK.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
        publish_contents(&mut staged, &mut images)?;
        publish_images(&staged, &mut images)
    }

    /// Remove every file staged but not committed.
    pub(super) fn discard(&mut self) {
        for mut item in std::mem::take(&mut self.staged)
            .into_iter()
            .chain(std::mem::take(&mut self.staged_images))
        {
            item.remove();
        }
    }
}

/// Publish staged content files without replacing an existing destination, rolling back already
/// published files and cleaning up every staging file when one fails.
fn publish_contents(staged: &mut [Staged], images: &mut [Staged]) -> Result<()> {
    for position in 0..staged.len() {
        let Err(error) = staged[position].persist_noclobber() else {
            continue;
        };
        for item in &mut staged[position..] {
            item.remove();
        }
        for item in images {
            item.remove();
        }
        for item in &staged[..position] {
            item.remove_published();
        }
        return Err(error).with_context(|| {
            format!(
                "Failed to write output file '{}'",
                staged[position].destination.display()
            )
        });
    }
    Ok(())
}

/// Publish staged images, replacing existing destinations, and roll back content files when one
/// fails.
fn publish_images(staged: &[Staged], images: &mut [Staged]) -> Result<()> {
    for position in 0..images.len() {
        // The destination's mode may have changed since the image was staged; carry its current
        // mode over so publishing does not restore a stale one.
        let published = match std::fs::metadata(&images[position].destination) {
            // Through a freshly opened handle whose identity is verified to be the staged file:
            // a pathname chmod could follow a symlink swapped in since the ownership check, and
            // handles are not kept open across the batch (one per image would exhaust fds).
            Ok(existing) => images[position].set_staged_permissions(existing.permissions()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
        .and_then(|()| images[position].persist_replace());
        if let Err(error) = published {
            for item in &mut images[position..] {
                item.remove();
            }
            // Images published before this failure stay replaced (a rename over an existing
            // image cannot be undone without a backup); only the content files are rolled back.
            for item in staged {
                item.remove_published();
            }
            return Err(error).with_context(|| {
                format!(
                    "Failed to write image file '{}'",
                    images[position].destination.display()
                )
            });
        }
    }
    Ok(())
}

impl Drop for ContentFiles {
    fn drop(&mut self) {
        self.discard();
    }
}

fn output_format_name(format: &xberg::OutputFormat) -> &str {
    match format {
        xberg::OutputFormat::Plain => "plain",
        xberg::OutputFormat::Markdown => "markdown",
        xberg::OutputFormat::Djot => "djot",
        xberg::OutputFormat::Html => "html",
        xberg::OutputFormat::Json => "json",
        xberg::OutputFormat::DocTags => "doctags",
        xberg::OutputFormat::Custom(name)
            if name == super::DOCX_CONTENT_FORMAT || name == super::PDF_CONTENT_FORMAT =>
        {
            name.as_str()
        }
        xberg::OutputFormat::Custom(_) => "plain",
    }
}

fn extension_for_format(format: &str) -> &'static str {
    match format {
        "markdown" => "md",
        "djot" => "dj",
        "html" => "html",
        "json" => "json",
        "doctags" => "doctags",
        "docx" => "docx",
        "pdf" => "pdf",
        _ => "txt",
    }
}

fn content_extension(result: &ExtractedDocument, config: &ExtractionConfig) -> &'static str {
    let format = result
        .metadata
        .output_format
        .as_deref()
        .unwrap_or_else(|| output_format_name(&config.output_format));
    extension_for_format(format)
}

fn output_stem(uris: &[String], index: usize) -> Result<std::borrow::Cow<'_, str>> {
    match uris.get(index) {
        Some(uri) => Path::new(uri)
            .file_stem()
            .and_then(|value| value.to_str())
            .filter(|value| !value.is_empty())
            .map(std::borrow::Cow::Borrowed)
            .with_context(|| format!("Cannot derive a safe output name from input '{uri}'")),
        // Past the input list: a URL discovered by following links, numbered after the inputs.
        None => Ok(std::borrow::Cow::Owned(format!("discovered-{index}"))),
    }
}

/// Reject, before anything is extracted or written, two inputs that would write the same
/// `--output-dir` file, and a destination that already exists. The extension is predicted
/// from each input's `output_format` (else the batch's); the writer re-checks the real names, which
/// also covers documents found by following links.
///
/// The check is made for every input, including one that later fails to extract: a stale file at the
/// predicted name of a failing input, or two inputs sharing a name of which one fails, ends the
/// batch before any work is done instead of surfacing as a late error (an existing destination of a
/// successful input aborted the batch after all extraction before). Only an input whose name cannot
/// be derived at all is skipped here.
pub(super) fn check_output_destinations(
    uris: &[String],
    inputs: &[ExtractInput],
    config: &ExtractionConfig,
    output_dir: &Path,
) -> Result<()> {
    let mut seen = std::collections::HashSet::with_capacity(inputs.len());
    for (index, input) in inputs.iter().enumerate() {
        let format = input
            .config
            .as_ref()
            .and_then(|file| file.output_format.as_ref())
            .unwrap_or(&config.output_format);
        // An input with no usable name cannot be predicted; if it still yields a document the
        // writer rejects it, and if it fails it stays a per-input error instead of ending the batch.
        let Ok(stem) = output_stem(uris, index) else {
            continue;
        };
        let destination = output_dir.join(format!("{stem}.{}", extension_for_format(output_format_name(format))));
        if !seen.insert(destination.clone()) {
            anyhow::bail!(
                "Batch output name collision for '{}'; rename the inputs so each output name is unique",
                destination.display()
            );
        }
        if destination.exists() {
            anyhow::bail!("Output file already exists: '{}'", destination.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod binary_output_tests {
    use super::*;
    use xberg::{ExtractInput, FileExtractionConfig, OutputFormat};

    #[test]
    fn output_destinations_reject_colliding_stems_before_any_extraction() {
        let inputs = vec![ExtractInput::default(), ExtractInput::default()];
        let uris = vec!["a/report.pdf".to_string(), "b/report.docx".to_string()];
        let dir = std::env::temp_dir().join("xberg-collision-test-nonexistent");
        let error = check_output_destinations(&uris, &inputs, &ExtractionConfig::default(), &dir)
            .expect_err("same stem and format collide");
        assert!(error.to_string().contains("name collision"), "{error}");
    }

    #[test]
    fn output_destinations_skip_an_input_with_no_usable_name() {
        let inputs = vec![ExtractInput::default(), ExtractInput::default()];
        let uris = vec!["..".to_string(), "a/report.pdf".to_string()];
        let dir = std::env::temp_dir().join("xberg-collision-test-nonexistent");
        check_output_destinations(&uris, &inputs, &ExtractionConfig::default(), &dir)
            .expect("an unnamed input is a per-input matter, not a reason to end the batch");
    }

    #[test]
    fn publishing_a_staged_file_never_replaces_an_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("a.md");
        let mut staging = Staging::create(dir.path(), &destination).unwrap();
        staging.file_mut().write_all(b"new").unwrap();
        let mut staged = staging.finish();
        let staging_path = staged.staging_path().unwrap().to_path_buf();
        std::fs::write(&destination, "created meanwhile").unwrap();

        let error = staged.persist_noclobber().unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&destination).unwrap(), "created meanwhile");
        assert!(
            !staging_path.exists(),
            "the staging file is cleaned up after a failed publish"
        );
        assert!(staged.staging_path().is_none());

        let mut staging = Staging::create(dir.path(), &destination).unwrap();
        staging.file_mut().write_all(b"new").unwrap();
        let mut staged = staging.finish();
        let staging_path = staged.staging_path().unwrap().to_path_buf();
        std::fs::remove_file(&destination).unwrap();
        staged.persist_noclobber().unwrap();
        assert_eq!(std::fs::read_to_string(&destination).unwrap(), "new");
        assert!(!staging_path.exists());
    }

    fn document(content: &str) -> ExtractedDocument {
        let mut document = ExtractedDocument::default();
        document.content = content.to_string();
        document
    }

    fn indexed(mut document: ExtractedDocument, index: u64) -> ExtractedDocument {
        document.metadata.source = Some(xberg::SourceInfo {
            index,
            ..Default::default()
        });
        document
    }

    #[test]
    fn a_destination_at_the_name_limit_still_stages_and_commits() {
        let dir = tempfile::tempdir().unwrap();
        let name = format!("{}.txt", "a".repeat(240));
        let uris = vec![name.clone()];
        let config = ExtractionConfig {
            output_format: xberg::OutputFormat::Plain,
            ..Default::default()
        };
        let results = vec![indexed(document("x"), 0)];
        let mut files = ContentFiles::new(true);
        files.write(&uris, &results, &config, dir.path()).unwrap();
        files.commit().unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join(format!("{}.txt", "a".repeat(240)))).unwrap(),
            "x"
        );
    }

    #[cfg(unix)]
    #[test]
    fn deferred_content_keeps_the_permissions_of_a_direct_write() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let config = ExtractionConfig {
            output_format: xberg::OutputFormat::Plain,
            ..Default::default()
        };
        let direct_uris = vec!["direct.txt".to_string()];
        let deferred_uris = vec!["deferred.txt".to_string()];
        ContentFiles::new(false)
            .write(&direct_uris, &[indexed(document("direct"), 0)], &config, dir.path())
            .unwrap();
        let mut files = ContentFiles::new(true);
        files
            .write(&deferred_uris, &[indexed(document("deferred"), 0)], &config, dir.path())
            .unwrap();
        files.commit().unwrap();

        let direct = std::fs::metadata(dir.path().join("direct.txt")).unwrap().permissions();
        let deferred = std::fs::metadata(dir.path().join("deferred.txt"))
            .unwrap()
            .permissions();
        assert_eq!(deferred.mode() & 0o777, direct.mode() & 0o777);
    }

    #[test]
    fn a_commit_conflict_rolls_back_published_files_and_cleans_staging() {
        let dir = tempfile::tempdir().unwrap();
        let uris = vec!["one.txt".to_string(), "two.txt".to_string()];
        let config = ExtractionConfig {
            output_format: xberg::OutputFormat::Plain,
            ..Default::default()
        };
        let results = vec![indexed(document("one"), 0), indexed(document("two"), 1)];
        let mut files = ContentFiles::new(true);
        files.write(&uris, &results, &config, dir.path()).unwrap();
        let conflict = dir.path().join("two.txt");
        AFTER_OWNERSHIP_CHECK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                std::fs::write(&conflict, "created meanwhile").unwrap();
            }));
        });
        let committed = files.commit();
        AFTER_OWNERSHIP_CHECK.with(|hook| *hook.borrow_mut() = None);

        let error = committed.unwrap_err();

        assert!(error.to_string().contains("Failed to write output file"), "{error}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("two.txt")).unwrap(),
            "created meanwhile"
        );
        assert!(
            !dir.path().join("one.txt").exists(),
            "the earlier published file is rolled back"
        );
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("two.txt")]);
    }

    #[test]
    fn ownership_fails_closed_when_identity_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("a.md");
        let staged = Staging::create(dir.path(), &destination).unwrap().finish();
        let staging = staged.staging_path().unwrap().to_path_buf();
        assert!(staged.is_ours_by(file_identity) == staged.identity.is_some());
        // The identity of the live file cannot be read: not ours, though the file exists.
        assert!(!staged.is_ours_by(|_| None));
        drop(staged);
        assert!(!staging.exists());
        // No identity was recorded at creation: not ours either.
        let mut unrecorded = Staging::create(dir.path(), &destination).unwrap();
        unrecorded.identity = None;
        let mut unrecorded = unrecorded.finish();
        let staging = unrecorded.staging_path().unwrap().to_path_buf();
        assert!(staging.exists());
        assert!(!unrecorded.is_ours());
        unrecorded.remove();
        assert!(unrecorded.staging_path().is_none());
        assert!(staging.exists(), "an unverifiable file is never deleted");
    }

    // Replacing the file needs a verifiable identity of the replacement; inode numbers are Unix-only.
    #[cfg(unix)]
    #[test]
    fn a_foreign_file_at_a_staging_name_is_never_removed() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("a.md");
        let staged = Staging::create(dir.path(), &destination).unwrap().finish();
        let staging = staged.staging_path().unwrap().to_path_buf();
        // Another run replaced our staging file; ours is no longer there to own.
        std::fs::remove_file(&staging).unwrap();
        // The new file may get the freed inode; creation times advance in steps of a few milliseconds.
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(&staging, "theirs").unwrap();
        let mut files = ContentFiles::new(true);
        files.staged.push(staged);

        let error = files.commit().unwrap_err();

        assert!(error.to_string().contains("replaced"), "{error}");
        assert_eq!(std::fs::read_to_string(&staging).unwrap(), "theirs");
        assert!(!destination.exists());
    }

    #[test]
    fn staging_names_are_unique_and_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("a.md");
        let first = Staging::create(dir.path(), &destination).unwrap();
        let second = Staging::create(dir.path(), &destination).unwrap();
        assert_ne!(first.path(), second.path());
        assert!(first.path().file_name().unwrap().len() < 64);
        assert!(first.path().exists());
        assert!(second.path().exists());
    }

    #[test]
    fn staged_images_replace_only_after_the_batch_commits() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("image_0.png");
        std::fs::write(&existing, "old").unwrap();
        let image = xberg::ExtractedImage {
            data: bytes::Bytes::from_static(b"new"),
            format: "png".into(),
            image_index: 0,
            ..Default::default()
        };
        let mut files = ContentFiles::new(true);
        files
            .write_images(std::slice::from_ref(&image), dir.path(), "")
            .unwrap();
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "old");
        drop(files);
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "old");
        let leftovers = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(leftovers, 1, "a rejected batch leaves no staged image");

        let mut files = ContentFiles::new(true);
        files
            .write_images(std::slice::from_ref(&image), dir.path(), "")
            .unwrap();
        files.commit().unwrap();
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_image_destination_is_refused_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.bin");
        std::fs::write(&target, "keep").unwrap();
        let link = dir.path().join("image_0.png");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let image = xberg::ExtractedImage {
            data: bytes::Bytes::from_static(b"new"),
            format: "png".into(),
            image_index: 0,
            ..Default::default()
        };
        let mut files = ContentFiles::new(true);
        let error = files
            .write_images(std::slice::from_ref(&image), dir.path(), "")
            .unwrap_err();
        assert!(error.to_string().contains("symbolic link"), "{error}");
        drop(files);
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    }

    #[cfg(unix)]
    #[test]
    fn replacing_an_image_keeps_its_restrictive_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("image_0.png");
        std::fs::write(&existing, "old").unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o600)).unwrap();
        let image = xberg::ExtractedImage {
            data: bytes::Bytes::from_static(b"new"),
            format: "png".into(),
            image_index: 0,
            ..Default::default()
        };
        let mut files = ContentFiles::new(true);
        files
            .write_images(std::slice::from_ref(&image), dir.path(), "")
            .unwrap();
        files.commit().unwrap();
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "new");
        let mode = std::fs::metadata(&existing).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn replacing_an_image_uses_the_permissions_the_destination_has_at_commit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("image_0.png");
        std::fs::write(&existing, "old").unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o644)).unwrap();
        let image = xberg::ExtractedImage {
            data: bytes::Bytes::from_static(b"new"),
            format: "png".into(),
            image_index: 0,
            ..Default::default()
        };
        let mut files = ContentFiles::new(true);
        files
            .write_images(std::slice::from_ref(&image), dir.path(), "")
            .unwrap();
        let restricted = existing.clone();
        BEFORE_COMMIT.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                std::fs::set_permissions(&restricted, std::fs::Permissions::from_mode(0o600)).unwrap();
            }));
        });
        let committed = files.commit();
        BEFORE_COMMIT.with(|hook| *hook.borrow_mut() = None);
        committed.unwrap();
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "new");
        let mode = std::fs::metadata(&existing).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn replacing_a_write_only_image_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("image_0.png");
        std::fs::write(&existing, "old").unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o200)).unwrap();
        let image = xberg::ExtractedImage {
            data: bytes::Bytes::from_static(b"new"),
            format: "png".into(),
            image_index: 0,
            ..Default::default()
        };
        let mut files = ContentFiles::new(true);
        files
            .write_images(std::slice::from_ref(&image), dir.path(), "")
            .unwrap();
        files.commit().unwrap();
        let mode = std::fs::metadata(&existing).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o200);
    }

    #[cfg(unix)]
    #[test]
    fn a_staging_file_swapped_for_a_symlink_never_redirects_the_permission_change() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("image_0.png");
        std::fs::write(&existing, "old").unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o644)).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let private = outside.path().join("private.txt");
        std::fs::write(&private, "secret").unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o600)).unwrap();
        let image = xberg::ExtractedImage {
            data: bytes::Bytes::from_static(b"new"),
            format: "png".into(),
            image_index: 0,
            ..Default::default()
        };
        let mut files = ContentFiles::new(true);
        files
            .write_images(std::slice::from_ref(&image), dir.path(), "")
            .unwrap();
        let staging_dir = dir.path().to_path_buf();
        let target = private.clone();
        AFTER_OWNERSHIP_CHECK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let staging = std::fs::read_dir(&staging_dir)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|path| path.extension().is_some_and(|ext| ext == "part"))
                    .unwrap();
                std::fs::remove_file(&staging).unwrap();
                std::os::unix::fs::symlink(&target, &staging).unwrap();
            }));
        });
        let committed = files.commit();
        AFTER_OWNERSHIP_CHECK.with(|hook| *hook.borrow_mut() = None);
        let _ = committed;
        let mode = std::fs::metadata(&private).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the swapped-in symlink's target must keep its permissions");
    }

    #[test]
    fn output_destinations_allow_same_stem_with_different_formats() {
        let with_format = |format| ExtractInput {
            config: Some(FileExtractionConfig {
                output_format: Some(format),
                ..Default::default()
            }),
            ..Default::default()
        };
        let inputs = vec![with_format(OutputFormat::Markdown), with_format(OutputFormat::Html)];
        let uris = vec!["a/report.pdf".to_string(), "b/report.docx".to_string()];
        let dir = std::env::temp_dir().join("xberg-collision-test-nonexistent");
        check_output_destinations(&uris, &inputs, &ExtractionConfig::default(), &dir).expect("distinct extensions");
    }

    #[test]
    fn batch_text_output_rejects_a_per_file_docx_override() {
        let inputs = vec![ExtractInput {
            config: Some(FileExtractionConfig {
                output_format: Some(OutputFormat::Custom(super::super::DOCX_CONTENT_FORMAT.to_string())),
                ..Default::default()
            }),
            ..Default::default()
        }];

        let error = refuse_binary_text_output(&ExtractionConfig::default(), &inputs, false)
            .expect_err("a per-file DOCX result cannot be joined into text output");
        assert!(error.to_string().contains("--format json"), "{error}");
    }

    #[test]
    fn batch_text_output_rejects_a_per_file_pdf_override() {
        let inputs = vec![ExtractInput {
            config: Some(FileExtractionConfig {
                output_format: Some(OutputFormat::Custom(super::super::PDF_CONTENT_FORMAT.to_string())),
                ..Default::default()
            }),
            ..Default::default()
        }];

        let error = refuse_binary_text_output(&ExtractionConfig::default(), &inputs, false)
            .expect_err("a per-file PDF result cannot be joined into text output");
        assert!(error.to_string().contains("--format json"), "{error}");
    }

    #[test]
    fn batch_text_output_accepts_binary_content_when_each_result_is_written_to_a_file() {
        let config = ExtractionConfig {
            output_format: OutputFormat::Custom(super::super::PDF_CONTENT_FORMAT.to_string()),
            ..Default::default()
        };

        refuse_binary_text_output(&config, &[], true).expect("file output can hold one binary document per result");
    }
}

/// Return one timing per input, keyed by the core engine's `metadata.source.index`.
///
/// A source can yield multiple documents (for example, recursive URL extraction).
/// The first result carrying a source index defines that input's timing; later
/// results for the same source do not replace it. Results without a source index
/// are auxiliary and do not add entries to this input-aligned vector.
pub(super) fn batch_per_file_timings(
    results: &[ExtractedDocument],
    errors: &[ExtractionErrorItem],
    input_count: usize,
) -> Result<Vec<Option<f64>>> {
    let mut timings = vec![None; input_count];
    let mut failed_inputs = vec![false; input_count];
    for error in errors {
        let failed = failed_inputs
            .get_mut(error.index)
            .with_context(|| format!("Batch extraction returned invalid error index {}", error.index))?;
        *failed = true;
    }
    for result in results {
        let Some(source) = result.metadata.source.as_ref() else {
            continue;
        };
        let source_index =
            usize::try_from(source.index).context("Batch extraction result has an invalid source_index")?;
        let slot = timings
            .get_mut(source_index)
            .with_context(|| format!("Batch extraction returned invalid source index {source_index}"))?;
        if slot.is_some() {
            continue;
        }
        let timing = result
            .metadata
            .extraction_duration_ms
            .context("Batch extraction result is missing extraction_duration_ms")? as f64;
        *slot = Some(timing);
    }

    timings
        .into_iter()
        .enumerate()
        .map(|(index, timing)| {
            if timing.is_some() || failed_inputs[index] {
                Ok(timing)
            } else {
                anyhow::bail!("Batch extraction omitted timing for input {index}")
            }
        })
        .collect()
}

fn run_json_batch_sync(
    inputs: Vec<ExtractInput>,
    config: &ExtractionConfig,
) -> Result<(ExtractionResult, Vec<Option<f64>>)> {
    let input_count = inputs.len();
    // See `run_batch_sync` above: describe the attempted operation, not a guessed diagnosis.
    let output = block_on_extract_batch(inputs, config)
        .with_context(|| format!("Failed to batch extract {input_count} inputs"))?;
    let per_file_ms = batch_per_file_timings(&output.results, &output.errors, input_count)?;
    Ok((output, per_file_ms))
}

pub(super) fn write_batch_errors<W: Write>(errors: &[ExtractionErrorItem], out: &mut W) -> std::io::Result<()> {
    for error in errors {
        writeln!(
            out,
            "error [input {}: {:?}]: {:?}",
            error.index, error.source, error.message
        )?;
    }
    Ok(())
}

/// Fail a batch that had errors. It is a partial failure when it also produced a result.
pub(super) fn fail_batch_errors(error_count: usize, succeeded: usize) -> Result<()> {
    if error_count == 0 {
        return Ok(());
    }
    let code = if succeeded > 0 {
        CliExit::PartialBatch
    } else {
        CliExit::Failure
    };
    Err(CliError::tagged(
        code,
        anyhow::anyhow!("Batch extraction completed with {error_count} error(s)."),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn should_report_a_partial_batch_only_when_a_result_was_produced() {
        let code = |errors, succeeded| {
            fail_batch_errors(errors, succeeded)
                .err()
                .map(|error| crate::exit::exit_code(&error))
        };

        assert_eq!(code(0, 2), None);
        assert_eq!(code(1, 1), Some(CliExit::PartialBatch));
        assert_eq!(code(2, 0), Some(CliExit::Failure));
    }

    #[derive(Default)]
    struct CountingWriter {
        bytes: Vec<u8>,
        writes: usize,
    }

    impl Write for CountingWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.writes += 1;
            self.bytes.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Blank the wall-clock numbers (`total_ms`, `extraction_duration_ms`, the `per_file_ms`
    /// entries) so the rest of the pretty-printed text can be compared byte for byte.
    fn normalise_timings(text: &str) -> String {
        let mut in_per_file = false;
        let mut out = String::new();
        for line in text.lines() {
            let trimmed = line.trim_start();
            let indent = &line[..line.len() - trimmed.len()];
            let comma = if trimmed.ends_with(',') { "," } else { "" };
            if trimmed.starts_with("\"per_file_ms\": [") {
                in_per_file = true;
                out.push_str(line);
            } else if in_per_file && trimmed.starts_with(']') {
                in_per_file = false;
                out.push_str(line);
            } else if in_per_file {
                out.push_str(&format!("{indent}0{comma}"));
            } else if trimmed.starts_with("\"total_ms\": ") {
                out.push_str(&format!("{indent}\"total_ms\": 0{comma}"));
            } else if trimmed.starts_with("\"extraction_duration_ms\": ") {
                out.push_str(&format!("{indent}\"extraction_duration_ms\": 0{comma}"));
            } else {
                out.push_str(line);
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn streamed_json_envelope_is_byte_identical_to_the_buffered_envelope() {
        let dir = tempdir().unwrap();
        let mut uris: Vec<String> = (0..12)
            .map(|index| {
                let path = dir.path().join(format!("doc{index:02}.txt"));
                std::fs::write(&path, format!("document {index}")).unwrap();
                path.display().to_string()
            })
            .collect();
        uris.push(dir.path().join("missing.txt").display().to_string());
        let config = ExtractionConfig::default();

        let (output, per_file_ms) =
            run_json_batch_sync(build_batch_inputs(&uris, None, &config).unwrap(), &config).unwrap();
        let envelope = BatchEnvelope {
            results: output.results,
            total_ms: 0.0,
            per_file_ms,
            errors: output.errors,
        };
        let mut expected = serde_json::to_vec_pretty(&envelope).unwrap();
        expected.push(b'\n');

        let mut sink = CountingWriter::default();
        let outcome = super::super::stream::write_json_envelope(
            &mut sink,
            &uris,
            build_batch_inputs(&uris, None, &config).unwrap(),
            &config,
            None,
        );
        let error = outcome.expect_err("the missing input must still fail the command");
        assert_eq!(crate::exit::exit_code(&error), CliExit::PartialBatch);
        // Serialised through a BufWriter: far fewer writes than one per token.
        assert!(
            sink.writes <= sink.bytes.len() / 8192 + 2,
            "{} writes for {} bytes",
            sink.writes,
            sink.bytes.len()
        );
        let text = String::from_utf8(sink.bytes).unwrap();
        assert!(text.ends_with("}\n"));
        assert!(
            expected.iter().filter(|&&b| b == b'\n').count() > 20,
            "fixture must span many lines"
        );

        // Wall-clock fields differ run to run; everything else must match byte for byte.
        assert_eq!(
            normalise_timings(&text),
            normalise_timings(&String::from_utf8(expected).unwrap())
        );
        let actual: serde_json::Value = serde_json::from_str(&text).unwrap();
        let keys: Vec<_> = actual.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["results", "total_ms", "per_file_ms", "errors"]);
        let order: Vec<_> = text
            .lines()
            .filter(|line| line.starts_with("  \"") && line.ends_with('['))
            .collect();
        assert_eq!(
            order,
            ["  \"results\": [", "  \"per_file_ms\": [", "  \"errors\": ["],
            "top-level arrays must keep the buffered order"
        );
    }

    fn timed_batch_result(source_index: Option<u64>, duration_ms: Option<u64>) -> ExtractedDocument {
        let mut result = ExtractedDocument::default();
        result.metadata.source = source_index.map(|index| xberg::SourceInfo {
            index,
            ..Default::default()
        });
        result.metadata.extraction_duration_ms = duration_ms;
        result
    }

    #[test]
    fn json_batch_extracts_in_input_order_with_one_timing_per_input() {
        let dir = tempdir().unwrap();
        let first = dir.path().join("first.txt");
        let second = dir.path().join("second.txt");
        std::fs::write(&first, "first document").unwrap();
        std::fs::write(&second, "second document").unwrap();
        let uris = vec![first.display().to_string(), second.display().to_string()];
        let inputs = build_batch_inputs(&uris, None, &ExtractionConfig::default()).unwrap();
        let config = ExtractionConfig {
            max_concurrent_extractions: Some(2),
            ..ExtractionConfig::default()
        };

        let (output, per_file_ms) = run_json_batch_sync(inputs, &config).unwrap();
        let results = output.results;

        assert_eq!(results.len(), uris.len());
        assert_eq!(per_file_ms.len(), uris.len());
        assert!(
            per_file_ms
                .iter()
                .all(|elapsed_ms| elapsed_ms.is_some_and(|value| value >= 0.0))
        );
        let source_indices: Vec<u64> = results
            .iter()
            .map(|result| result.metadata.source.as_ref().unwrap().index)
            .collect();
        assert_eq!(source_indices, vec![0, 1]);

        let mut reordered_results = results.clone();
        reordered_results[0].metadata.extraction_duration_ms = Some(11);
        reordered_results[1].metadata.extraction_duration_ms = Some(22);
        reordered_results.reverse();
        assert_eq!(
            batch_per_file_timings(&reordered_results, &[], 2).unwrap(),
            vec![Some(11.0), Some(22.0)]
        );

        let contents: Vec<String> = results.into_iter().map(|result| result.content).collect();
        assert_eq!(contents, vec!["first document\n", "second document\n"]);
    }

    #[test]
    fn batch_per_file_timings_accepts_empty_batch() {
        assert_eq!(batch_per_file_timings(&[], &[], 0).unwrap(), Vec::<Option<f64>>::new());
    }

    #[test]
    fn batch_per_file_timings_rejects_missing_source_index() {
        let error = batch_per_file_timings(&[timed_batch_result(None, Some(1))], &[], 1).unwrap_err();
        assert!(error.to_string().contains("omitted timing for input 0"));
    }

    #[test]
    fn batch_per_file_timings_rejects_invalid_source_index() {
        let error = batch_per_file_timings(&[timed_batch_result(Some(u64::MAX), Some(1))], &[], 1).unwrap_err();
        assert!(error.to_string().contains("invalid source"));
    }

    #[test]
    fn batch_per_file_timings_rejects_out_of_range_source_index() {
        let error = batch_per_file_timings(&[timed_batch_result(Some(2), Some(1))], &[], 1).unwrap_err();
        assert!(error.to_string().contains("invalid source index 2"));
    }

    #[test]
    fn batch_per_file_timings_rejects_missing_duration() {
        let error = batch_per_file_timings(&[timed_batch_result(Some(0), None)], &[], 1).unwrap_err();
        assert!(error.to_string().contains("missing extraction_duration_ms"));
    }

    #[test]
    fn batch_per_file_timings_uses_first_result_for_each_source() {
        let results = vec![
            timed_batch_result(Some(1), Some(30)),
            timed_batch_result(Some(0), Some(10)),
            timed_batch_result(Some(0), None),
            timed_batch_result(None, None),
        ];

        assert_eq!(
            batch_per_file_timings(&results, &[], 2).unwrap(),
            vec![Some(10.0), Some(30.0)]
        );
    }

    #[test]
    fn json_batch_preserves_partial_batch_errors() {
        let inputs = vec![xberg::ExtractInput::from_uri(
            "/definitely/missing/xberg-batch-input.txt",
        )];

        let (output, per_file_ms) = run_json_batch_sync(inputs, &ExtractionConfig::default()).unwrap();

        assert!(output.results.is_empty());
        assert_eq!(output.errors.len(), 1);
        assert_eq!(output.errors[0].index, 0);
        assert_eq!(per_file_ms, vec![None]);
    }

    #[test]
    fn batch_error_diagnostics_escape_control_characters() {
        let errors = vec![ExtractionErrorItem {
            index: 4,
            code: 1,
            error_type: xberg::ExtractionErrorType::Other,
            source: "source\n\x1b[31m".to_string(),
            message: "message\r\x1b[2J".to_string(),
        }];
        let mut rendered = Vec::new();

        write_batch_errors(&errors, &mut rendered).unwrap();

        let rendered = String::from_utf8(rendered).unwrap();
        assert_eq!(
            rendered,
            "error [input 4: \"source\\n\\u{1b}[31m\"]: \"message\\r\\u{1b}[2J\"\n"
        );
        assert!(!rendered.contains('\u{1b}'));
    }

    struct LayoutProbe;

    const LAYOUT_PROBE_NAME: &str = "cli-batch-layout-probe";
    const LAYOUT_PROBE_MIME: &str = "text/x-quarto";

    impl xberg::plugins::Plugin for LayoutProbe {
        fn name(&self) -> &str {
            LAYOUT_PROBE_NAME
        }
    }

    impl xberg::plugins::DocumentExtractor for LayoutProbe {
        fn extract<'probe, 'config, 'future>(
            &'probe self,
            _input: xberg::ExtractInput,
            config: &'config ExtractionConfig,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = xberg::Result<ExtractedDocument>> + Send + 'future>>
        where
            'probe: 'future,
            'config: 'future,
            Self: 'future,
        {
            let mut document = ExtractedDocument::default();
            document.content = config.use_layout_for_markdown.to_string();
            document.mime_type = LAYOUT_PROBE_MIME.into();
            Box::pin(std::future::ready(Ok(document)))
        }

        fn supported_mime_types(&self) -> &[&str] {
            &[LAYOUT_PROBE_MIME]
        }

        fn priority(&self) -> i32 {
            100
        }
    }

    struct LayoutProbeRegistration;

    impl Drop for LayoutProbeRegistration {
        fn drop(&mut self) {
            xberg::plugins::unregister_document_extractor(LAYOUT_PROBE_NAME).unwrap();
        }
    }

    #[test]
    fn should_dispatch_mixed_layout_overrides_in_cli_batch() {
        xberg::plugins::register_document_extractor(std::sync::Arc::new(LayoutProbe)).unwrap();
        let _registration = LayoutProbeRegistration;
        let dir = tempdir().unwrap();
        let uris = ["enabled.qmd", "inherit.qmd", "disabled.qmd"].map(|name| {
            let path = dir.path().join(name);
            std::fs::write(&path, name).unwrap();
            path.display().to_string()
        });
        let overrides = std::collections::HashMap::from([
            (uris[0].clone(), serde_json::json!({"use_layout_for_markdown": true})),
            (uris[2].clone(), serde_json::json!({"use_layout_for_markdown": false})),
        ]);

        for base_layout in [false, true] {
            let config = ExtractionConfig {
                use_layout_for_markdown: base_layout,
                use_cache: false,
                ..Default::default()
            };
            let inputs = build_batch_inputs(&uris, Some(&overrides), &config).unwrap();
            let (output, _) = run_json_batch_sync(inputs, &config).unwrap();

            assert!(output.errors.is_empty(), "{:?}", output.errors);
            let content: Vec<_> = output.results.iter().map(|result| result.content.as_str()).collect();
            let inherited = if base_layout { "true" } else { "false" };
            assert_eq!(content, ["true", inherited, "false"]);
        }
    }

    #[cfg(any(feature = "core-cli", feature = "analysis"))]
    #[test]
    fn json_batch_applies_per_file_chunking_override() {
        let dir = tempdir().unwrap();
        let first = dir.path().join("first.txt");
        let second = dir.path().join("second.txt");
        let content = "alpha beta gamma delta epsilon zeta eta theta";
        std::fs::write(&first, content).unwrap();
        std::fs::write(&second, content).unwrap();
        let uris = vec![first.display().to_string(), second.display().to_string()];
        let file_configs = std::collections::HashMap::from([(
            uris[1].clone(),
            serde_json::json!({"chunking": {"max_chars": 12, "max_overlap": 0}}),
        )]);

        let inputs = build_batch_inputs(&uris, Some(&file_configs), &ExtractionConfig::default()).unwrap();
        let (output, _) = run_json_batch_sync(inputs, &ExtractionConfig::default()).unwrap();
        let results = output.results;

        assert!(results[0].chunks.is_none());
        assert!(results[1].chunks.as_ref().is_some_and(|chunks| chunks.len() > 1));
    }
}
