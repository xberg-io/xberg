//! File I/O utilities.
//!
//! This module provides async and sync file reading utilities with proper error handling.
//! For large files (> 1 MiB) on non-WASM platforms, memory-mapped I/O is used to avoid
//! heap-allocating the entire file contents, reducing memory pressure and syscall overhead.

use crate::Result;
#[cfg(test)]
use crate::XbergError;
use std::path::Path;

/// Size threshold above which memory-mapped I/O is preferred over `read()`.
///
/// Files smaller than this are read with a regular `read()` call since the
/// mmap overhead (open, fstat, mmap syscalls + TLB pressure) outweighs the
/// benefit for small allocations.
#[cfg(not(target_arch = "wasm32"))]
const MMAP_THRESHOLD_BYTES: u64 = 1_048_576;

/// An owned buffer of file bytes.
///
/// On non-WASM platforms this may be backed by a memory-mapped file (zero heap
/// allocation for the file contents) or by a `Vec<u8>` for small files.
/// On WASM it is always a `Vec<u8>`.
///
/// Implements `Deref<Target = [u8]>` so callers can pass `&FileBytes` as `&[u8]`
/// without any additional copy.
#[cfg_attr(alef, alef(skip))]
pub struct FileBytes {
    inner: FileBytesInner,
}

enum FileBytesInner {
    /// Regular heap-allocated buffer (small files or WASM).
    Heap(Vec<u8>),
    /// Memory-mapped file (large files on native platforms).
    #[cfg(not(target_arch = "wasm32"))]
    Mapped(memmap2::Mmap),
}

impl std::ops::Deref for FileBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match &self.inner {
            FileBytesInner::Heap(v) => v.as_slice(),
            #[cfg(not(target_arch = "wasm32"))]
            FileBytesInner::Mapped(m) => m.as_ref(),
        }
    }
}

impl AsRef<[u8]> for FileBytes {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl FileBytes {
    /// Whether the bytes are a file mapping rather than a heap buffer.
    #[cfg(all(test, feature = "pdf", feature = "tokio-runtime"))]
    pub(crate) fn is_mapped(&self) -> bool {
        match &self.inner {
            FileBytesInner::Heap(_) => false,
            #[cfg(not(target_arch = "wasm32"))]
            FileBytesInner::Mapped(_) => true,
        }
    }

    /// Convert into [`bytes::Bytes`] without copying.
    ///
    /// A mapping becomes the owner of the returned `Bytes` and stays mapped until the last
    /// clone or slice of it drops, so the [`open_file_bytes`] contract extends to that point.
    #[cfg(feature = "tokio-runtime")]
    pub(crate) fn into_bytes(self) -> bytes::Bytes {
        match self.inner {
            FileBytesInner::Heap(bytes) => bytes::Bytes::from(bytes),
            #[cfg(not(target_arch = "wasm32"))]
            FileBytesInner::Mapped(mmap) => bytes::Bytes::from_owner(mmap),
        }
    }
}

/// Open a file and return its bytes with zero-copy for large files.
///
/// On non-WASM targets, files larger than [`MMAP_THRESHOLD_BYTES`] are
/// memory-mapped so that the file contents are never copied to the heap.
/// The mapping is read-only; the file must not be modified while the returned
/// [`FileBytes`] is alive, which is safe for document extraction.
///
/// Every caller shares that assumption: there is no guard against a concurrent writer.
/// Rewriting the file in place changes the bytes under the reader, and truncating it
/// makes a read past the new end fault with SIGBUS on Unix. On Windows the open mapping
/// keeps the file from being truncated or deleted until it drops.
///
/// On WASM or for small files, falls back to a plain `std::fs::read`.
///
/// # Errors
///
/// Returns `XbergError::Io` for any I/O failure.
#[allow(unsafe_code)]
pub(crate) fn open_file_bytes(path: &Path) -> Result<FileBytes> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let metadata = std::fs::metadata(path).map_err(crate::XbergError::from)?;
        if metadata.len() > MMAP_THRESHOLD_BYTES {
            let file = std::fs::File::open(path).map_err(crate::XbergError::from)?;
            // SAFETY: the mapping is read-only and private to `FileBytes`. Memory-mapping is unsafe
            // only because another process can truncate or rewrite the file while it is mapped:
            // truncation makes a read past the new end fault with SIGBUS on Unix (see the
            // function docs). Callers accept that contract; no code here writes the file. ~keep
            let mmap = unsafe { memmap2::Mmap::map(&file) }.map_err(crate::XbergError::from)?;
            return Ok(FileBytes {
                inner: FileBytesInner::Mapped(mmap),
            });
        }
    }
    let bytes = std::fs::read(path).map_err(crate::XbergError::from)?;
    Ok(FileBytes {
        inner: FileBytesInner::Heap(bytes),
    })
}

/// Read a file asynchronously.
///
/// On native targets with the async runtime this performs a non-blocking
/// `tokio::fs::read`. On wasm32 (where tokio refuses to build its `fs` feature)
/// or when the `tokio-runtime` feature is off, it falls back to the
/// platform-aware synchronous reader ([`open_file_bytes`]) — there is no async
/// runtime to block in those configurations, so the read stays correct.
///
/// This helper is always present regardless of features so that async extractor
/// paths can call one reader on every target rather than branching at each call
/// site.
///
/// # Arguments
///
/// * `path` - Path to the file to read
///
/// # Returns
///
/// The file contents as bytes.
///
/// # Errors
///
/// Returns `XbergError::Io` for I/O errors (these always bubble up).
// Shared file-read helper for the html/email/structured/pdf/jats/ocr/candle extractors;
// unused only in the degenerate `no-default-features` build where every caller feature is
// off. A cfg-gate on the caller-feature union is brittle across single-feature CI combos, so
// the helper is simply allowed to be unused there. ~keep
#[allow(dead_code)]
pub(crate) async fn read_file_async(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    {
        tokio::fs::read(path.as_ref()).await.map_err(crate::XbergError::from)
    }
    // wasm32, or native without the async runtime: no runtime to block, so the sync reader
    // is the correct choice (and `tokio::fs` is unavailable on wasm32 regardless). ~keep
    #[cfg(not(all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    {
        std::fs::read(path.as_ref()).map_err(crate::XbergError::from)
    }
}

/// Parses file bytes into the pipeline representation.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) type ParseBytes =
    fn(&[u8], &str, &crate::core::config::ExtractionConfig) -> Result<crate::types::internal::InternalDocument>;

/// Open `path` and run the CPU-bound `parse` on a blocking-pool thread.
///
/// The file is opened inside the blocking task, so a large file stays memory-mapped and an
/// async worker never waits on the parse or the read.
// Unused when no feature that routes a path extractor through it is enabled. ~keep
#[allow(dead_code)]
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) async fn extract_path_blocking(
    path: &Path,
    mime_type: &str,
    config: &crate::core::config::ExtractionConfig,
    parse: ParseBytes,
) -> Result<crate::types::internal::InternalDocument> {
    let path = path.to_path_buf();
    let mime_type = mime_type.to_owned();
    let config = config.clone();
    let span = tracing::Span::current();
    tokio::task::spawn_blocking(move || {
        let _guard = span.entered();
        let bytes = open_file_bytes(&path)?;
        parse(&bytes, &mime_type, &config)
    })
    .await
    .map_err(|error| crate::XbergError::parsing(format!("Document extraction task failed: {error}")))?
}

/// Lengths of the payloads a bytes extractor copied for a blocking-task hop (tests only).
///
/// The shared-bytes route must not add to it; the copying route does.
#[cfg(test)]
pub(crate) static COPIED_PAYLOAD_LENS: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

/// Record that a payload of `len` bytes was copied for a hop. Compiles to nothing outside tests.
#[inline]
pub(crate) fn note_payload_copy(len: usize) {
    #[cfg(test)]
    COPIED_PAYLOAD_LENS.lock().unwrap().push(len);
    #[cfg(not(test))]
    let _ = len;
}

/// The caller's shared handle when it has one, otherwise a copy of the borrowed slice.
#[cfg_attr(
    not(all(feature = "tokio-runtime", not(target_arch = "wasm32"))),
    allow(dead_code, reason = "only the blocking-hop extractors call it")
)]
pub(crate) fn owned_or_copy(owned: Option<bytes::Bytes>, content: &[u8]) -> bytes::Bytes {
    owned.unwrap_or_else(|| {
        note_payload_copy(content.len());
        bytes::Bytes::copy_from_slice(content)
    })
}

/// Parse in-memory bytes with `parse`, on the blocking pool when the input is large.
///
/// Inputs at or above [`crate::core::runtime::OFFLOAD_MIN_TEXT_BYTES`] are copied and parsed off
/// the async worker; smaller inputs, foreign runtimes, wasm32 and builds without `tokio-runtime`
/// parse inline, so every path yields the same document.
pub(crate) async fn extract_bytes_offloaded(
    content: &[u8],
    mime_type: &str,
    config: &crate::core::config::ExtractionConfig,
    parse: fn(&[u8], &str, &crate::core::config::ExtractionConfig) -> Result<crate::types::internal::InternalDocument>,
) -> Result<crate::types::internal::InternalDocument> {
    crate::core::runtime::offload_cpu(
        content.len(),
        || {
            note_payload_copy(content.len());
            let (content, mime_type, config) = (content.to_vec(), mime_type.to_owned(), config.clone());
            move || parse(&content, &mime_type, &config)
        },
        || parse(content, mime_type, config),
    )
    .await
}

/// [`extract_bytes_offloaded`] for a payload the caller holds as shared [`bytes::Bytes`]: the
/// blocking task takes a handle on the buffer instead of a copy of it.
pub(crate) async fn extract_shared_offloaded(
    content: bytes::Bytes,
    mime_type: &str,
    config: &crate::core::config::ExtractionConfig,
    parse: fn(&[u8], &str, &crate::core::config::ExtractionConfig) -> Result<crate::types::internal::InternalDocument>,
) -> Result<crate::types::internal::InternalDocument> {
    crate::core::runtime::offload_cpu(
        content.len(),
        || {
            let (content, mime_type, config) = (content.clone(), mime_type.to_owned(), config.clone());
            move || parse(&content, &mime_type, &config)
        },
        || parse(&content, mime_type, config),
    )
    .await
}

/// Read a file synchronously.
///
/// # Arguments
///
/// * `path` - Path to the file to read
///
/// # Returns
///
/// The file contents as bytes.
///
/// # Errors
///
/// Returns `XbergError::Io` for I/O errors (these always bubble up).
#[cfg(test)]
pub(crate) fn read_file_sync(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    std::fs::read(path.as_ref()).map_err(crate::XbergError::from)
}

/// Traverse a directory and return all file paths matching a pattern.
///
/// # Arguments
///
/// * `dir` - Directory to traverse
/// * `recursive` - Whether to recursively traverse subdirectories
/// * `filter` - Optional filter function to match files
///
/// # Returns
///
/// Vector of file paths that match the criteria.
///
/// # Errors
///
/// Returns `XbergError::Io` for I/O errors.
#[cfg(test)]
pub(crate) fn traverse_directory<F>(
    dir: impl AsRef<Path>,
    recursive: bool,
    filter: Option<F>,
) -> Result<Vec<std::path::PathBuf>>
where
    F: Fn(&Path) -> bool,
{
    let dir = dir.as_ref();
    let mut files = Vec::new();

    if !dir.is_dir() {
        return Err(XbergError::from(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            format!("Path is not a directory: {}", dir.display()),
        )));
    }

    traverse_directory_impl(dir, recursive, &filter, &mut files)?;
    Ok(files)
}

#[cfg(test)]
fn traverse_directory_impl<F>(
    dir: &Path,
    recursive: bool,
    filter: &Option<F>,
    files: &mut Vec<std::path::PathBuf>,
) -> Result<()>
where
    F: Fn(&Path) -> bool,
{
    let entries = std::fs::read_dir(dir).map_err(crate::XbergError::from)?;

    for entry in entries {
        let entry = entry.map_err(crate::XbergError::from)?;
        let path = entry.path();

        if path.is_file() {
            let should_include = match filter {
                Some(f) => f(&path),
                None => true,
            };

            if should_include {
                files.push(path);
            }
        } else if path.is_dir() && recursive {
            traverse_directory_impl(&path, recursive, filter, files)?;
        }
    }

    Ok(())
}

/// Get all files in a directory with a specific extension.
///
/// # Arguments
///
/// * `dir` - Directory to search
/// * `extension` - File extension to match (without the dot)
/// * `recursive` - Whether to recursively search subdirectories
///
/// # Returns
///
/// Vector of file paths with the specified extension.
///
/// # Errors
///
/// Returns `XbergError::Io` for I/O errors.
#[cfg(test)]
pub(crate) fn find_files_by_extension(
    dir: impl AsRef<Path>,
    extension: &str,
    recursive: bool,
) -> Result<Vec<std::path::PathBuf>> {
    let ext = extension.to_lowercase();
    traverse_directory(
        dir,
        recursive,
        Some(|path: &Path| {
            path.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_lowercase() == ext)
                .unwrap_or(false)
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use tempfile::tempdir;

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn extract_bytes_offloaded_parses_large_input_off_the_calling_thread_and_small_inline() {
        use crate::core::runtime::{OFFLOAD_MIN_TEXT_BYTES, block_on_shared_runtime};
        use std::sync::Mutex;
        static PARSE_THREAD: Mutex<Option<std::thread::ThreadId>> = Mutex::new(None);
        fn record_thread(
            bytes: &[u8],
            mime_type: &str,
            _config: &crate::core::config::ExtractionConfig,
        ) -> Result<crate::types::internal::InternalDocument> {
            *PARSE_THREAD.lock().unwrap() = Some(std::thread::current().id());
            let mut doc = crate::types::internal::InternalDocument::new(mime_type);
            doc.push_element(crate::types::internal::InternalElement::text(
                crate::types::internal::ElementKind::Paragraph,
                format!("{} bytes", bytes.len()),
                0,
            ));
            Ok(doc)
        }

        let config = crate::core::config::ExtractionConfig::default();
        for (len, offloaded) in [(OFFLOAD_MIN_TEXT_BYTES, true), (OFFLOAD_MIN_TEXT_BYTES - 1, false)] {
            let config = config.clone();
            let (caller, doc) = block_on_shared_runtime(
                async move {
                    let caller = std::thread::current().id();
                    let doc = extract_bytes_offloaded(&vec![b'x'; len], "text/plain", &config, record_thread).await;
                    (caller, doc)
                },
                None,
            )
            .unwrap();
            let doc = doc.unwrap();
            let parsed_on = PARSE_THREAD.lock().unwrap().take().unwrap();
            assert_eq!(parsed_on != caller, offloaded, "input of {len} bytes");
            assert_eq!(doc.elements[0].text, format!("{len} bytes"));
        }
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn extract_path_blocking_parses_off_the_calling_thread() {
        use std::sync::Mutex;
        static PARSE_THREAD: Mutex<Option<std::thread::ThreadId>> = Mutex::new(None);
        fn record_thread(
            bytes: &[u8],
            mime_type: &str,
            _config: &crate::core::config::ExtractionConfig,
        ) -> Result<crate::types::internal::InternalDocument> {
            *PARSE_THREAD.lock().unwrap() = Some(std::thread::current().id());
            let mut doc = crate::types::internal::InternalDocument::new(mime_type);
            doc.push_element(crate::types::internal::InternalElement::text(
                crate::types::internal::ElementKind::Paragraph,
                String::from_utf8_lossy(bytes),
                0,
            ));
            Ok(doc)
        }

        let dir = tempdir().unwrap();
        let file_path = dir.path().join("doc.bin");
        std::fs::write(&file_path, b"payload").unwrap();
        let config = crate::core::config::ExtractionConfig::default();

        let doc = extract_path_blocking(&file_path, "text/plain", &config, record_thread)
            .await
            .unwrap();

        assert_eq!(doc.elements[0].text, "payload");
        let parse_thread = PARSE_THREAD.lock().unwrap().expect("parse ran");
        assert_ne!(parse_thread, std::thread::current().id());

        let missing = extract_path_blocking(&dir.path().join("missing"), "text/plain", &config, record_thread).await;
        assert!(matches!(missing, Err(crate::XbergError::Io(_))));
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn test_read_file_async() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.txt");
        let mut file = File::create(&file_path).unwrap();
        file.write_all(b"test content").unwrap();

        let content = read_file_async(&file_path).await.unwrap();
        assert_eq!(content, b"test content");
    }

    #[test]
    fn test_read_file_sync() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.txt");
        let mut file = File::create(&file_path).unwrap();
        file.write_all(b"test content").unwrap();

        let content = read_file_sync(&file_path).unwrap();
        assert_eq!(content, b"test content");
    }

    #[test]
    fn test_traverse_directory_non_recursive() {
        let dir = tempdir().unwrap();

        File::create(dir.path().join("file1.txt")).unwrap();
        File::create(dir.path().join("file2.pdf")).unwrap();
        File::create(dir.path().join("file3.txt")).unwrap();

        std::fs::create_dir(dir.path().join("subdir")).unwrap();
        File::create(dir.path().join("subdir").join("file4.txt")).unwrap();

        let files = traverse_directory(dir.path(), false, None::<fn(&Path) -> bool>).unwrap();
        assert_eq!(files.len(), 3);
    }

    #[test]
    fn test_traverse_directory_recursive() {
        let dir = tempdir().unwrap();

        File::create(dir.path().join("file1.txt")).unwrap();
        File::create(dir.path().join("file2.pdf")).unwrap();

        std::fs::create_dir(dir.path().join("subdir")).unwrap();
        File::create(dir.path().join("subdir").join("file3.txt")).unwrap();
        File::create(dir.path().join("subdir").join("file4.pdf")).unwrap();

        let files = traverse_directory(dir.path(), true, None::<fn(&Path) -> bool>).unwrap();
        assert_eq!(files.len(), 4);
    }

    #[test]
    fn test_traverse_directory_with_filter() {
        let dir = tempdir().unwrap();

        File::create(dir.path().join("file1.txt")).unwrap();
        File::create(dir.path().join("file2.pdf")).unwrap();
        File::create(dir.path().join("file3.txt")).unwrap();

        let files = traverse_directory(
            dir.path(),
            false,
            Some(|path: &Path| {
                path.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e == "txt")
                    .unwrap_or(false)
            }),
        )
        .unwrap();

        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|p| p.extension().unwrap() == "txt"));
    }

    #[test]
    fn test_find_files_by_extension() {
        let dir = tempdir().unwrap();

        File::create(dir.path().join("file1.txt")).unwrap();
        File::create(dir.path().join("file2.pdf")).unwrap();
        File::create(dir.path().join("file3.TXT")).unwrap();

        std::fs::create_dir(dir.path().join("subdir")).unwrap();
        File::create(dir.path().join("subdir").join("file4.txt")).unwrap();

        let files = find_files_by_extension(dir.path(), "txt", false).unwrap();
        assert_eq!(files.len(), 2);

        let files_recursive = find_files_by_extension(dir.path(), "txt", true).unwrap();
        assert_eq!(files_recursive.len(), 3);
    }

    #[test]
    fn test_traverse_directory_invalid_path() {
        let result = traverse_directory("/nonexistent/directory", false, None::<fn(&Path) -> bool>);
        assert!(result.is_err());
    }

    #[test]
    fn test_traverse_directory_file_not_dir() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.txt");
        File::create(&file_path).unwrap();

        let result = traverse_directory(&file_path, false, None::<fn(&Path) -> bool>);
        assert!(result.is_err());
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn test_read_file_async_io_error() {
        let result = read_file_async("/nonexistent/file.txt").await;
        assert!(result.is_err());
        assert!(matches!(result.unwrap_err(), XbergError::Io(_)));
    }

    #[test]
    fn test_read_file_sync_io_error() {
        let result = read_file_sync("/nonexistent/file.txt");
        assert!(result.is_err());
        assert!(matches!(result.unwrap_err(), XbergError::Io(_)));
    }
}
