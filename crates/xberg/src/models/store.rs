//! Persisted SHA-256 verification for the read-only model store (`XBERG_MODEL_PATH`).
//!
//! A root with a `.xberg-store-manifest` file lists, per file, the identity (device, inode, size,
//! modification and change time) it had when it was hashed, with the digest. [`seal_model_store`]
//! writes it; [`vouches`] lets `verify_sha256` skip the hash for a file whose current identity
//! equals its record. The record is trusted only while neither the file, its directories nor the
//! manifest can be written by the effective user (root-owned, no group or world write, and the
//! process is not root), so whoever can edit the bytes cannot also edit the record. See ADR-0029.

use std::fmt::Write as _;
use std::io::Read as _;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::{Result, XbergError};

/// File name of the manifest at the top of a model store root.
pub const MANIFEST_NAME: &str = ".xberg-store-manifest";
const HEADER: &str = "xberg-model-store v1";
const MAX_MANIFEST_BYTES: u64 = 8 * 1024 * 1024;
const HASH_CHUNK: usize = 1024 * 1024;

/// Who must own the store and who is running, so tests can use the current user as the owner.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Trust {
    owner: u32,
    effective: u32,
    /// Whether to ask the kernel if the effective user can write, which sees what mode bits do
    /// not (ACL grants, a writable-by-owner mount). Tests that fake the effective uid turn it off.
    probe_access: bool,
}

impl Trust {
    #[cfg(model_download)]
    pub(crate) fn current() -> Self {
        Self {
            owner: 0,
            effective: effective_uid(),
            probe_access: true,
        }
    }

    /// The current user as the trusted owner and a different effective user, without the kernel
    /// access probe the real user would fail, so a test can seal and verify a store it owns.
    #[cfg(all(test, model_download))]
    pub(crate) fn standing_in_for_root() -> Self {
        let me = effective_uid();
        Self {
            owner: me,
            effective: me.wrapping_add(1),
            probe_access: false,
        }
    }

    /// Owned by the trusted owner, not group- or world-writable, not writable by the effective
    /// user through any other grant, and the effective user is not that owner (which could write
    /// it regardless of mode).
    fn holds(&self, path: &Path, metadata: &std::fs::Metadata) -> bool {
        self.effective != self.owner
            && metadata.uid() == self.owner
            && metadata.mode() & 0o022 == 0
            && !(self.probe_access && writable_by_effective_user(path))
    }
}

#[allow(unsafe_code)]
fn effective_uid() -> u32 {
    // SAFETY: geteuid takes no arguments, cannot fail and has no side effects.
    unsafe { libc::geteuid() }
}

/// Whether the kernel would let the effective user write `path`, ACLs included. Anything but a
/// definite refusal counts as writable, so an unanswerable probe never grants trust.
#[allow(unsafe_code)]
fn writable_by_effective_user(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;

    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return true;
    };
    // bionic's faccessat takes no flags and defines no AT_EACCESS; the check there uses the
    // process credentials, which is the effective user on a non-setuid app.
    #[cfg(target_os = "android")]
    let flags = 0;
    #[cfg(not(target_os = "android"))]
    let flags = libc::AT_EACCESS;
    // SAFETY: `c_path` is a valid NUL-terminated string that outlives the call; faccessat reads
    // it and writes nothing.
    let result = unsafe { libc::faccessat(libc::AT_FDCWD, c_path.as_ptr(), libc::W_OK, flags) };
    if result == 0 {
        return true;
    }
    !matches!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EACCES | libc::EPERM | libc::EROFS)
    )
}

/// The identity of a file's contents as the manifest records it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl Identity {
    fn of(metadata: &std::fs::Metadata) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            size: metadata.len(),
            mtime: (metadata.mtime(), metadata.mtime_nsec()),
            ctime: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

fn hash_file(path: &Path) -> std::io::Result<(Identity, String)> {
    let mut file = std::fs::File::open(path)?;
    let before = Identity::of(&file.metadata()?);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; HASH_CHUNK];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    if Identity::of(&file.metadata()?) != before {
        return Err(std::io::Error::other("file changed while it was hashed"));
    }
    Ok((before, hex::encode(hasher.finalize())))
}

fn collect_files(dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let file_type = std::fs::symlink_metadata(&path)?.file_type();
        if file_type.is_dir() {
            collect_files(&path, files)?;
        } else if file_type.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

/// Hash every regular file under `root` (symlinks are not followed or listed; a Hugging Face
/// snapshot entry is verified through the blob it points at) and write the manifest, replacing
/// any previous one atomically. Returns the number of files recorded. Run it as root against a
/// store the runtime user cannot write, on the filesystem the store is served from.
///
/// # Errors
///
/// Returns an error if `root` is not a directory, a file cannot be read, changes while hashed,
/// or has a path that cannot be recorded.
#[cfg_attr(alef, alef(skip))]
pub fn seal_model_store(root: &Path) -> Result<usize> {
    let canonical = std::fs::canonicalize(root)
        .map_err(|error| XbergError::validation(format!("Model store {} is unreadable: {error}", root.display())))?;
    let mut files = Vec::new();
    collect_files(&canonical, &mut files).map_err(XbergError::from)?;
    files.sort();

    let mut manifest = format!("{HEADER}\n");
    let mut recorded = 0;
    for path in files {
        let relative = path
            .strip_prefix(&canonical)
            .map_err(|_| XbergError::validation("path left the store"))?;
        if relative == Path::new(MANIFEST_NAME) || relative.file_name().is_some_and(|name| name == ".DS_Store") {
            continue;
        }
        let relative = relative
            .to_str()
            .filter(|name| !name.contains('\n'))
            .ok_or_else(|| XbergError::validation(format!("Cannot record path {}", path.display())))?;
        let (identity, sha256) = hash_file(&path)
            .map_err(|error| XbergError::validation(format!("Cannot hash {}: {error}", path.display())))?;
        let _ = writeln!(
            manifest,
            "{} {} {} {} {} {} {} {sha256} {relative}",
            identity.dev,
            identity.ino,
            identity.size,
            identity.mtime.0,
            identity.mtime.1,
            identity.ctime.0,
            identity.ctime.1,
        );
        recorded += 1;
    }

    let staging = canonical.join(format!("{MANIFEST_NAME}.{}.tmp", std::process::id()));
    std::fs::write(&staging, manifest).map_err(XbergError::from)?;
    // The creation mode is masked by the umask; a 0600 manifest sealed by root is unreadable to the runtime user. ~keep
    std::fs::set_permissions(&staging, std::os::unix::fs::PermissionsExt::from_mode(0o644))
        .map_err(XbergError::from)?;
    std::fs::rename(&staging, canonical.join(MANIFEST_NAME)).map_err(XbergError::from)?;
    Ok(recorded)
}

fn parse_entry(line: &str) -> Option<(Identity, &str, &str)> {
    let mut fields = line.splitn(9, ' ');
    let mut unsigned = || fields.next()?.parse::<u64>().ok();
    let dev = unsigned()?;
    let ino = unsigned()?;
    let size = unsigned()?;
    let mut seconds = || fields.next()?.parse::<i64>().ok();
    let mtime = (seconds()?, seconds()?);
    let ctime = (seconds()?, seconds()?);
    let sha256 = fields.next()?;
    let relative = fields.next()?;
    Some((
        Identity {
            dev,
            ino,
            size,
            mtime,
            ctime,
        },
        sha256,
        relative,
    ))
}

fn read_manifest(root: &Path, trust: Trust) -> Option<String> {
    let path = root.join(MANIFEST_NAME);
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_MANIFEST_BYTES || !trust.holds(&path, &metadata) {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(&path)
        .ok()?
        .take(MAX_MANIFEST_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    text.strip_prefix(HEADER)?.strip_prefix('\n').map(str::to_string)
}

/// The metadata of the file `path` resolves to, when a root-owned manifest in one of `roots`
/// records it with the digest `expected` and the identity it has now, in a store nothing the
/// effective user may write can have altered. The metadata is that of the opened file the
/// manifest entry was compared against, so a caller recording the file's identity records the
/// one that was vouched for even if a symlink is repointed afterwards.
pub(crate) fn vouches(path: &Path, expected: &str, roots: &[PathBuf], trust: Trust) -> Option<std::fs::Metadata> {
    let resolved = std::fs::canonicalize(path).ok()?;
    for root in roots {
        let Ok(root) = std::fs::canonicalize(root) else {
            continue;
        };
        let Ok(relative) = resolved.strip_prefix(&root) else {
            continue;
        };
        let relative = relative.to_str()?;
        let metadata = std::fs::File::open(&resolved).and_then(|file| file.metadata()).ok()?;
        if !metadata.is_file() || !trust.holds(&resolved, &metadata) || !directories_held(&root, &resolved, trust) {
            return None;
        }
        let manifest = read_manifest(&root, trust)?;
        let current = Identity::of(&metadata);
        return manifest
            .lines()
            .filter_map(parse_entry)
            .any(|(identity, sha256, recorded)| {
                recorded == relative && identity == current && sha256.eq_ignore_ascii_case(expected)
            })
            .then_some(metadata);
    }
    None
}

fn directories_held(root: &Path, file: &Path, trust: Trust) -> bool {
    let mut dir = file.parent();
    while let Some(current) = dir {
        if !std::fs::metadata(current).is_ok_and(|metadata| trust.holds(current, &metadata)) {
            return false;
        }
        if current == root {
            return true;
        }
        dir = current.parent();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The current user stands in for root, and a different effective uid for the runtime user.
    fn runtime_trust() -> Trust {
        let me = std::fs::metadata(".").unwrap().uid();
        Trust {
            owner: me,
            effective: me.wrapping_add(1),
            probe_access: false,
        }
    }

    fn store(payload: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::TempDir::new().unwrap();
        let file = root.path().join("models--o--r/snapshots/abc/model.onnx");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, payload).unwrap();
        set_directory_modes(root.path(), 0o755);
        set_mode(&file, 0o644);
        (root, file)
    }

    fn sha(payload: &[u8]) -> String {
        hex::encode(Sha256::digest(payload))
    }

    fn roots(root: &tempfile::TempDir) -> Vec<PathBuf> {
        vec![root.path().to_path_buf()]
    }

    #[test]
    fn a_sealed_file_with_an_unchanged_identity_is_vouched_for() {
        let (root, file) = store(b"weights");
        assert_eq!(seal_model_store(root.path()).unwrap(), 1);

        assert!(vouches(&file, &sha(b"weights"), &roots(&root), runtime_trust()).is_some());
    }

    #[test]
    fn a_rewritten_file_is_not_vouched_for_even_at_the_same_size() {
        let (root, file) = store(b"weights");
        seal_model_store(root.path()).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, b"wxights").unwrap();

        assert!(vouches(&file, &sha(b"weights"), &roots(&root), runtime_trust()).is_none());
    }

    #[test]
    fn a_rewrite_in_place_changes_the_identity() {
        let (root, file) = store(b"weights");
        seal_model_store(root.path()).unwrap();
        std::fs::write(&file, b"wxights").unwrap();

        assert!(vouches(&file, &sha(b"weights"), &roots(&root), runtime_trust()).is_none());
    }

    #[test]
    fn another_digest_is_not_vouched_for() {
        let (root, file) = store(b"weights");
        seal_model_store(root.path()).unwrap();

        assert!(vouches(&file, &sha(b"other"), &roots(&root), runtime_trust()).is_none());
    }

    #[test]
    fn a_group_writable_directory_is_not_trusted() {
        let (root, file) = store(b"weights");
        seal_model_store(root.path()).unwrap();
        set_directory_modes(&root.path().join("models--o--r"), 0o775);

        assert!(vouches(&file, &sha(b"weights"), &roots(&root), runtime_trust()).is_none());
    }

    #[test]
    fn a_writable_manifest_is_not_trusted() {
        let (root, file) = store(b"weights");
        seal_model_store(root.path()).unwrap();
        let manifest = root.path().join(MANIFEST_NAME);
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o666);
        std::fs::set_permissions(&manifest, mode).unwrap();

        assert!(vouches(&file, &sha(b"weights"), &roots(&root), runtime_trust()).is_none());
    }

    #[test]
    fn a_writable_model_file_is_not_trusted() {
        let (root, file) = store(b"weights");
        seal_model_store(root.path()).unwrap();
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o664)).unwrap();

        assert!(vouches(&file, &sha(b"weights"), &roots(&root), runtime_trust()).is_none());
    }

    #[test]
    fn a_manifest_the_runtime_user_owns_is_not_trusted() {
        let (root, file) = store(b"weights");
        seal_model_store(root.path()).unwrap();
        let me = std::fs::metadata(".").unwrap().uid();
        let same_user = Trust {
            owner: me,
            effective: me,
            probe_access: false,
        };

        assert!(vouches(&file, &sha(b"weights"), &roots(&root), same_user).is_none());
    }

    #[test]
    fn a_file_outside_every_root_is_not_vouched_for() {
        let (root, _) = store(b"weights");
        let (other, outside) = store(b"weights");
        seal_model_store(root.path()).unwrap();
        seal_model_store(other.path()).unwrap();

        assert!(vouches(&outside, &sha(b"weights"), &roots(&root), runtime_trust()).is_none());
    }

    #[test]
    fn vouching_returns_the_identity_of_the_file_a_symlink_resolves_to() {
        use std::os::unix::fs::symlink;

        let (root, blob) = store(b"weights");
        let link = root.path().join("snapshot.onnx");
        symlink(&blob, &link).unwrap();
        seal_model_store(root.path()).unwrap();

        let metadata = vouches(&link, &sha(b"weights"), &roots(&root), runtime_trust()).unwrap();

        let target = std::fs::metadata(&blob).unwrap();
        assert_eq!((metadata.dev(), metadata.ino()), (target.dev(), target.ino()));
        let link_itself = std::fs::symlink_metadata(&link).unwrap();
        assert_ne!(metadata.ino(), link_itself.ino());
    }

    #[test]
    fn an_inode_above_i64_max_round_trips_through_the_manifest_line() {
        let line = format!("1 {} 7 10 20 30 40 {} a/b.onnx", u64::MAX - 1, sha(b"weights"));

        let (identity, digest, relative) = parse_entry(&line).unwrap();

        assert_eq!((identity.dev, identity.ino, identity.size), (1, u64::MAX - 1, 7));
        assert_eq!((identity.mtime, identity.ctime), ((10, 20), (30, 40)));
        assert_eq!((digest, relative), (sha(b"weights").as_str(), "a/b.onnx"));
    }

    #[test]
    fn a_manifest_sealed_under_a_restrictive_umask_stays_readable() {
        let (root, _file) = store(b"weights");
        crate::utils::test_support::run_child_test(
            "models::store::tests::seal_under_umask_child",
            UMASK_ROOT,
            root.path(),
            |_| {},
        );

        let mode = std::fs::metadata(root.path().join(MANIFEST_NAME)).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o644);
    }

    #[test]
    #[allow(unsafe_code)]
    #[ignore = "run in an isolated subprocess by a_manifest_sealed_under_a_restrictive_umask_stays_readable"]
    fn seal_under_umask_child() {
        let Some(root) = crate::utils::test_support::child_test_root(UMASK_ROOT) else {
            return;
        };
        // SAFETY: umask only changes the process file-creation mask; the child runs one test thread.
        unsafe { libc::umask(0o077) };
        seal_model_store(&root).unwrap();
    }

    const UMASK_ROOT: &str = "XBERG_MODEL_STORE_UMASK_ROOT";

    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    }

    fn set_directory_modes(root: &Path, mode: u32) {
        set_mode(root, mode);
        for entry in std::fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                set_directory_modes(&path, mode);
            }
        }
    }

    #[test]
    fn write_access_the_mode_bits_do_not_show_withdraws_trust() {
        if effective_uid() == 0 {
            return;
        }
        let me = std::fs::metadata(".").unwrap().uid();
        let probing = Trust {
            owner: me,
            effective: me.wrapping_add(1),
            probe_access: true,
        };
        let (root, file) = store(b"weights");
        set_mode(&file, 0o444);
        seal_model_store(root.path()).unwrap();
        set_mode(&root.path().join(MANIFEST_NAME), 0o444);

        // The running user owns and can write the directories, as an ACL grant would let it,
        // while the mode bits say nothing about group or world.
        assert!(vouches(&file, &sha(b"weights"), &roots(&root), runtime_trust()).is_some());
        assert!(vouches(&file, &sha(b"weights"), &roots(&root), probing).is_none());

        set_directory_modes(root.path(), 0o555);
        let held = vouches(&file, &sha(b"weights"), &roots(&root), probing).is_some();
        set_directory_modes(root.path(), 0o755);
        assert!(held, "a store the effective user cannot write must still be trusted");
    }
}
