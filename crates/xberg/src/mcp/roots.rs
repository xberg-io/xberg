//! The directories that local MCP inputs must resolve inside.

use std::path::{Path, PathBuf};

/// The rejection for a local input that is missing or resolves outside every root. It names the
/// settings and no server path.
pub(super) const OUTSIDE_ROOTS: &str = "path is outside the MCP roots; set XBERG_MCP_ROOTS or [mcp] roots";

/// Canonical root directories. With none, no local input is accepted.
#[derive(Debug, Clone)]
pub(super) struct Roots(Vec<PathBuf>);

impl Roots {
    /// Canonicalize `entries`, skipping those that do not exist.
    pub(super) fn new(entries: impl IntoIterator<Item = PathBuf>) -> Self {
        let roots = entries
            .into_iter()
            .filter_map(|entry| match std::fs::canonicalize(&entry) {
                Ok(root) => Some(root),
                Err(error) => {
                    tracing::warn!(root = %entry.display(), %error, "skipping an MCP root");
                    None
                }
            })
            .collect();
        Self(roots)
    }

    /// The configured roots, else the working directory.
    pub(super) fn resolve(configured: &[PathBuf]) -> Self {
        Self::resolve_in(configured, std::env::current_dir().ok())
    }

    /// A working directory that is a filesystem root is not used, as it would admit every file.
    fn resolve_in(configured: &[PathBuf], working_dir: Option<PathBuf>) -> Self {
        if !configured.is_empty() {
            return Self::new(configured.iter().cloned());
        }
        match working_dir {
            Some(dir) if dir.parent().is_some() => Self::new([dir]),
            _ => {
                tracing::warn!("no usable working directory; set XBERG_MCP_ROOTS to allow local MCP inputs");
                Self(Vec::new())
            }
        }
    }

    /// The roots a client declared. Entries that are not local `file://` URIs are skipped.
    pub(super) fn from_client<'a>(uris: impl IntoIterator<Item = &'a str>) -> Self {
        Self::new(uris.into_iter().filter_map(file_uri_path))
    }

    /// The canonical form of a local path or `file://` URI, if it exists inside a root.
    pub(super) fn check(&self, raw: &str) -> Option<PathBuf> {
        let path = if raw.starts_with("file://") {
            file_uri_path(raw)?
        } else {
            PathBuf::from(raw)
        };
        let canonical = std::fs::canonicalize(path).ok()?;
        self.contains(&canonical).then_some(canonical)
    }

    fn contains(&self, canonical: &Path) -> bool {
        self.0.iter().any(|root| canonical.starts_with(root))
    }
}

/// The path of a `file://` URI with an empty or `localhost` host.
fn file_uri_path(uri: &str) -> Option<PathBuf> {
    let parsed = url::Url::parse(uri).ok()?;
    let local_host = parsed
        .host_str()
        .is_none_or(|host| host.is_empty() || host.eq_ignore_ascii_case("localhost"));
    if parsed.scheme() != "file" || !local_host {
        return None;
    }
    parsed.to_file_path().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = std::fs::canonicalize(dir.path()).expect("canonical tempdir");
        let root = base.join("root");
        std::fs::create_dir(&root).expect("root");
        std::fs::write(root.join("in.txt"), "in").expect("write");
        std::fs::write(base.join("out.txt"), "out").expect("write");
        (dir, base, root)
    }

    fn file_uri(path: &Path) -> String {
        url::Url::from_file_path(path).expect("absolute path").into()
    }

    #[test]
    fn a_path_or_file_uri_inside_a_root_resolves_to_its_canonical_form() {
        let (_dir, _base, root) = tree();
        let roots = Roots::new([root.clone()]);
        let inside = root.join("in.txt");
        let dotted = root.join(".").join("in.txt");

        assert_eq!(roots.check(dotted.to_str().unwrap()), Some(inside.clone()));
        assert_eq!(roots.check(&file_uri(&inside)), Some(inside));
    }

    #[test]
    fn a_missing_path_and_a_path_outside_the_roots_are_rejected() {
        let (_dir, base, root) = tree();
        let roots = Roots::new([root.clone()]);

        for raw in [
            root.join("..").join("out.txt").to_str().unwrap().to_string(),
            base.join("out.txt").to_str().unwrap().to_string(),
            file_uri(&base.join("out.txt")),
            root.join("missing.txt").to_str().unwrap().to_string(),
            "file://remote.example/share/in.txt".to_string(),
        ] {
            assert_eq!(roots.check(&raw), None, "{raw}");
        }
    }

    #[test]
    fn configured_roots_win_and_a_filesystem_root_is_never_implicit() {
        let (_dir, base, root) = tree();
        let inside = root.join("in.txt");
        let inside = inside.to_str().unwrap();
        let outside = base.join("out.txt");
        let outside = outside.to_str().unwrap();

        let configured = Roots::resolve_in(std::slice::from_ref(&root), Some(base.clone()));
        assert!(configured.check(inside).is_some());
        assert!(configured.check(outside).is_none());

        let working_dir = Roots::resolve_in(&[], Some(base.clone()));
        assert!(working_dir.check(outside).is_some());

        let filesystem_root = base.ancestors().last().map(Path::to_path_buf);
        assert!(Roots::resolve_in(&[], filesystem_root).check(inside).is_none());

        let missing = Roots::resolve_in(&[base.join("missing")], Some(base.clone()));
        assert!(missing.check(inside).is_none());
    }

    #[test]
    fn client_roots_are_read_from_local_file_uris() {
        let (_dir, _base, root) = tree();
        let uri = file_uri(&root);
        let roots = Roots::from_client([uri.as_str(), "https://example.com/"]);

        assert!(roots.check(root.join("in.txt").to_str().unwrap()).is_some());
    }
}
