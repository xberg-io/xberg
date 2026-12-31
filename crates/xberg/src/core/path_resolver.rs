//! Image path resolution for markup extractors.
//!
//! Resolves relative image paths found in markup documents (Markdown, LaTeX, RST,
//! Org-mode, Typst, Djot, DocBook) to actual filesystem paths, reads the image data,
//! and attaches them to the extraction result.

use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};

use bytes::Bytes;

use crate::core::config::ExtractionConfig;
use crate::types::ExtractedImage;
use crate::types::internal::InternalDocument;
use crate::types::uri::UriKind;

/// Maximum image file size: 50 MB.
const MAX_IMAGE_SIZE: u64 = 50 * 1024 * 1024;

/// Resolve a relative image reference against a base directory.
///
/// Returns `None` for URLs, absolute paths, and paths that escape `base_dir`
/// via traversal (`..`). Returns `Some(resolved)` for safe relative paths.
///
/// This function performs no filesystem access — it only validates the
/// structural safety of the path.
pub(crate) fn resolve_image_path(base_dir: &Path, image_ref: &str) -> Option<PathBuf> {
    let trimmed = image_ref.trim();

    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("data:")
        || trimmed.starts_with("ftp://")
        || trimmed.starts_with("mailto:")
    {
        return None;
    }

    let path_str = if let Some(stripped) = trimmed.strip_prefix("file://") {
        stripped
    } else if let Some(stripped) = trimmed.strip_prefix("file:") {
        stripped
    } else {
        trimmed
    };

    if path_str.len() >= 2 && path_str.as_bytes()[0].is_ascii_alphabetic() && path_str.as_bytes()[1] == b':' {
        return None;
    }

    // Normalise `base_dir` first, then apply `path_str`'s components on top of it,
    // refusing to pop past the boundary between the two. Joining the two into one string,
    // normalising the result, and then prefix-checking against the normalised base (the
    // previous approach) cannot tell "popped back to exactly the base" apart from "popped
    // straight through the base and out the other side": when `base_dir` is empty (its
    // normalised form has zero components -- the case for a bare filename with no
    // directory, whose `Path::parent()` is `""`), an empty path is a prefix of every path,
    // so `Path::starts_with` passed vacuously and a pure-".." reference like `"../x"`
    // silently resolved to `"x"` instead of being rejected.
    let norm_base = normalize_path(base_dir);
    let mut components: Vec<Component<'_>> = norm_base.components().collect();
    let base_len = components.len();

    for component in Path::new(path_str).components() {
        match component {
            Component::ParentDir => {
                if components.len() <= base_len {
                    return None;
                }
                components.pop();
            }
            Component::CurDir => {}
            Component::Normal(name) => {
                // Collecting components pushes each piece as a standalone path. On Windows,
                // a normal component in the full reference can acquire a prefix on its own. ~keep
                #[cfg(windows)]
                {
                    let mut standalone = Path::new(name).components();
                    if !matches!(
                        (standalone.next(), standalone.next()),
                        (Some(Component::Normal(piece)), None) if piece == name
                    ) || !is_windows_ordinary_file_name(name)
                    {
                        return None;
                    }
                }
                components.push(Component::Normal(name));
            }
            Component::Prefix(_) | Component::RootDir => return None,
        }
    }

    Some(components.iter().collect())
}

#[cfg(windows)]
fn is_windows_ordinary_file_name(name: &std::ffi::OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;

    // Win32 can interpret a normal path component as a stream or a device before
    // canonicalization can check its containment. ~keep
    let name: Vec<_> = name.encode_wide().collect();
    if name.contains(&u16::from(b':')) {
        return false;
    }

    let stem = name.split(|&unit| unit == u16::from(b'.')).next().unwrap_or_default();
    let mut stem = String::from_utf16_lossy(stem);
    stem.make_ascii_uppercase();
    let stem = stem.trim_end_matches(' ');
    if matches!(stem, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return false;
    }
    let port = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"));
    !port.is_some_and(|port| {
        let mut chars = port.chars();
        matches!((chars.next(), chars.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
    })
}

/// Read an image file and produce an `ExtractedImage`.
///
/// Returns `None` if the file does not resolve inside `base_dir`, is not a regular
/// file, exceeds the size limit, or has an unrecognised extension.
pub(crate) fn read_image_file(path: &Path, base_dir: &Path, image_index: u32) -> Option<ExtractedImage> {
    // The parent of a bare file name is empty, which names no directory to the filesystem. ~keep
    let base_dir = if base_dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        base_dir
    };
    let canonical_base = std::fs::canonicalize(base_dir).ok()?;
    let canonical_path = std::fs::canonicalize(path).ok()?;
    if !canonical_path.starts_with(&canonical_base) {
        return None;
    }

    let meta = std::fs::metadata(&canonical_path).ok()?;
    if !meta.is_file() || meta.len() > MAX_IMAGE_SIZE {
        return None;
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())?;

    let format: Cow<'static, str> = match ext.as_str() {
        "png" => Cow::Borrowed("png"),
        "jpg" | "jpeg" => Cow::Borrowed("jpeg"),
        "gif" => Cow::Borrowed("gif"),
        "webp" => Cow::Borrowed("webp"),
        "svg" => Cow::Borrowed("svg"),
        "bmp" => Cow::Borrowed("bmp"),
        "tiff" | "tif" => Cow::Borrowed("tiff"),
        "avif" => Cow::Borrowed("avif"),
        _ => return None,
    };

    let data = std::fs::read(&canonical_path).ok()?;
    let source_path = path.to_string_lossy().into_owned();

    Some(ExtractedImage {
        data: Bytes::from(data),
        format,
        image_index,
        page_number: None,
        width: None,
        height: None,
        colorspace: None,
        bits_per_component: None,
        is_mask: false,
        description: None,
        ocr_result: None,
        bounding_box: None,
        source_path: Some(source_path),
        image_kind: None,
        kind_confidence: None,
        cluster_id: None,
        caption: None,
        qr_codes: Vec::new(),
    })
}

/// Resolve image URIs in an `InternalDocument` to actual image data.
///
/// Iterates over all `UriKind::Image` entries, resolves them relative to
/// `base_dir`, reads each file once, and appends the result to `doc.images`.
/// `security_limits` bounds the images together: their bytes by `max_content_size`
/// and their number by `max_files_in_archive`.
/// No-op when image extraction is disabled in `config`.
pub(crate) fn resolve_image_uris(doc: &mut InternalDocument, base_dir: &Path, config: &ExtractionConfig) {
    if !config.needs_image_data() {
        return;
    }

    let mut image_index = doc.images.len() as u32;
    let limits = config.security_limits.clone().unwrap_or_default();
    let mut remaining_bytes = limits.max_content_size;
    let mut remaining_images = limits.max_files_in_archive;
    let mut seen = std::collections::HashSet::new();

    let image_uri_indices: Vec<usize> = doc
        .uris
        .iter()
        .enumerate()
        .filter(|(_, uri)| uri.kind == UriKind::Image)
        .map(|(i, _)| i)
        .collect();

    for idx in image_uri_indices {
        let Some(resolved) = resolve_image_path(base_dir, &doc.uris[idx].url) else {
            continue;
        };
        // The cache key describes the document, not the files it names, present or not. ~keep
        crate::core::extractor::cacheability::block_outer_result_publication();
        if !seen.insert(resolved.clone()) {
            continue;
        }
        let Some(img) = read_image_file(&resolved, base_dir, image_index) else {
            continue;
        };
        let Some(bytes_left) = remaining_bytes
            .checked_sub(img.data.len())
            .filter(|_| remaining_images > 0)
        else {
            crate::core::diagnostics::push_warning(&mut doc.processing_warnings, "image_resolution", IMAGES_LEFT_OUT);
            break;
        };
        remaining_bytes = bytes_left;
        remaining_images -= 1;
        doc.images.push(img);
        image_index += 1;
    }
}

const IMAGES_LEFT_OUT: &str = "Some referenced local images were left out to stay within security_limits";

/// Read a path, extract content, then resolve image URIs.
///
/// Shared helper for markup extractors (Markdown, LaTeX, RST, Org-mode, Typst,
/// Djot, DocBook, MDX) that need to resolve relative image paths after extraction.
pub(crate) async fn extract_file_with_image_resolution(
    extractor: &(dyn crate::plugins::InternalDocumentExtractor + Sync),
    path: &Path,
    mime_type: &str,
    config: &ExtractionConfig,
) -> crate::Result<InternalDocument> {
    let bytes = crate::core::io::open_file_bytes(path)?;
    let mut doc = extractor.extract_content(&bytes, mime_type, config).await?;
    if let Some(base_dir) = path.parent() {
        resolve_image_uris(&mut doc, base_dir, config);
    }
    Ok(doc)
}

/// Normalize a path by resolving `.` and `..` components without filesystem access.
fn normalize_path(path: &Path) -> PathBuf {
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                components.pop();
            }
            Component::CurDir => {}
            c => components.push(c),
        }
    }
    components.iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn test_resolve_relative_path() {
        let base = Path::new("/home/user/docs");
        let result = resolve_image_path(base, "images/photo.png");
        assert_eq!(result, Some(PathBuf::from("/home/user/docs/images/photo.png")));
    }

    #[test]
    fn test_resolve_nested_relative() {
        let base = Path::new("/project/content");
        let result = resolve_image_path(base, "images/subfolder/nested.png");
        assert_eq!(
            result,
            Some(PathBuf::from("/project/content/images/subfolder/nested.png"))
        );
    }

    #[test]
    fn test_reject_absolute_path() {
        let base = Path::new("/home/user/docs");
        assert_eq!(resolve_image_path(base, "/etc/passwd"), None);
    }

    #[test]
    fn test_reject_traversal() {
        let base = Path::new("/home/user/docs");
        assert_eq!(resolve_image_path(base, "../../etc/passwd"), None);
    }

    #[test]
    fn test_reject_http_url() {
        let base = Path::new("/home/user/docs");
        assert_eq!(resolve_image_path(base, "https://example.com/img.png"), None);
    }

    #[test]
    fn test_reject_data_uri() {
        let base = Path::new("/home/user/docs");
        assert_eq!(resolve_image_path(base, "data:image/png;base64,abc"), None);
    }

    #[test]
    fn test_nonexistent_file_still_resolves() {
        let base = Path::new("/nonexistent/base");
        let result = resolve_image_path(base, "sub/image.jpg");
        assert_eq!(result, Some(PathBuf::from("/nonexistent/base/sub/image.jpg")));
    }

    #[test]
    fn test_path_with_spaces() {
        let base = Path::new("/home/user/my docs");
        let result = resolve_image_path(base, "my images/photo.png");
        assert_eq!(result, Some(PathBuf::from("/home/user/my docs/my images/photo.png")));
    }

    #[test]
    fn test_windows_backslash() {
        let base = Path::new("/home/user/docs");
        let result = resolve_image_path(base, "images/photo.png");
        assert!(result.is_some());
    }

    #[test]
    fn relative_segments_may_cancel_without_crossing_the_base() {
        let base = Path::new("docs");
        assert_eq!(
            resolve_image_path(base, "./unused/../images/./photo.png"),
            Some(base.join("images").join("photo.png"))
        );
        assert_eq!(resolve_image_path(base, "unused/../../photo.png"), None);
    }

    #[cfg(windows)]
    #[test]
    fn rejects_windows_roots_and_non_normal_segments() {
        let base = Path::new("docs");
        for reference in [r"\photos\photo.png", r"D:photo.png", r"photos\D:photo.png"] {
            assert_eq!(resolve_image_path(base, reference), None, "{reference}");
        }
        assert_eq!(
            resolve_image_path(base, r"my photos\unused\..\photo.png"),
            Some(base.join("my photos").join("photo.png"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn resolves_only_ordinary_windows_image_names() {
        let base = Path::new("docs");
        for name in [
            "photo:caption",
            "NUL.png",
            "aUx .png",
            "COM0.png",
            "LPT².png",
            "CONIN$",
            "CONOUT$",
        ] {
            assert_eq!(resolve_image_path(base, name), None, "{name}");
        }
        for name in ["portrait.png", "café photo.png", "LPT10.png"] {
            assert_eq!(resolve_image_path(base, name), Some(base.join(name)), "{name}");
        }
    }

    #[test]
    fn test_reject_ftp_url() {
        let base = Path::new("/home/user/docs");
        assert_eq!(resolve_image_path(base, "ftp://server/img.png"), None);
    }

    #[test]
    fn test_reject_mailto() {
        let base = Path::new("/home/user/docs");
        assert_eq!(resolve_image_path(base, "mailto:user@example.com"), None);
    }

    #[test]
    fn test_file_uri_stripped() {
        let base = Path::new("/home/user/docs");
        let result = resolve_image_path(base, "file://images/photo.png");
        assert_eq!(result, Some(PathBuf::from("/home/user/docs/images/photo.png")));
    }

    #[test]
    fn test_reject_windows_absolute() {
        let base = Path::new("/home/user/docs");
        assert_eq!(resolve_image_path(base, "C:\\Windows\\img.png"), None);
    }

    // Hardening: `base_dir` can legitimately be empty. `Path::parent()` on a bare filename
    // with no directory component (e.g. extracting from `"file.md"` in the current
    // directory) returns `Some("")`. The previous algorithm normalised the fully joined
    // path and prefix-checked it against the normalised (empty) base; an empty path is a
    // prefix of every path, so the check passed vacuously and `"../x"` silently resolved to
    // `"x"` instead of being rejected. These pin the fix; the first test fails against the
    // unfixed code (it returns `Some("etc/passwd")` there instead of `None`).

    #[test]
    fn test_empty_base_dir_rejects_pure_parent_traversal() {
        let base = Path::new("");
        assert_eq!(resolve_image_path(base, "../etc/passwd"), None);
    }

    #[test]
    fn test_empty_base_dir_still_resolves_a_benign_relative_path() {
        let base = Path::new("");
        assert_eq!(
            resolve_image_path(base, "images/photo.png"),
            Some(PathBuf::from("images/photo.png"))
        );
    }

    #[test]
    fn test_trailing_parent_resolves_back_to_the_base_directory() {
        let base = Path::new("/home/user/docs");
        assert_eq!(
            resolve_image_path(base, "sub/.."),
            Some(PathBuf::from("/home/user/docs"))
        );
    }

    // Hardening: `resolve_image_path` only validates path *structure*, never touching the
    // filesystem, so it cannot see a symlink. `read_image_file` now re-checks containment
    // via `canonicalize` before probing the target as an image. Unix-only: creating a symlink
    // on Windows needs elevated privileges the CI runner may not have, and the bug being
    // fixed is not platform-specific in a way that requires a Windows-side regression here.

    #[cfg(unix)]
    #[test]
    fn test_symlink_escaping_base_dir_is_rejected() {
        use std::os::unix::fs::symlink;

        let tmp = std::env::temp_dir().join(format!("xberg_path_resolver_symlink_escape_{}", std::process::id()));
        let base_dir = tmp.join("docs");
        std::fs::create_dir_all(&base_dir).unwrap();

        let outside_target = tmp.join("secret.png");
        std::fs::write(&outside_target, b"outside").unwrap();

        let link_path = base_dir.join("photo.png");
        symlink(&outside_target, &link_path).unwrap();

        let resolved = resolve_image_path(&base_dir, "photo.png").expect("structurally in-bounds");
        assert_eq!(resolved, link_path);

        let image = read_image_file(&resolved, &base_dir, 0);
        assert!(image.is_none(), "a symlink resolving outside base_dir must be rejected");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn test_symlink_within_base_dir_still_resolves() {
        use std::os::unix::fs::symlink;

        let tmp = std::env::temp_dir().join(format!("xberg_path_resolver_symlink_ok_{}", std::process::id()));
        let base_dir = tmp.join("docs");
        let sub_dir = base_dir.join("assets");
        std::fs::create_dir_all(&sub_dir).unwrap();

        let real_target = sub_dir.join("real.png");
        std::fs::write(&real_target, b"inside").unwrap();

        let link_path = base_dir.join("photo.png");
        symlink(&real_target, &link_path).unwrap();

        let resolved = resolve_image_path(&base_dir, "photo.png").expect("structurally in-bounds");
        let image = read_image_file(&resolved, &base_dir, 0).expect("a symlink resolving within base_dir must succeed");
        assert_eq!(image.data.as_ref(), b"inside".as_slice());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_sibling_directory_with_a_shared_prefix_is_outside_the_base() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("docs");
        let sibling = tmp.path().join("docs-copy");
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        let image = sibling.join("photo.png");
        std::fs::write(&image, b"photo").unwrap();

        assert!(read_image_file(&image, &base, 0).is_none());
    }

    #[test]
    fn an_image_beside_a_bare_file_name_is_read() {
        let file = tempfile::Builder::new().suffix(".png").tempfile_in(".").unwrap();
        std::fs::write(file.path(), b"beside").unwrap();
        let name = Path::new(file.path().file_name().unwrap());

        let resolved = resolve_image_path(Path::new(""), name.to_str().unwrap()).expect("in bounds");
        let image = read_image_file(&resolved, Path::new(""), 0).expect("the image is read");

        assert_eq!(image.data.as_ref(), b"beside".as_slice());
    }

    #[test]
    fn referenced_images_are_read_once_each_and_within_the_limits() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.png", "b.png", "c.png"] {
            std::fs::write(dir.path().join(name), b"four").unwrap();
        }
        let limits = |max_content_size, max_files_in_archive| crate::security::SecurityLimits {
            max_content_size,
            max_files_in_archive,
            ..Default::default()
        };

        for (limits, expected_images, expected_warnings) in
            [(limits(100, 100), 3, 0), (limits(8, 100), 2, 1), (limits(100, 1), 1, 1)]
        {
            let config = ExtractionConfig {
                images: Some(crate::core::config::ImageExtractionConfig {
                    extract_images: true,
                    ..Default::default()
                }),
                security_limits: Some(limits),
                ..Default::default()
            };
            let mut doc = InternalDocument::new("markdown");
            for name in ["a.png", "a.png", "./a.png", "b.png", "c.png"] {
                doc.push_uri(crate::types::uri::ExtractedUri {
                    url: name.to_string(),
                    label: None,
                    page: None,
                    kind: UriKind::Image,
                });
            }

            resolve_image_uris(&mut doc, dir.path(), &config);

            assert_eq!(doc.images.len(), expected_images);
            assert_eq!(doc.processing_warnings.len(), expected_warnings);
        }
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn a_changed_referenced_image_is_read_again_with_caching_on() {
        let dir = tempfile::tempdir().unwrap();
        let document = dir.path().join("page.md");
        std::fs::write(&document, "![figure](img.png)\n").unwrap();
        let config = ExtractionConfig {
            use_cache: true,
            cache_namespace: Some(format!(
                "markup-image-{}",
                dir.path().file_name().unwrap().to_str().unwrap()
            )),
            images: Some(crate::core::config::ImageExtractionConfig {
                extract_images: true,
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test()));

        for image in [None, Some("first image"), Some("second image")] {
            if let Some(bytes) = image {
                std::fs::write(dir.path().join("img.png"), bytes).unwrap();
            }
            let input = crate::core::config::ExtractInput::from_uri(document.to_string_lossy());
            let output = crate::extract(input, &config).await.unwrap();

            let images: Vec<&[u8]> = output.results[0]
                .images
                .iter()
                .map(|extracted| extracted.data.as_ref())
                .collect();
            assert_eq!(images, image.map(str::as_bytes).into_iter().collect::<Vec<_>>());
        }
    }
}
