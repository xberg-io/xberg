//! Tessdata language pack download utilities for runtime language pack materialization.
//!
//! Provides functions to download `.traineddata` files from the official Tesseract
//! tessdata_fast and tessdata_best repositories on GitHub, pinned to one revision each and
//! SHA-256 verified, with fallback URLs for redundancy.

#![cfg(not(target_arch = "wasm32"))]

use crate::core::config::TessdataModel;
use crate::ocr::error::OcrError;
use crate::ocr::processor::validation::FileStamp;
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::io::{ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;
use web_time::Instant;

mod pins;

use pins::{PinnedPack, TESSDATA_BEST_PACKS, TESSDATA_BEST_REVISION, TESSDATA_FAST_PACKS, TESSDATA_FAST_REVISION};

const REQUEST_PHASE_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const RETRY_BACKOFF: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];
const MAX_TRAINEDDATA_BYTES: u64 = 64 * 1024 * 1024;
/// The largest model file that is not a pinned pack still identified by its bytes. Tesseract
/// loads a whole model into memory and the largest published ones (legacy `chi_tra`, `jpn`) are
/// tens of MiB, so nothing above this is a usable model, while reading it on every cache lookup
/// would cost seconds; such a file is unidentified, so results that depend on it are not cached.
const MAX_UNPINNED_MODEL_BYTES: u64 = 1024 * 1024 * 1024;
/// How long a failed download is remembered. An offline host otherwise spends the whole retry
/// budget (about 93 s) per language on every image.
const FAILURE_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error)]
enum DownloadError {
    #[error("HTTP transfer failed: {0}")]
    Request(#[from] ureq::Error),
    #[error("SHA-256 mismatch: expected {expected}, got {actual}")]
    Integrity { expected: String, actual: String },
    #[error("language pack could not be published: {0}")]
    Publish(#[from] std::io::Error),
}

impl DownloadError {
    fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Request(
                ureq::Error::StatusCode(408 | 429 | 500..=599)
                    | ureq::Error::ConnectionFailed
                    | ureq::Error::HostNotFound
                    | ureq::Error::Io(_)
                    | ureq::Error::Timeout(_)
            )
        )
    }

    fn can_try_mirror(&self) -> bool {
        matches!(self, Self::Request(error) if !matches!(error, ureq::Error::BodyExceedsLimit(_)))
    }
}

/// One pinned pack: language, SHA-256 and byte size.
pub(crate) type Pin<'a> = (&'a str, &'a str, u64);

/// What [`PinTables::pack_identity`] found a model file to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PackIdentity<'a> {
    /// The pinned pack of this set, with its pinned SHA-256.
    Pinned(VerifiedSet, &'a str),
    /// No pinned pack of the language, with the file's SHA-256 when it was read to tell: only a
    /// file of a pinned size is.
    Unpinned(Option<String>),
}

/// The pinned pack a `.traineddata` file was verified to be, by size and SHA-256.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VerifiedSet {
    /// The pinned `tessdata_fast` pack of its language.
    Fast,
    /// The pinned `tessdata_best` pack of its language.
    Best,
    /// The pack both sets pin with the same bytes (`osd`, `equ`).
    Shared,
    /// No pinned pack of its language: user-trained, another revision, damaged, unreadable or
    /// missing.
    Unknown,
}

impl VerifiedSet {
    /// Whether the file is the pinned `model` pack of its language.
    pub(crate) fn is(self, model: TessdataModel) -> bool {
        match self {
            Self::Shared => true,
            Self::Fast => model == TessdataModel::Fast,
            Self::Best => model == TessdataModel::Best,
            Self::Unknown => false,
        }
    }
}

/// Pin tables per model set, each sorted by language code: [`PINNED`] in production, small
/// tables in tests.
pub(crate) struct PinTables<'a> {
    pub(crate) fast: &'a [Pin<'a>],
    pub(crate) best: &'a [Pin<'a>],
}

/// The pins committed in `pins.rs`.
pub(crate) const PINNED: PinTables<'static> = PinTables {
    fast: TESSDATA_FAST_PACKS,
    best: TESSDATA_BEST_PACKS,
};

impl<'a> PinTables<'a> {
    /// The pinned packs of `model`.
    pub(crate) fn packs(&self, model: TessdataModel) -> &'a [Pin<'a>] {
        match model {
            TessdataModel::Fast => self.fast,
            TessdataModel::Best => self.best,
        }
    }

    /// The pin of `lang` in `model`.
    pub(crate) fn pin(&self, lang: &str, model: TessdataModel) -> Option<&'a Pin<'a>> {
        let packs = self.packs(model);
        let index = packs.binary_search_by(|entry| entry.0.cmp(lang)).ok()?;
        Some(&packs[index])
    }

    /// The languages whose `fast` and `best` packs are byte-identical (`equ`, `osd`).
    pub(crate) fn shared_languages(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.best
            .iter()
            .filter(|best| self.pin(best.0, TessdataModel::Fast) == Some(*best))
            .map(|pack| pack.0)
    }

    /// Which pinned pack of `lang` the file at `path` is.
    ///
    /// The size is compared first, so a file that is no pinned size (every user-trained model)
    /// is never read; a file of a pinned size is hashed as [`memoized_sha256`] does: once per
    /// (path, [`FileStamp`]) on Unix and Windows, on every call elsewhere.
    pub(crate) fn classify(&self, lang: &str, path: &Path) -> VerifiedSet {
        self.classify_reading(lang, path).0
    }

    /// [`Self::classify`], with the SHA-256 of the file when it was read to tell.
    fn classify_reading(&self, lang: &str, path: &Path) -> (VerifiedSet, Option<String>) {
        let Ok(metadata) = std::fs::metadata(path) else {
            return (VerifiedSet::Unknown, None);
        };
        let sized = |model| {
            self.pin(lang, model)
                .filter(|pin| metadata.is_file() && pin.2 == metadata.len())
        };
        let (fast, best) = (sized(TessdataModel::Fast), sized(TessdataModel::Best));
        if fast.is_none() && best.is_none() {
            return (VerifiedSet::Unknown, None);
        }
        let Some(digest) = memoized_sha256(path, MAX_TRAINEDDATA_BYTES) else {
            return (VerifiedSet::Unknown, None);
        };
        let set = match (
            fast.is_some_and(|pin| pin.1 == digest),
            best.is_some_and(|pin| pin.1 == digest),
        ) {
            (true, true) => VerifiedSet::Shared,
            (true, false) => VerifiedSet::Fast,
            (false, true) => VerifiedSet::Best,
            (false, false) => VerifiedSet::Unknown,
        };
        (set, Some(digest))
    }

    /// Which pinned pack of `lang` the file at `path` is, by [`Self::classify`], or the SHA-256
    /// read to find it is none, so the caller need not read the file again.
    ///
    /// The same bytes give the same answer wherever and however they were written, so cache keys
    /// built from it survive a pack copied, restored or re-adopted unchanged.
    pub(crate) fn pack_identity(&self, lang: &str, path: &Path) -> PackIdentity<'a> {
        let (set, digest) = self.classify_reading(lang, path);
        let model = match set {
            VerifiedSet::Fast | VerifiedSet::Shared => TessdataModel::Fast,
            VerifiedSet::Best => TessdataModel::Best,
            VerifiedSet::Unknown => return PackIdentity::Unpinned(digest),
        };
        match self.pin(lang, model) {
            Some(pin) => PackIdentity::Pinned(set, pin.1),
            None => PackIdentity::Unpinned(digest),
        }
    }

    /// The set every one of `languages` in `directory` was verified to be, ignoring the packs
    /// both sets share. `None` when a pack is not a pinned one, when the sets are mixed, or when
    /// only shared packs were named: the directory then holds models xberg cannot vouch for.
    pub(crate) fn verified_model<S: AsRef<str>>(&self, directory: &Path, languages: &[S]) -> Option<TessdataModel> {
        let mut verified = None;
        for lang in languages {
            let lang = lang.as_ref();
            let model = match self.classify(lang, &directory.join(format!("{lang}.traineddata"))) {
                VerifiedSet::Shared => continue,
                VerifiedSet::Fast => TessdataModel::Fast,
                VerifiedSet::Best => TessdataModel::Best,
                VerifiedSet::Unknown => return None,
            };
            if verified.is_some_and(|seen| seen != model) {
                return None;
            }
            verified = Some(model);
        }
        verified
    }

    /// Move a file in `output_dir` that is not the pinned `model` pack of `lang` out of the way
    /// (to `<lang>.traineddata.unverified`, or a unique name beside it when an earlier file holds
    /// that one), so the pinned pack can be published there without replacing anything. A
    /// language with no pin is left alone, and a pinned pack another process published just
    /// before the move is put back ([`SetAside::Untouched`]).
    ///
    /// For the directories xberg vouches for: a wrong file there would otherwise keep being
    /// served as the pinned pack. A directory that cannot be written (permissions, a read-only
    /// file system) keeps the file, with a warning, and reports [`SetAside::Blocked`]. Any other
    /// failure is returned, including a denied move in a directory that can be written and, on
    /// Windows, a sharing violation from a process holding the pack open: both fail closed.
    pub(crate) fn set_aside_unverified(
        &self,
        lang: &str,
        model: TessdataModel,
        output_dir: &Path,
    ) -> std::io::Result<SetAside> {
        // ~keep One mover at a time, deciding on what is there now: a thread that saw the wrong
        // file earlier must not move the pack another thread has published since.
        static MOVING: Mutex<()> = Mutex::new(());
        let _alone = MOVING.lock().unwrap_or_else(PoisonError::into_inner);

        let path = output_dir.join(format!("{lang}.traineddata"));
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(SetAside::Untouched),
            Err(error) => return Err(error),
        }
        if self.pin(lang, model).is_none() || self.classify(lang, &path).is(model) {
            return Ok(SetAside::Untouched);
        }
        let moved = reserve_unverified_path(output_dir, lang).and_then(|aside| match rename_aside(&path, &aside) {
            Ok(()) => Ok(aside),
            Err(error) => {
                let _ = std::fs::remove_file(&aside);
                Err(error)
            }
        });
        let aside = match moved {
            Ok(aside) => aside,
            // ~keep Another process moved it first.
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(SetAside::Untouched),
            // ~keep A denied rename is read-only only when the directory cannot be written at all;
            // otherwise (a sticky directory, a file owned by someone else) the wrong pack is not
            // served as given.
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
                ) && !directory_is_writable(output_dir) =>
            {
                warn_blocked_once(&path, model, &error);
                return Ok(SetAside::Blocked);
            }
            Err(error) => return Err(error),
        };
        // ~keep MOVING does not reach other processes: one may have moved the wrong file and
        // published the pack between the classification above and the rename.
        if self.classify(lang, &aside).is(model) {
            put_back(&aside, &path, |landed| self.classify(lang, landed).is(model));
            return Ok(SetAside::Untouched);
        }
        tracing::warn!(
            path = %path.display(),
            moved_to = %aside.display(),
            model = %model,
            "A file in xberg's tessdata directory is not the pinned language pack; moved it aside to \
             fetch the pinned one"
        );
        Ok(SetAside::Moved)
    }

    /// [`Self::set_aside_unverified`] under the cross-process lock of `lang` in `output_dir`
    /// ([`lock_pack`]), returned so the caller holds it until it has published the pinned pack:
    /// another process then decides on what is there after the publication, instead of moving
    /// the pack just published aside and leaving the path missing until it puts it back.
    ///
    /// Nothing to move (no file, no pin, the pinned pack) takes no lock. A lock that cannot be
    /// taken is an error and moves nothing; a directory that cannot be written needs none, since
    /// no process without write access can move anything there.
    pub(crate) fn set_aside_locked(
        &self,
        lang: &str,
        model: TessdataModel,
        output_dir: &Path,
    ) -> std::io::Result<(SetAside, Option<PackLock>)> {
        let path = output_dir.join(format!("{lang}.traineddata"));
        if self.pin(lang, model).is_none()
            || std::fs::symlink_metadata(&path).is_err_and(|error| error.kind() == ErrorKind::NotFound)
            || self.classify(lang, &path).is(model)
        {
            return Ok((SetAside::Untouched, None));
        }
        let lock = lock_pack(output_dir, lang)?;
        Ok((self.set_aside_unverified(lang, model, output_dir)?, lock))
    }

    /// Copy the pinned `model` pack for `lang` into `output_dir` from the first of `sources`
    /// that holds exactly those bytes. Never downloads. Returns whether `output_dir` now holds
    /// the pack.
    pub(crate) fn adopt(&self, lang: &str, model: TessdataModel, output_dir: &Path, sources: &[PathBuf]) -> bool {
        let Some(&(_, sha256, size)) = self.pin(lang, model) else {
            return false;
        };
        let file_name = format!("{lang}.traineddata");
        let output_path = output_dir.join(&file_name);
        sources
            .iter()
            .filter(|source| source.as_path() != output_dir)
            .any(|source| adopt_verified(&source.join(&file_name), &output_path, sha256, size))
    }
}

/// What [`PinTables::set_aside_unverified`] did with a language's file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetAside {
    /// Nothing to move: no file, no pin, or the pinned pack.
    Untouched,
    /// The file was moved aside; the pack can be published in its place.
    Moved,
    /// The file is not the pinned pack, but the directory cannot be written, so it stays and is
    /// used as given.
    Blocked,
}

/// How long a mover waits for the lock of a pack another thread or process is replacing: the
/// limit of the one transfer the holder may be running, after which the request fails closed.
const PACK_LOCK_TIMEOUT: Duration = DOWNLOAD_TIMEOUT;
const PACK_LOCK_POLL: Duration = Duration::from_millis(25);

/// The lock files this process holds a [`PackLock`] on, with the condition their release
/// signals. The advisory lock alone does not order the threads of one process everywhere: on
/// NFS it is a per-process POSIX lock, so a second thread would take it again and closing its
/// descriptor would release the first thread's lock.
static HELD_PACK_LOCKS: LazyLock<(Mutex<std::collections::HashSet<PathBuf>>, std::sync::Condvar)> =
    LazyLock::new(Default::default);

/// An exclusive lock on one language's pack in a tessdata directory, shared by the threads of
/// this process and, through an advisory lock on `<lang>.traineddata.lock`, by every xberg
/// process; released when dropped (the advisory lock also when the process exits).
#[derive(Debug)]
pub(crate) struct PackLock {
    path: PathBuf,
    _file: Option<std::fs::File>,
}

impl Drop for PackLock {
    fn drop(&mut self) {
        let (held, released) = &*HELD_PACK_LOCKS;
        held.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.path);
        released.notify_all();
    }
}

/// Take the lock of `lang` in `output_dir`, waiting up to [`PACK_LOCK_TIMEOUT`] for the thread
/// or process that holds it. `None` when the lock file cannot be created because the directory
/// cannot be written (then no process without write access can move anything there).
///
/// The lock file is created once and kept: removing it would let two processes lock different
/// files of one name. One another user created is opened read-only, which locks as well. A file
/// system with no advisory locks is warned about once and serialized within this process only;
/// any other failure, and a wait past the deadline, is an error.
pub(crate) fn lock_pack(output_dir: &Path, lang: &str) -> std::io::Result<Option<PackLock>> {
    lock_pack_within(output_dir, lang, PACK_LOCK_TIMEOUT)
}

fn lock_pack_within(output_dir: &Path, lang: &str, timeout: Duration) -> std::io::Result<Option<PackLock>> {
    let deadline = Instant::now() + timeout;
    let path = output_dir.join(format!("{lang}.traineddata.lock"));
    let timed_out = |path: &Path| {
        std::io::Error::new(
            ErrorKind::TimedOut,
            format!(
                "timed out after {}s waiting for the lock {} of a pack another xberg thread or process is replacing",
                timeout.as_secs_f64(),
                path.display()
            ),
        )
    };
    {
        let (held, released) = &*HELD_PACK_LOCKS;
        let mut held = held.lock().unwrap_or_else(PoisonError::into_inner);
        while held.contains(&path) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(timed_out(&path));
            }
            #[cfg(test)]
            lock_waits_for_tests::record(&path);
            held = released
                .wait_timeout(held, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        held.insert(path.clone());
    }
    // ~keep From here the guard releases the in-process lock on every return.
    let mut lock = PackLock { path, _file: None };
    let Some(file) = open_lock_file(&lock.path, output_dir)? else {
        return Ok(None);
    };
    loop {
        match try_lock_file(&file, output_dir) {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(timed_out(&lock.path));
                }
                #[cfg(test)]
                lock_waits_for_tests::record(&lock.path);
                std::thread::sleep(PACK_LOCK_POLL);
            }
            Err(std::fs::TryLockError::Error(error)) if error.kind() == ErrorKind::Interrupted => {}
            Err(std::fs::TryLockError::Error(error)) if error.kind() == ErrorKind::Unsupported => {
                warn_unlocked_once(output_dir, &error);
                break;
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        }
    }
    lock._file = Some(file);
    Ok(Some(lock))
}

/// [`std::fs::File::try_lock`], or, in tests, the answer of a file system with no file locks.
fn try_lock_file(file: &std::fs::File, directory: &Path) -> Result<(), std::fs::TryLockError> {
    #[cfg(test)]
    if lock_waits_for_tests::takes_no_locks(directory) {
        return Err(std::fs::TryLockError::Error(ErrorKind::Unsupported.into()));
    }
    let _ = directory;
    file.try_lock()
}

/// Open (creating it) the lock file at `path` in `output_dir`, read-only when it exists but
/// cannot be written. `None` when it cannot be created because the directory cannot be written.
fn open_lock_file(path: &Path, output_dir: &Path) -> std::io::Result<Option<std::fs::File>> {
    let denied = |error: &std::io::Error| {
        matches!(
            error.kind(),
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
        )
    };
    match std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
    {
        Ok(file) => Ok(Some(file)),
        Err(error) if denied(&error) => match std::fs::File::open(path) {
            Ok(file) => Ok(Some(file)),
            Err(_) if !directory_is_writable(output_dir) => Ok(None),
            Err(_) => Err(error),
        },
        Err(error) => Err(error),
    }
}

/// Warn, once per directory in this process, that its file system takes no advisory locks.
fn warn_unlocked_once(directory: &Path, error: &std::io::Error) {
    static WARNED: LazyLock<Mutex<std::collections::HashSet<PathBuf>>> = LazyLock::new(Default::default);
    if WARNED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(directory.to_path_buf())
    {
        tracing::warn!(
            directory = %directory.display(),
            %error,
            "The file system of xberg's tessdata directory takes no file locks; a wrong pack is replaced \
             without excluding other processes sharing it"
        );
    }
}

#[cfg(test)]
mod lock_waits_for_tests {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex, PoisonError};

    static WAITED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

    pub(super) fn record(path: &Path) {
        WAITED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.to_path_buf());
    }

    pub(super) fn waited(path: &Path) -> bool {
        WAITED.lock().unwrap_or_else(PoisonError::into_inner).contains(path)
    }

    static NO_LOCKS: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

    /// Make `directory` act as a file system that takes no file locks.
    pub(super) fn take_no_locks(directory: &Path) {
        NO_LOCKS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(directory.to_path_buf());
    }

    pub(super) fn takes_no_locks(directory: &Path) -> bool {
        NO_LOCKS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(directory)
    }
}

/// Whether a file can be created in `directory`, probed by creating and removing one.
fn directory_is_writable(directory: &Path) -> bool {
    #[cfg(test)]
    if read_only_for_tests::contains(directory) {
        return false;
    }
    tempfile::Builder::new().tempfile_in(directory).is_ok()
}

fn rename_aside(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if from.parent().is_some_and(read_only_for_tests::denies_rename) {
        return Err(std::io::Error::from(ErrorKind::PermissionDenied));
    }
    std::fs::rename(from, to)
}

/// Create an empty `<lang>.traineddata.unverified` in `output_dir`, or, when an earlier set-aside
/// file holds that name, one made unique by the time and process, and return its path. The name
/// is created rather than only checked, so two processes setting files aside never pick the same
/// one and the second never replaces the first one's file.
fn reserve_unverified_path(output_dir: &Path, lang: &str) -> std::io::Result<PathBuf> {
    let reserve = |path: PathBuf| {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map(|_| path)
    };
    match reserve(output_dir.join(format!("{lang}.traineddata.unverified"))) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_nanos());
            reserve(output_dir.join(format!("{lang}.traineddata.unverified.{nanos}.{}", std::process::id())))
        }
        reserved => reserved,
    }
}

/// Return the pinned pack wrongly moved to `aside` to `path` without replacing a file published
/// there since, then drop the copy at `aside`. The copy is kept when it cannot be put back, or
/// when the file found at `path` instead is not the pack (`is_pinned`), so the pack is never lost.
fn put_back(aside: &Path, path: &Path, is_pinned: impl Fn(&Path) -> bool) {
    let restored = match std::fs::hard_link(aside, path) {
        Ok(()) => true,
        Err(error) if error.kind() == ErrorKind::AlreadyExists => is_pinned(path),
        Err(_) => match std::fs::read(aside).map(|bytes| publish(&bytes, path)) {
            Ok(Ok(true)) => true,
            Ok(Ok(false)) => is_pinned(path),
            _ => false,
        },
    };
    if restored {
        let _ = std::fs::remove_file(aside);
    }
}

/// Warn, once per file in this process, that a wrong file in a verified directory stays because
/// the directory cannot be written.
fn warn_blocked_once(path: &Path, model: TessdataModel, error: &std::io::Error) {
    static WARNED: LazyLock<Mutex<std::collections::HashSet<PathBuf>>> = LazyLock::new(Default::default);
    if WARNED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(path.to_path_buf())
    {
        tracing::warn!(
            path = %path.display(),
            model = %model,
            %error,
            "A file in xberg's tessdata directory is not the pinned language pack and cannot be moved \
             aside; it is used as given. Replace it with the pinned pack or make the directory writable"
        );
    }
}

/// Stamp and SHA-256 of the files [`memoized_sha256`] has read.
#[cfg(any(unix, windows))]
/// Stamp, SHA-256 and the insertion number that orders eviction.
type SeenDigest = (FileStamp, String, u64);
#[cfg(any(unix, windows))]
const MAX_MEMOIZED_DIGESTS: usize = 4096;

/// Remember `digest` for `path` at `state`, evicting one entry first when a new path finds the memo
/// full: a service that OCRs against successive directories would otherwise keep every path it ever
/// used, and dropping an entry only turns a later lookup into a read.
#[cfg(any(unix, windows))]
fn remember_digest(path: PathBuf, state: FileStamp, digest: String) {
    let mut seen = DIGESTS.lock().unwrap_or_else(PoisonError::into_inner);
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let order = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    remember_within(&mut seen, MAX_MEMOIZED_DIGESTS, path, (state, digest, order));
}

/// [`remember_digest`] into `seen`, which holds at most `capacity` entries.
#[cfg(any(unix, windows))]
fn remember_within(seen: &mut HashMap<PathBuf, SeenDigest>, capacity: usize, path: PathBuf, entry: SeenDigest) {
    if seen.len() >= capacity
        && !seen.contains_key(&path)
        && let Some(oldest) = seen
            .iter()
            .min_by_key(|(_, entry)| entry.2)
            .map(|(path, _)| path.clone())
    {
        seen.remove(&oldest);
    }
    seen.insert(path, entry);
}
#[cfg(any(unix, windows))]
static DIGESTS: LazyLock<Mutex<HashMap<PathBuf, SeenDigest>>> = LazyLock::new(Default::default);

std::thread_local! {
    /// Set while [`without_reading_packs`] runs on this thread.
    static MEMO_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether a digest was asked for under [`MEMO_ONLY`] that the memo did not hold.
    static MEMO_MISSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run `compute` with every pack digest taken from the memo, never by reading a file: stat calls
/// only, cheap enough for an async thread. `None` when it asked for a digest the memo did not
/// hold, since its answer then treated that file as unverified.
pub(crate) fn without_reading_packs<T>(compute: impl FnOnce() -> T) -> Option<T> {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            MEMO_ONLY.with(|memo_only| memo_only.set(self.0));
        }
    }

    let _restore = Restore(MEMO_ONLY.with(|memo_only| memo_only.replace(true)));
    let missed_outside = MEMO_MISSED.with(|missed| missed.replace(false));
    let result = compute();
    // ~keep An enclosing run must see this miss too, or it keeps an answer computed from ours.
    let missed = MEMO_MISSED.with(|missed| {
        let inner = missed.get();
        missed.set(missed_outside || inner);
        inner
    });
    (!missed).then_some(result)
}

/// Whether a model file must not be read here because [`without_reading_packs`] runs on this
/// thread. A memo that does not hold the file asks this before reading it; when it is true, the
/// miss is recorded, so the run's answer is discarded and computed again where reads are allowed.
pub(crate) fn must_not_read() -> bool {
    let memo_only = MEMO_ONLY.with(std::cell::Cell::get);
    if memo_only {
        MEMO_MISSED.with(|missed| missed.set(true));
    }
    memo_only
}

/// Whether the [`without_reading_packs`] run on this thread has already missed the memo, so its
/// answer will be discarded. False outside such a run. Lets a caller skip recording a side effect
/// computed from a file it could not identify.
pub(crate) fn memo_only_run_missed() -> bool {
    MEMO_ONLY.with(std::cell::Cell::get) && MEMO_MISSED.with(std::cell::Cell::get)
}

/// The SHA-256 of the regular file at `path`: on Unix and Windows read once per (path,
/// [`FileStamp`]) in this process, elsewhere read on every call, since a stamp there is only the
/// size and modification time, which a replacement (`cp -p`, robocopy, an extracted archive) can
/// keep. A file read too soon after it was written, or whose stamp has no change time, is read
/// again next time ([`FileStamp::settled_at`]).
///
/// The stamp is taken from the opened file, not from an earlier `stat` of the path, so a file
/// replaced between the two is never remembered under the stamp of the one it replaced.
/// A file longer than `limit` bytes has no digest.
fn memoized_sha256(path: &Path, limit: u64) -> Option<String> {
    // ~keep Taken before the read: a same-tick rewrite keeps the stamp, so only a read that began
    // outside the racy window is known to have seen the bytes the stamp names.
    #[cfg(any(unix, windows))]
    let read_at = std::time::SystemTime::now();
    let file = crate::cache::open_regular_file(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > limit {
        return None;
    }
    let state = FileStamp::of(&file, &metadata)?;
    #[cfg(any(unix, windows))]
    if let Some((seen, digest, _)) = DIGESTS.lock().unwrap_or_else(PoisonError::into_inner).get(path)
        && *seen == state
    {
        return Some(digest.clone());
    }
    if must_not_read() {
        return None;
    }
    let mut reader = (&file).take(limit.saturating_add(1));
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut read = 0_u64;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                hasher.update(&buffer[..count]);
                read += count as u64;
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    // ~keep A file that changed while it was read has no digest worth remembering under the
    // stamp taken before it.
    if read != metadata.len() || file.metadata().ok().and_then(|after| FileStamp::of(&file, &after)) != Some(state) {
        return None;
    }
    let digest = hex::encode(hasher.finalize());
    #[cfg(any(unix, windows))]
    if state.settled_at(read_at) {
        remember_digest(path.to_path_buf(), state, digest.clone());
    }
    Some(digest)
}

/// The SHA-256 of the regular file at `path`, as [`memoized_sha256`] reads it; `None` above
/// [`MAX_UNPINNED_MODEL_BYTES`].
///
/// The identity of a pack that is no pinned one: unlike a stamp, it survives a chmod, hard link,
/// restore or remount of the same bytes, and where a stamp is only the size and modification time
/// it sees a replacement that keeps both.
pub(crate) fn content_sha256(path: &Path) -> Option<String> {
    memoized_sha256(path, MAX_UNPINNED_MODEL_BYTES)
}

/// The pinned language packs of `model`, sorted by language code.
pub(crate) fn pinned_packs(model: TessdataModel) -> &'static [PinnedPack] {
    PINNED.packs(model)
}

pub(super) fn pinned_revision(model: TessdataModel) -> &'static str {
    match model {
        TessdataModel::Fast => TESSDATA_FAST_REVISION,
        TessdataModel::Best => TESSDATA_BEST_REVISION,
    }
}

fn pinned_pack(lang: &str, model: TessdataModel) -> Option<&'static PinnedPack> {
    PINNED.pin(lang, model)
}

pub(super) fn source_language(lang: &str) -> &str {
    // ~keep Upstream frk.traineddata is a Git symlink in tessdata_fast and absent from
    // tessdata_best; both publish the same Fraktur model as deu_latf.
    if lang == "frk" { "deu_latf" } else { lang }
}

pub(super) fn pinned_source_url(lang: &str, model: TessdataModel) -> String {
    format!(
        "https://github.com/tesseract-ocr/{}/raw/{}/{}.traineddata",
        model.repository(),
        pinned_revision(model),
        source_language(lang)
    )
}

/// Make the pinned `model` pack for `lang` present in `output_dir`: keep an existing file, else
/// copy a verified one from the first of `sources` holding it, else download it.
///
/// For [`TessdataModel::Best`] an existing file is kept only when it is the pinned pack; the
/// caller moves a wrong one aside first ([`PinTables::set_aside_unverified`]), and one that is
/// still there (another process wrote it meanwhile) is an error rather than reported as present.
///
/// Returns whether this call published a new file.
pub(crate) fn ensure_language_pack(
    lang: &str,
    model: TessdataModel,
    output_dir: &Path,
    sources: &[PathBuf],
) -> Result<bool, OcrError> {
    let output_path = output_dir.join(format!("{lang}.traineddata"));
    let published = materialize_once(&output_path, || {
        if PINNED.adopt(lang, model, output_dir, sources) {
            return Ok(true);
        }
        download_missing_language_pack(lang, model, output_dir)
    })?;
    // ~keep Also after a reported publication: adoption reports success when another writer
    // published first, and that file may not be the pack.
    if model == TessdataModel::Best
        && PINNED.pin(lang, model).is_some()
        && !PINNED.classify(lang, &output_path).is(model)
    {
        return Err(OcrError::TesseractInitializationFailed(format!(
            "'{}' is not the pinned {} language pack. Remove it",
            output_path.display(),
            model.repository()
        )));
    }
    Ok(published)
}

/// The lock of each output path a [`materialize_once`] caller holds or waits for.
static IN_FLIGHT: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);

/// Run `materialize` unless `output_path` is already a file, one caller at a time per path in
/// this process, so the pages of one document do not each download the same pack. A caller that
/// waited finds the file and returns `Ok(false)`.
fn materialize_once(
    output_path: &Path,
    materialize: impl FnOnce() -> Result<bool, OcrError>,
) -> Result<bool, OcrError> {
    if output_path.is_file() {
        return Ok(false);
    }
    let flight = Arc::clone(
        IN_FLIGHT
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(output_path.to_path_buf())
            .or_default(),
    );
    let result = {
        let _alone = flight.lock().unwrap_or_else(PoisonError::into_inner);
        if output_path.is_file() {
            Ok(false)
        } else {
            materialize()
        }
    };
    // ~keep Every caller clones and drops its handle with the map locked, so under the lock a
    // count of one (the map's) means no caller holds or waits for this lock any more.
    let mut in_flight = IN_FLIGHT.lock().unwrap_or_else(PoisonError::into_inner);
    let ours = in_flight
        .get(output_path)
        .is_some_and(|entry| Arc::ptr_eq(entry, &flight));
    drop(flight);
    if ours
        && in_flight
            .get(output_path)
            .is_some_and(|entry| Arc::strong_count(entry) == 1)
    {
        in_flight.remove(output_path);
    }
    result
}

/// Download failures of this process per (set, language), so a pack that just failed to download
/// is not requested again until [`FAILURE_TTL`] has passed.
struct FailureMemo {
    ttl: Duration,
    failed: Mutex<HashMap<(TessdataModel, String), (Instant, String)>>,
}

impl FailureMemo {
    fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            failed: Mutex::default(),
        }
    }

    /// The message of a failure recorded less than the time to live before `now`.
    fn recent(&self, lang: &str, model: TessdataModel, now: Instant) -> Option<String> {
        let mut failed = self.failed.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (model, lang.to_owned());
        match failed.get(&key) {
            Some((at, message)) if now.saturating_duration_since(*at) < self.ttl => Some(message.clone()),
            Some(_) => {
                failed.remove(&key);
                None
            }
            None => None,
        }
    }

    fn record(&self, lang: &str, model: TessdataModel, now: Instant, message: String) {
        self.failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((model, lang.to_owned()), (now, message));
    }
}

static DOWNLOAD_FAILURES: LazyLock<FailureMemo> = LazyLock::new(|| FailureMemo::new(FAILURE_TTL));

/// Run `download` unless the same pack failed to download within the memo's time to live.
///
/// A transfer or integrity failure is remembered: it is a property of the (set, language) pack,
/// not of the directory. A failure to write the file is not, since another directory may work.
fn download_unless_failed_recently(
    memo: &FailureMemo,
    lang: &str,
    model: TessdataModel,
    output_dir: &Path,
    now: impl Fn() -> Instant,
    download: impl FnOnce() -> Result<bool, DownloadError>,
) -> Result<bool, OcrError> {
    if let Some(message) = memo.recent(lang, model, now()) {
        return Err(download_failure(
            lang,
            model,
            output_dir,
            &format!(
                "{message} (not retried: a failed download is retried after {} s)",
                memo.ttl.as_secs()
            ),
        ));
    }
    download().map_err(|error| {
        let message = error.to_string();
        if !matches!(error, DownloadError::Publish(_)) {
            memo.record(lang, model, now(), message.clone());
        }
        download_failure(lang, model, output_dir, &message)
    })
}

fn download_failure(lang: &str, model: TessdataModel, output_dir: &Path, cause: &str) -> OcrError {
    OcrError::TesseractInitializationFailed(format!(
        "Failed to download pinned {} language pack '{lang}': {cause}. Missing file: {}. To provide it \
         without a download, run `xberg cache warm --tessdata-model {model} --tessdata-languages {lang}` \
         where the network is reachable (with an xberg CLI whose build has `cache warm`) and copy the \
         file to that path, or point TESSDATA_PREFIX or ocr.tessdata_path at a directory that holds \
         {lang}.traineddata",
        model.repository(),
        output_dir.join(format!("{lang}.traineddata")).display()
    ))
}

/// Publish a copy of `source` at `output_path` when the bytes read from it are exactly `size`
/// bytes with digest `expected_sha256`.
///
/// The bytes that are hashed are the bytes written, to a temporary file in the target directory
/// that is then published without replacing anything, so a source that is a symlink or changes
/// meanwhile can only ever produce a verified copy.
fn adopt_verified(source: &Path, output_path: &Path, expected_sha256: &str, size: u64) -> bool {
    let read = || -> std::io::Result<Option<Vec<u8>>> {
        // ~keep Check before opening: opening a FIFO or device blocks or has side effects.
        let metadata = std::fs::metadata(source)?;
        if !metadata.is_file() || metadata.len() != size {
            return Ok(None);
        }
        let file = crate::cache::open_regular_file(source)?;
        if !file.metadata()?.is_file() {
            return Ok(None);
        }
        let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or_default());
        file.take(size.saturating_add(1)).read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    };
    let bytes = match read() {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return false,
        Err(error) if error.kind() == ErrorKind::NotFound => return false,
        Err(error) => {
            tracing::debug!(source = %source.display(), %error, "Cannot read a tessdata file to adopt");
            return false;
        }
    };
    if bytes.len() as u64 != size || hex::encode(Sha256::digest(&bytes)) != expected_sha256 {
        return false;
    }
    match publish(&bytes, output_path) {
        Ok(_) => {
            tracing::debug!(source = %source.display(), target = %output_path.display(), "Adopted verified tessdata");
            true
        }
        Err(error) => {
            tracing::debug!(target = %output_path.display(), %error, "Cannot publish adopted tessdata");
            false
        }
    }
}

/// Returns whether this call published a newly downloaded pack.
fn download_missing_language_pack(lang: &str, model: TessdataModel, output_dir: &Path) -> Result<bool, OcrError> {
    let repository = model.repository();
    let &(_, sha256, size) = pinned_pack(lang, model)
        .ok_or_else(|| OcrError::InvalidLanguageCode(format!("No pinned {repository} language pack for '{lang}'")))?;
    let output_path = output_dir.join(format!("{lang}.traineddata"));
    if output_path.is_file() {
        return Ok(false);
    }
    // ~keep Ahead of the failure memo: a refusal is not a failed download.
    if crate::cache_dir::offline_mode() {
        return Err(OcrError::TesseractInitializationFailed(format!(
            "{}: tessdata pack '{lang}' is not cached at {}. \
             Use an xberg CLI with `cache warm` and OCR support to run \
             `xberg cache warm --tessdata-only --tessdata-model {model} --tessdata-languages {lang}` \
             where downloads are allowed, then put the pack at that path",
            crate::cache_dir::OFFLINE_MODE_MESSAGE,
            output_path.display()
        )));
    }

    let urls = [
        pinned_source_url(lang, model),
        format!(
            "https://raw.githubusercontent.com/tesseract-ocr/{repository}/{}/{}.traineddata",
            pinned_revision(model),
            source_language(lang)
        ),
    ];
    download_unless_failed_recently(&DOWNLOAD_FAILURES, lang, model, output_dir, Instant::now, || {
        download_with_retries(
            &download_agent(),
            [&urls[0], &urls[1]],
            &output_path,
            sha256,
            size,
            std::thread::sleep,
        )
    })
}

fn download_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_resolve(Some(REQUEST_PHASE_TIMEOUT))
        .timeout_connect(Some(REQUEST_PHASE_TIMEOUT))
        .timeout_recv_response(Some(REQUEST_PHASE_TIMEOUT))
        .timeout_per_read(Some(REQUEST_PHASE_TIMEOUT))
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .build()
        .into()
}

fn download_with_retries(
    agent: &ureq::Agent,
    [primary, mirror]: [&str; 2],
    output_path: &Path,
    sha256: &str,
    size: u64,
    mut sleep: impl FnMut(Duration),
) -> Result<bool, DownloadError> {
    let mut url = primary;
    for (attempt, delay) in RETRY_BACKOFF.into_iter().enumerate() {
        match download_file(agent, url, output_path, sha256, size) {
            Ok(created) => return Ok(created),
            Err(error) if error.is_transient() => {
                tracing::warn!(url, attempt = attempt + 1, %error, "Retrying tessdata download");
                sleep(delay);
            }
            Err(error) if attempt == 0 && error.can_try_mirror() => {
                tracing::warn!(url, %error, "Trying the alternate tessdata endpoint");
            }
            Err(error) => return Err(error),
        }
        url = mirror;
    }
    download_file(agent, mirror, output_path, sha256, size)
}

/// Verify the response before atomically publishing it without replacing an existing pack.
fn download_file(
    agent: &ureq::Agent,
    url: &str,
    output_path: &Path,
    expected_sha256: &str,
    max_bytes: u64,
) -> Result<bool, DownloadError> {
    let response = agent.get(url).call()?;
    if response.status() != 200 {
        return Err(ureq::Error::StatusCode(response.status().as_u16()).into());
    }
    let bytes = response
        .into_body()
        .with_config()
        .limit(max_bytes.min(MAX_TRAINEDDATA_BYTES))
        .read_to_vec()?;
    let actual_sha256 = hex::encode(Sha256::digest(&bytes));
    if actual_sha256 != expected_sha256 {
        return Err(DownloadError::Integrity {
            expected: expected_sha256.to_owned(),
            actual: actual_sha256,
        });
    }

    Ok(publish(&bytes, output_path)?)
}

/// Atomically publish `bytes` at `output_path` without replacing an existing pack. Returns whether
/// this call created the file.
pub(crate) fn publish(bytes: &[u8], output_path: &Path) -> std::io::Result<bool> {
    let directory = output_path
        .parent()
        .ok_or_else(|| std::io::Error::new(ErrorKind::InvalidInput, "missing language pack directory"))?;
    #[cfg(unix)]
    let mut temporary = {
        use std::os::unix::fs::PermissionsExt as _;

        // ~keep Match normal file creation so a shared tessdata cache respects the caller's umask.
        tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o666))
            .tempfile_in(directory)?
    };
    #[cfg(not(unix))]
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(bytes)?;
    match temporary.persist_noclobber(output_path) {
        Ok(_) => Ok(true),
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists && output_path.is_file() => Ok(false),
        Err(error) => Err(error.error),
    }
}

/// Directories in which moving a pack aside fails in tests, as on a read-only cache.
///
/// Permissions cannot stop root from renaming, so tests of a cache that cannot be written
/// register its directory here instead and run the same for every user.
#[cfg(test)]
pub(crate) mod read_only_for_tests {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex, PoisonError};

    static READ_ONLY: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

    /// Make every later move aside of a pack in `directory` fail with permission denied.
    pub(crate) fn insert(directory: &Path) {
        READ_ONLY
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(directory.to_path_buf());
    }

    static RENAME_ONLY: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

    /// Make every later move aside in `directory` fail with permission denied while the
    /// directory stays writable, as with a sticky directory or a file owned by someone else.
    pub(crate) fn insert_rename_only(directory: &Path) {
        RENAME_ONLY
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(directory.to_path_buf());
    }

    pub(super) fn contains(directory: &Path) -> bool {
        READ_ONLY
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(directory)
    }

    pub(super) fn denies_rename(directory: &Path) -> bool {
        contains(directory)
            || RENAME_ONLY
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(directory)
    }
}

#[cfg(test)]
mod tests {
    use super::{download_agent, download_file};
    use sha2::{Digest as _, Sha256};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::process::{Child, Command, ExitStatus};
    use std::time::Duration;
    use web_time::Instant;

    const CHILD_OUTPUT: &str = "XBERG_TESSDATA_PROXY_TEST_OUTPUT";
    const TEST_NAME: &str =
        "ocr::tessdata_download::tests::should_decode_percent_encoded_proxy_credentials_when_downloading";
    const DOWNLOAD_URL: &str = "http://tessdata.invalid/eng.traineddata";
    const PAYLOAD: &[u8] = b"synthetic traineddata\0\xff";
    const TIMEOUT: Duration = Duration::from_secs(15);
    const POLL_INTERVAL: Duration = Duration::from_millis(10);

    #[test]
    fn pinned_packs_cover_all_supported_languages() {
        use super::{TessdataModel, pinned_pack, pinned_packs};

        let extra = ["chi_sim_vert", "chi_tra_vert", "deu_latf", "jpn_vert", "kor_vert"];
        for model in [TessdataModel::Fast, TessdataModel::Best] {
            let packs = pinned_packs(model);
            assert!(packs.windows(2).all(|pair| pair[0].0 < pair[1].0), "{model}");
            for lang in crate::ocr_language::tesseract_names().chain(extra) {
                let (_, digest, size) =
                    pinned_pack(lang, model).unwrap_or_else(|| panic!("missing pinned {model} pack for {lang}"));
                assert_eq!(digest.len(), 64, "{model} {lang}");
                assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()), "{model} {lang}");
                assert!(*size > 0 && *size <= super::MAX_TRAINEDDATA_BYTES, "{model} {lang}");
            }
        }
        let languages = |model| pinned_packs(model).iter().map(|pack| pack.0).collect::<Vec<_>>();
        assert_eq!(languages(TessdataModel::Fast), languages(TessdataModel::Best));
        assert_eq!(
            pinned_pack("eng", TessdataModel::Fast),
            Some(&(
                "eng",
                "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2",
                4_113_088
            ))
        );
        assert_eq!(
            pinned_pack("eng", TessdataModel::Best),
            Some(&(
                "eng",
                "8280aed0782fe27257a68ea10fe7ef324ca0f8d85bd2fd145d1c2b560bcb66ba",
                15_400_601
            ))
        );
        assert_eq!(
            pinned_pack("frk", TessdataModel::Best).map(|pack| (pack.1, pack.2)),
            pinned_pack("deu_latf", TessdataModel::Best).map(|pack| (pack.1, pack.2))
        );
    }

    #[test]
    fn each_model_downloads_from_its_own_pinned_repository() {
        use super::{TessdataModel, pinned_source_url};

        assert_eq!(
            pinned_source_url("eng", TessdataModel::Fast),
            "https://github.com/tesseract-ocr/tessdata_fast/raw/87416418657359cb625c412a48b6e1d6d41c29bd/eng.traineddata"
        );
        assert_eq!(
            pinned_source_url("frk", TessdataModel::Best),
            "https://github.com/tesseract-ocr/tessdata_best/raw/e12c65a915945e4c28e237a9b52bc4a8f39a0cec/deu_latf.traineddata"
        );
    }

    #[test]
    fn only_osd_and_equ_are_shared_between_the_sets() {
        assert_eq!(super::PINNED.shared_languages().collect::<Vec<_>>(), ["equ", "osd"]);
    }

    #[test]
    fn a_pinned_pack_is_adopted_through_its_pin() {
        use super::{PinTables, TessdataModel};

        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        std::fs::write(source.path().join("eng.traineddata"), PAYLOAD).unwrap();
        let digest = payload_digest();
        let fast = [("eng", digest.as_str(), PAYLOAD.len() as u64)];
        let wrong_size = [("eng", digest.as_str(), PAYLOAD.len() as u64 + 1)];
        let pins = PinTables {
            fast: &fast,
            best: &wrong_size,
        };
        let sources = [target.path().to_path_buf(), source.path().to_path_buf()];

        assert!(!pins.adopt("eng", TessdataModel::Best, target.path(), &sources));
        assert!(!pins.adopt("deu", TessdataModel::Fast, target.path(), &sources));
        assert_eq!(target.path().read_dir().unwrap().count(), 0);
        assert!(pins.adopt("eng", TessdataModel::Fast, target.path(), &sources));
        assert_eq!(std::fs::read(target.path().join("eng.traineddata")).unwrap(), PAYLOAD);
        assert_eq!(pins.shared_languages().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_source_is_skipped_without_opening_it() {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let fifo = source.path().join("eng.traineddata");
        let status = std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(status.success());

        let output = target.path().join("eng.traineddata");
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(super::adopt_verified(&fifo, &output, &payload_digest(), 0));
        });
        let adopted = finished
            .recv_timeout(TIMEOUT)
            .expect("adopting a FIFO must not block on opening it");
        assert!(!adopted);
        assert_eq!(target.path().read_dir().unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_has_no_digest_and_is_not_waited_for() {
        let directory = tempfile::tempdir().unwrap();
        let fifo = directory.path().join("eng.traineddata");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );

        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(super::memoized_sha256(&fifo, 1 << 20));
        });
        let digest = finished.recv_timeout(TIMEOUT).expect("hashing a FIFO must not block");
        assert_eq!(digest, None);
    }

    #[test]
    fn a_verified_file_is_adopted_as_an_independent_copy() {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let original = source.path().join("eng.traineddata");
        std::fs::write(&original, PAYLOAD).unwrap();
        let output = target.path().join("eng.traineddata");

        assert!(super::adopt_verified(
            &original,
            &output,
            &payload_digest(),
            PAYLOAD.len() as u64
        ));

        assert_eq!(std::fs::read(&output).unwrap(), PAYLOAD);
        std::fs::write(&original, b"rewritten later").unwrap();
        assert_eq!(
            std::fs::read(&output).unwrap(),
            PAYLOAD,
            "the adopted file must be a copy"
        );
        assert_eq!(
            target.path().read_dir().unwrap().count(),
            1,
            "no temporary file may remain"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_source_is_copied_not_linked() {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let real = source.path().join("real.traineddata");
        std::fs::write(&real, PAYLOAD).unwrap();
        let link = source.path().join("eng.traineddata");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let output = target.path().join("eng.traineddata");

        assert!(super::adopt_verified(
            &link,
            &output,
            &payload_digest(),
            PAYLOAD.len() as u64
        ));

        assert!(!output.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&output).unwrap(), PAYLOAD);
    }

    #[test]
    fn an_unverified_file_is_never_adopted() {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let original = source.path().join("eng.traineddata");
        let output = target.path().join("eng.traineddata");
        let wrong_bytes = vec![b'x'; PAYLOAD.len()];
        std::fs::write(&original, &wrong_bytes).unwrap();

        assert!(!super::adopt_verified(
            &original,
            &output,
            &payload_digest(),
            PAYLOAD.len() as u64
        ));
        assert!(!super::adopt_verified(
            &source.path().join("missing.traineddata"),
            &output,
            &payload_digest(),
            PAYLOAD.len() as u64
        ));
        assert_eq!(target.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn adoption_never_replaces_an_existing_target() {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let original = source.path().join("eng.traineddata");
        std::fs::write(&original, PAYLOAD).unwrap();
        let output = target.path().join("eng.traineddata");
        std::fs::write(&output, b"locally supplied pack").unwrap();

        assert!(super::adopt_verified(
            &original,
            &output,
            &payload_digest(),
            PAYLOAD.len() as u64
        ));
        assert_eq!(std::fs::read(&output).unwrap(), b"locally supplied pack");
    }

    #[test]
    fn a_pinned_pack_is_adopted_from_the_first_source_that_matches_its_own_set() {
        use super::{PINNED, TessdataModel};

        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        std::fs::write(source.path().join("eng.traineddata"), b"not a pinned model").unwrap();
        let sources = [source.path().to_path_buf()];

        assert!(!PINNED.adopt("eng", TessdataModel::Fast, target.path(), &sources));
        assert!(!PINNED.adopt("eng", TessdataModel::Best, target.path(), &sources));
        assert_eq!(target.path().read_dir().unwrap().count(), 0);
    }

    const OFFLINE_ROOT: &str = "XBERG_TESSDATA_OFFLINE_TEST_ROOT";

    #[test]
    fn offline_mode_refuses_a_missing_language_pack() {
        let directory = tempfile::tempdir().unwrap();

        crate::utils::test_support::run_child_test(
            "ocr::tessdata_download::tests::offline_missing_language_pack_child",
            OFFLINE_ROOT,
            directory.path(),
            |command| {
                // An unreachable proxy turns any request into a transport error.
                command
                    .env("XBERG_OFFLINE", "1")
                    .env_remove("HF_HUB_OFFLINE")
                    .env_remove("HUGGINGFACE_HUB_OFFLINE")
                    .env("HTTPS_PROXY", "http://127.0.0.1:1");
            },
        );

        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    #[ignore = "run in an isolated subprocess by offline_mode_refuses_a_missing_language_pack"]
    fn offline_missing_language_pack_child() {
        let Some(directory) = crate::utils::test_support::child_test_root(OFFLINE_ROOT) else {
            return;
        };

        let error = super::ensure_language_pack("eng", super::TessdataModel::Fast, &directory, &[])
            .expect_err("offline mode must not download");

        let expected = format!(
            "offline mode is enabled (XBERG_OFFLINE or HF_HUB_OFFLINE): \
             tessdata pack 'eng' is not cached at {}. \
             Use an xberg CLI with `cache warm` and OCR support to run \
             `xberg cache warm --tessdata-only --tessdata-model fast --tessdata-languages eng` \
             where downloads are allowed, then put the pack at that path",
            directory.join("eng.traineddata").display()
        );
        assert!(error.to_string().contains(&expected), "{error}");
    }

    #[test]
    fn a_cached_fast_model_is_kept_without_reverification() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("jpn_vert.traineddata");
        std::fs::write(&output, b"locally supplied vertical model").unwrap();
        assert!(!super::ensure_language_pack("jpn_vert", super::TessdataModel::Fast, directory.path(), &[]).unwrap());
        assert_eq!(std::fs::read(output).unwrap(), b"locally supplied vertical model");
        assert_eq!(directory.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn an_existing_best_file_that_is_not_the_pinned_pack_is_not_reported_present() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("jpn_vert.traineddata");
        std::fs::write(&output, b"locally supplied vertical model").unwrap();
        let error = super::ensure_language_pack("jpn_vert", super::TessdataModel::Best, directory.path(), &[])
            .expect_err("an unpinned file must not pass for the best pack");
        assert!(error.to_string().contains("tessdata_best"), "{error}");
        assert_eq!(std::fs::read(output).unwrap(), b"locally supplied vertical model");
        assert_eq!(directory.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn a_replacement_that_keeps_size_and_modification_time_is_classified_again() {
        use super::{PinTables, VerifiedSet};

        let directory = tempfile::tempdir().unwrap();
        let fast_digest = hex::encode(Sha256::digest(b"fast english"));
        let fast = [("eng", fast_digest.as_str(), 12)];
        let pins = PinTables { fast: &fast, best: &[] };
        let pack = directory.path().join("eng.traineddata");
        std::fs::write(&pack, b"fast english").unwrap();
        #[cfg(any(unix, windows))]
        crate::ocr::processor::validation::wait_until_settled(&pack);
        assert_eq!(pins.classify("eng", &pack), VerifiedSet::Fast);

        let modified = std::fs::metadata(&pack).unwrap().modified().unwrap();
        let staged = directory.path().join("staged");
        std::fs::write(&staged, b"user english").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&staged)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        std::fs::rename(&staged, &pack).unwrap();
        let replaced = std::fs::metadata(&pack).unwrap();
        assert_eq!((replaced.len(), replaced.modified().unwrap()), (12, modified));

        assert_eq!(
            pins.classify("eng", &pack),
            VerifiedSet::Unknown,
            "the memo must not vouch for the bytes it read before"
        );
    }

    #[test]
    fn a_miss_in_a_nested_memo_only_pass_discards_the_enclosing_answer() {
        use super::{PinTables, VerifiedSet, without_reading_packs};

        let directory = tempfile::tempdir().unwrap();
        let fast_digest = hex::encode(Sha256::digest(b"fast english"));
        let fast = [("eng", fast_digest.as_str(), 12)];
        let pins = PinTables { fast: &fast, best: &[] };
        let pack = directory.path().join("eng.traineddata");
        std::fs::write(&pack, b"fast english").unwrap();

        assert_eq!(
            without_reading_packs(
                || without_reading_packs(|| pins.classify("eng", &pack)).unwrap_or(VerifiedSet::Unknown)
            ),
            None
        );
    }

    #[test]
    fn a_file_one_byte_over_the_limit_has_no_digest() {
        let directory = tempfile::tempdir().unwrap();
        let pack = directory.path().join("eng.traineddata");
        std::fs::write(&pack, b"12345").unwrap();

        assert_eq!(super::memoized_sha256(&pack, 4), None);
        assert_eq!(
            super::memoized_sha256(&pack, 5),
            Some(hex::encode(Sha256::digest(b"12345")))
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_digest_read_right_after_the_file_was_written_is_not_remembered() {
        use super::without_reading_packs;

        let directory = tempfile::tempdir().unwrap();
        let pack = directory.path().join("eng.traineddata");
        std::fs::write(&pack, b"fast english").unwrap();
        let digest = Some(hex::encode(Sha256::digest(b"fast english")));

        assert_eq!(super::memoized_sha256(&pack, 64), digest);
        assert_eq!(
            without_reading_packs(|| super::memoized_sha256(&pack, 64)),
            None,
            "a write in the same timestamp tick would keep the stamp, so the digest is read again"
        );
        crate::ocr::processor::validation::wait_until_settled(&pack);
        assert_eq!(super::memoized_sha256(&pack, 64), digest);
        assert_eq!(
            without_reading_packs(|| super::memoized_sha256(&pack, 64)),
            Some(digest),
            "a settled file is remembered"
        );
    }

    #[test]
    fn a_pinned_size_file_that_is_no_pinned_pack_carries_the_digest_read_to_tell() {
        use super::{PackIdentity, PinTables, VerifiedSet};

        let directory = tempfile::tempdir().unwrap();
        let fast_digest = hex::encode(Sha256::digest(b"fast english"));
        let fast = [("eng", fast_digest.as_str(), 12)];
        let pins = PinTables { fast: &fast, best: &[] };
        let pack = directory.path().join("eng.traineddata");

        std::fs::write(&pack, b"user english").unwrap();
        assert_eq!(
            pins.pack_identity("eng", &pack),
            PackIdentity::Unpinned(Some(hex::encode(Sha256::digest(b"user english"))))
        );
        std::fs::write(&pack, b"a user-trained model of another size").unwrap();
        assert_eq!(
            pins.pack_identity("eng", &pack),
            PackIdentity::Unpinned(None),
            "a file of no pinned size is not read"
        );
        std::fs::write(&pack, b"fast english").unwrap();
        assert_eq!(
            pins.pack_identity("eng", &pack),
            PackIdentity::Pinned(VerifiedSet::Fast, fast_digest.as_str())
        );
    }

    // ~keep A sparse file costs no disk on Unix file systems; NTFS would allocate the whole length.
    #[cfg(unix)]
    #[test]
    fn a_file_above_the_unpinned_model_ceiling_has_no_content_digest() {
        let directory = tempfile::tempdir().unwrap();
        let pack = directory.path().join("custom.traineddata");
        let file = std::fs::File::create(&pack).unwrap();
        file.set_len(super::MAX_UNPINNED_MODEL_BYTES + 1).unwrap();
        drop(file);

        assert_eq!(super::content_sha256(&pack), None);
        std::fs::write(&pack, b"custom model").unwrap();
        assert_eq!(
            super::content_sha256(&pack),
            Some(hex::encode(Sha256::digest(b"custom model")))
        );
    }

    #[test]
    fn a_memo_only_pass_never_reads_a_pack_and_reports_a_miss() {
        use super::{PinTables, VerifiedSet, without_reading_packs};

        let directory = tempfile::tempdir().unwrap();
        let fast_digest = hex::encode(Sha256::digest(b"fast english"));
        let fast = [("eng", fast_digest.as_str(), 12)];
        let pins = PinTables { fast: &fast, best: &[] };
        let pack = directory.path().join("eng.traineddata");
        std::fs::write(&pack, b"fast english").unwrap();

        assert_eq!(without_reading_packs(|| pins.classify("eng", &pack)), None, "cold memo");
        #[cfg(any(unix, windows))]
        crate::ocr::processor::validation::wait_until_settled(&pack);
        assert_eq!(
            without_reading_packs(|| pins.classify("custom", &pack)),
            Some(VerifiedSet::Unknown),
            "a language with no pin needs no digest"
        );
        assert_eq!(
            pins.classify("eng", &pack),
            VerifiedSet::Fast,
            "outside, the file is read"
        );
        #[cfg(any(unix, windows))]
        assert_eq!(
            without_reading_packs(|| pins.classify("eng", &pack)),
            Some(VerifiedSet::Fast),
            "warm memo"
        );
        #[cfg(not(any(unix, windows)))]
        assert_eq!(
            without_reading_packs(|| pins.classify("eng", &pack)),
            None,
            "a size-and-time stamp cannot vouch for bytes read before"
        );
    }

    #[test]
    fn a_pack_is_classified_by_its_pinned_size_and_digest() {
        use super::{PinTables, TessdataModel, VerifiedSet};

        let directory = tempfile::tempdir().unwrap();
        let digest = |bytes: &[u8]| hex::encode(Sha256::digest(bytes));
        let (fast_eng, best_eng, shared) = (digest(b"fast english"), digest(b"best english!"), digest(b"osd"));
        let fast = [("eng", fast_eng.as_str(), 12), ("osd", shared.as_str(), 3)];
        let best = [("eng", best_eng.as_str(), 13), ("osd", shared.as_str(), 3)];
        let pins = PinTables {
            fast: &fast,
            best: &best,
        };
        let path = |lang: &str| directory.path().join(format!("{lang}.traineddata"));
        let classify = |lang: &str, bytes: &[u8]| {
            std::fs::write(path(lang), bytes).unwrap();
            pins.classify(lang, &path(lang))
        };

        assert_eq!(pins.classify("eng", &path("eng")), VerifiedSet::Unknown, "missing");
        assert_eq!(classify("eng", b"fast english"), VerifiedSet::Fast);
        assert_eq!(pins.classify("eng", &path("eng")), VerifiedSet::Fast, "memoized");
        assert_eq!(classify("eng", b"best english!"), VerifiedSet::Best);
        // ~keep Consecutive writes differ in length: two writes within one clock tick of the
        // file system can share a modification time, which is all the memo could tell apart.
        assert_eq!(
            classify("eng", b"user trained"),
            VerifiedSet::Unknown,
            "pinned size, other bytes"
        );
        assert_eq!(classify("eng", b"BEST ENGLISH!"), VerifiedSet::Unknown);
        assert_eq!(classify("eng", b""), VerifiedSet::Unknown);
        assert_eq!(classify("osd", b"osd"), VerifiedSet::Shared);
        assert_eq!(classify("custom", b"fast english"), VerifiedSet::Unknown, "no pin");
        std::fs::create_dir(path("deu")).unwrap();
        assert_eq!(pins.classify("deu", &path("deu")), VerifiedSet::Unknown, "not a file");

        assert!(VerifiedSet::Shared.is(TessdataModel::Best) && VerifiedSet::Shared.is(TessdataModel::Fast));
        assert!(VerifiedSet::Best.is(TessdataModel::Best) && !VerifiedSet::Best.is(TessdataModel::Fast));
        assert!(!VerifiedSet::Fast.is(TessdataModel::Best) && !VerifiedSet::Unknown.is(TessdataModel::Fast));
    }

    #[test]
    fn only_a_wrong_file_for_a_pinned_language_is_set_aside() {
        use super::{PinTables, SetAside, TessdataModel};

        let directory = tempfile::tempdir().unwrap();
        let digest = |bytes: &[u8]| hex::encode(Sha256::digest(bytes));
        let (fast_pack, best_pack) = (digest(b"fast"), digest(b"best!"));
        let fast = [("eng", fast_pack.as_str(), 4)];
        let best = [("eng", best_pack.as_str(), 5)];
        let pins = PinTables {
            fast: &fast,
            best: &best,
        };
        let pack = |lang: &str| directory.path().join(format!("{lang}.traineddata"));
        let set_aside = |lang: &str| {
            pins.set_aside_unverified(lang, TessdataModel::Best, directory.path())
                .unwrap()
        };
        let set_aside_files = || {
            let mut contents: Vec<Vec<u8>> = directory
                .path()
                .read_dir()
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.to_string_lossy().contains(".traineddata.unverified"))
                .map(|path| std::fs::read(path).unwrap())
                .collect();
            contents.sort();
            contents
        };

        assert_eq!(set_aside("eng"), SetAside::Untouched, "nothing there");
        std::fs::write(pack("custom"), b"user trained").unwrap();
        assert_eq!(set_aside("custom"), SetAside::Untouched, "no pin to hold it to");
        std::fs::write(pack("eng"), b"best!").unwrap();
        assert_eq!(set_aside("eng"), SetAside::Untouched, "the pinned pack stays");
        assert_eq!(std::fs::read(pack("eng")).unwrap(), b"best!");

        std::fs::remove_file(pack("eng")).unwrap();
        std::fs::write(pack("eng"), b"fast").unwrap();
        assert_eq!(set_aside("eng"), SetAside::Moved);
        assert!(!pack("eng").exists());
        assert_eq!(
            std::fs::read(directory.path().join("eng.traineddata.unverified")).unwrap(),
            b"fast"
        );
        std::fs::write(pack("eng"), b"").unwrap();
        assert_eq!(
            set_aside("eng"),
            SetAside::Moved,
            "an earlier set-aside file does not block the next"
        );
        assert!(!pack("eng").exists());
        assert_eq!(
            set_aside_files(),
            [b"".to_vec(), b"fast".to_vec()],
            "the earlier set-aside file is kept, not overwritten"
        );
    }

    #[test]
    fn each_set_aside_name_is_reserved_so_no_mover_replaces_another() {
        let directory = tempfile::tempdir().unwrap();

        let first = super::reserve_unverified_path(directory.path(), "eng").unwrap();
        let second = super::reserve_unverified_path(directory.path(), "eng").unwrap();

        assert_eq!(first, directory.path().join("eng.traineddata.unverified"));
        assert_ne!(
            first, second,
            "a name checked free but not yet used is not handed out twice"
        );
        assert!(first.is_file() && second.is_file());
    }

    #[test]
    fn a_pinned_pack_moved_aside_by_a_race_is_put_back_without_replacing_a_newer_one() {
        let directory = tempfile::tempdir().unwrap();
        let (pack, aside) = (
            directory.path().join("eng.traineddata"),
            directory.path().join("eng.traineddata.unverified"),
        );

        let is_pinned = |path: &std::path::Path| std::fs::read(path).is_ok_and(|bytes| bytes == b"best!");

        std::fs::write(&aside, b"best!").unwrap();
        super::put_back(&aside, &pack, is_pinned);
        assert_eq!(std::fs::read(&pack).unwrap(), b"best!");
        assert!(!aside.exists(), "the copy set aside is dropped once the pack is back");

        std::fs::write(&aside, b"older").unwrap();
        super::put_back(&aside, &pack, is_pinned);
        assert_eq!(std::fs::read(&pack).unwrap(), b"best!", "a pack published since stays");
        assert!(!aside.exists());

        std::fs::remove_file(&pack).unwrap();
        std::fs::write(&pack, b"wrong").unwrap();
        std::fs::write(&aside, b"best!").unwrap();
        super::put_back(&aside, &pack, is_pinned);
        assert_eq!(std::fs::read(&pack).unwrap(), b"wrong");
        assert_eq!(
            std::fs::read(&aside).unwrap(),
            b"best!",
            "the pack is kept when a wrong file landed in its place"
        );
    }

    #[test]
    fn a_wrong_file_in_a_directory_that_cannot_be_written_stays() {
        use super::{PinTables, SetAside, TessdataModel};

        let directory = tempfile::tempdir().unwrap();
        let best_pack = hex::encode(Sha256::digest(b"best!"));
        let best = [("eng", best_pack.as_str(), 5)];
        let pins = PinTables { fast: &[], best: &best };
        let pack = directory.path().join("eng.traineddata");
        std::fs::write(&pack, b"fast").unwrap();
        super::read_only_for_tests::insert(directory.path());

        let outcome = pins.set_aside_unverified("eng", TessdataModel::Best, directory.path());
        assert_eq!(outcome.unwrap(), SetAside::Blocked);
        assert_eq!(std::fs::read(&pack).unwrap(), b"fast");
        let left: Vec<_> = directory
            .path()
            .read_dir()
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(
            left,
            [pack],
            "the reserved set-aside name is removed when the move fails"
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn the_digest_memo_is_bounded() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("eng.traineddata");
        std::fs::write(&file, b"model").unwrap();
        let stamp = super::FileStamp::of_path(&file).unwrap();
        // ~keep A private map: the process-wide memo is shared with tests that read it back.
        let mut seen = std::collections::HashMap::new();
        for index in 0..10 {
            super::remember_within(
                &mut seen,
                4,
                directory.path().join(format!("{index}.traineddata")),
                (stamp, "digest".into(), index),
            );
            assert!(seen.len() <= 4);
        }
        for index in 0..6 {
            assert!(!seen.contains_key(&directory.path().join(format!("{index}.traineddata"))));
        }
        for index in 6..10 {
            assert!(
                seen.contains_key(&directory.path().join(format!("{index}.traineddata"))),
                "the newest entries are kept"
            );
        }

        let kept: Vec<_> = seen.keys().cloned().collect();
        super::remember_within(&mut seen, 4, kept[0].clone(), (stamp, "newer digest".into(), 99));
        assert_eq!(seen.len(), 4, "re-inserting a known path evicts nothing");
        assert!(kept.iter().all(|path| seen.contains_key(path)));
    }

    #[test]
    fn a_denied_move_in_a_writable_directory_fails_closed() {
        use super::{PinTables, TessdataModel};

        let directory = tempfile::tempdir().unwrap();
        let best_pack = hex::encode(Sha256::digest(b"best!"));
        let best = [("eng", best_pack.as_str(), 5)];
        let pins = PinTables { fast: &[], best: &best };
        let pack = directory.path().join("eng.traineddata");
        std::fs::write(&pack, b"fast").unwrap();
        super::read_only_for_tests::insert_rename_only(directory.path());

        let outcome = pins.set_aside_unverified("eng", TessdataModel::Best, directory.path());
        assert_eq!(outcome.unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read(&pack).unwrap(), b"fast");
        assert_eq!(
            directory.path().read_dir().unwrap().count(),
            1,
            "no reserved name is left"
        );
    }

    /// Wait until a thread has blocked on the pack lock at `path`.
    fn until_waiting(path: &std::path::Path) {
        let deadline = Instant::now() + TIMEOUT;
        while !super::lock_waits_for_tests::waited(path) {
            assert!(Instant::now() < deadline, "no thread waited for {}", path.display());
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    #[test]
    fn a_set_aside_keeps_other_threads_out_until_its_caller_drops_the_lock() {
        use super::{PinTables, SetAside, TessdataModel};
        use std::sync::mpsc;

        let directory = tempfile::tempdir().unwrap();
        let best_pack = hex::encode(Sha256::digest(b"best!"));
        let best = [("eng", best_pack.as_str(), 5)];
        let pins = PinTables { fast: &[], best: &best };
        std::fs::write(directory.path().join("eng.traineddata"), b"fast").unwrap();

        let (outcome, lock) = pins
            .set_aside_locked("eng", TessdataModel::Best, directory.path())
            .unwrap();
        assert_eq!(outcome, SetAside::Moved);
        assert!(
            lock.is_some(),
            "the mover holds the lock until it has published the pack"
        );

        let (locked_tx, locked_rx) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let lock = super::lock_pack(directory.path(), "eng").unwrap();
                locked_tx.send(()).unwrap();
                drop(lock);
            });
            until_waiting(&directory.path().join("eng.traineddata.lock"));
            assert!(
                locked_rx.try_recv().is_err(),
                "another thread of this process waits while the path is missing"
            );
            drop(lock);
            locked_rx.recv_timeout(TIMEOUT).unwrap();
        });
    }

    #[test]
    fn a_mover_that_waited_for_the_lock_keeps_the_pack_published_meanwhile() {
        use super::{PinTables, SetAside, TessdataModel};

        let directory = tempfile::tempdir().unwrap();
        let best_pack = hex::encode(Sha256::digest(b"best!"));
        let best = [("eng", best_pack.as_str(), 5)];
        let pins = PinTables { fast: &[], best: &best };
        let pack = directory.path().join("eng.traineddata");
        std::fs::write(&pack, b"fast").unwrap();

        let publisher = super::lock_pack(directory.path(), "eng").unwrap();
        let outcome = std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                pins.set_aside_locked("eng", TessdataModel::Best, directory.path())
                    .map(|(outcome, _lock)| outcome)
            });
            until_waiting(&directory.path().join("eng.traineddata.lock"));
            std::fs::remove_file(&pack).unwrap();
            std::fs::write(&pack, b"best!").unwrap();
            drop(publisher);
            waiter.join().unwrap()
        });

        assert_eq!(outcome.unwrap(), SetAside::Untouched);
        assert_eq!(
            std::fs::read(&pack).unwrap(),
            b"best!",
            "the published pack is not moved"
        );
    }

    #[test]
    fn a_lock_another_process_holds_is_waited_for_until_the_deadline() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("eng.traineddata.lock");
        // ~keep Its own open file description, as another process has.
        let other = std::fs::File::create(&path).unwrap();
        other.lock().unwrap();

        let error = super::lock_pack_within(directory.path(), "eng", Duration::from_millis(100)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("eng.traineddata.lock"), "{error}");
        drop(other);
        assert!(
            super::lock_pack_within(directory.path(), "eng", Duration::from_millis(100))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_lock_this_process_holds_is_waited_for_until_the_deadline() {
        let directory = tempfile::tempdir().unwrap();
        let held = super::lock_pack(directory.path(), "eng").unwrap();
        let waited = std::thread::scope(|scope| {
            scope
                .spawn(|| super::lock_pack_within(directory.path(), "eng", Duration::from_millis(100)))
                .join()
                .unwrap()
        });
        assert_eq!(waited.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        drop(held);
        assert!(super::lock_pack(directory.path(), "eng").unwrap().is_some());
    }

    #[test]
    fn threads_of_one_process_exclude_each_other_where_the_file_system_takes_no_locks() {
        let directory = tempfile::tempdir().unwrap();
        super::lock_waits_for_tests::take_no_locks(directory.path());
        let held = super::lock_pack(directory.path(), "eng").unwrap();
        assert!(
            held.is_some(),
            "a file system without locks still moves, with a warning"
        );
        let waited = std::thread::scope(|scope| {
            scope
                .spawn(|| super::lock_pack_within(directory.path(), "eng", Duration::from_millis(100)))
                .join()
                .unwrap()
        });
        assert_eq!(
            waited.unwrap_err().kind(),
            std::io::ErrorKind::TimedOut,
            "a second thread must not move the pack while the first one replaces it"
        );
        drop(held);
        assert!(super::lock_pack(directory.path(), "eng").unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_lock_file_another_user_created_is_locked_read_only() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("eng.traineddata.lock");
        std::fs::write(&path, b"").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        if std::fs::OpenOptions::new().write(true).open(&path).is_ok() {
            // ~keep A superuser writes any file, so the fallback is not reached.
            return;
        }

        let lock = super::lock_pack(directory.path(), "eng").unwrap();
        assert!(lock.is_some(), "a read-only lock file still locks");
        let other = std::fs::File::open(&path).unwrap();
        assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
    }

    #[test]
    fn a_pack_lock_that_cannot_be_taken_fails_closed_and_moves_nothing() {
        use super::{PinTables, TessdataModel};

        let directory = tempfile::tempdir().unwrap();
        let best_pack = hex::encode(Sha256::digest(b"best!"));
        let best = [("eng", best_pack.as_str(), 5)];
        let pins = PinTables { fast: &[], best: &best };
        let pack = directory.path().join("eng.traineddata");
        std::fs::write(&pack, b"fast").unwrap();
        // ~keep A directory where the lock file goes cannot be opened as one.
        std::fs::create_dir(directory.path().join("eng.traineddata.lock")).unwrap();

        assert!(
            pins.set_aside_locked("eng", TessdataModel::Best, directory.path())
                .is_err()
        );
        assert_eq!(std::fs::read(&pack).unwrap(), b"fast", "nothing is moved unlocked");
    }

    #[test]
    fn a_pinned_pack_takes_no_lock_and_leaves_no_lock_file() {
        use super::{PinTables, SetAside, TessdataModel};

        let directory = tempfile::tempdir().unwrap();
        let best_pack = hex::encode(Sha256::digest(b"best!"));
        let best = [("eng", best_pack.as_str(), 5)];
        let pins = PinTables { fast: &[], best: &best };
        std::fs::write(directory.path().join("eng.traineddata"), b"best!").unwrap();

        let (outcome, lock) = pins
            .set_aside_locked("eng", TessdataModel::Best, directory.path())
            .unwrap();
        assert_eq!(outcome, SetAside::Untouched);
        assert!(lock.is_none());
        assert_eq!(directory.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn a_directory_is_verified_only_when_every_named_pack_is_of_one_set() {
        use super::{PinTables, TessdataModel};

        let directory = tempfile::tempdir().unwrap();
        let digest = |bytes: &[u8]| hex::encode(Sha256::digest(bytes));
        let (fast_pack, best_pack, shared) = (digest(b"fast"), digest(b"best!"), digest(b"osd"));
        let fast = [
            ("deu", fast_pack.as_str(), 4),
            ("eng", fast_pack.as_str(), 4),
            ("osd", shared.as_str(), 3),
        ];
        let best = [
            ("deu", best_pack.as_str(), 5),
            ("eng", best_pack.as_str(), 5),
            ("osd", shared.as_str(), 3),
        ];
        let pins = PinTables {
            fast: &fast,
            best: &best,
        };
        let write = |lang: &str, bytes: &[u8]| {
            std::fs::write(directory.path().join(format!("{lang}.traineddata")), bytes).unwrap();
        };
        let verified = |languages: &[&str]| pins.verified_model(directory.path(), languages);

        write("eng", b"best!");
        write("osd", b"osd");
        assert_eq!(verified(&["eng"]), Some(TessdataModel::Best));
        assert_eq!(verified(&["eng", "osd"]), Some(TessdataModel::Best));
        assert_eq!(verified(&["osd"]), None, "shared packs name no set");
        assert_eq!(verified(&["eng", "deu"]), None, "a missing pack");
        write("deu", b"fast");
        assert_eq!(verified(&["eng", "deu"]), None, "mixed sets");
        assert_eq!(verified(&["deu"]), Some(TessdataModel::Fast));
        write("deu", b"user trained");
        assert_eq!(verified(&["deu"]), None);
    }

    #[test]
    fn a_materialization_lock_is_released_when_its_last_caller_leaves() {
        use super::{IN_FLIGHT, OcrError, materialize_once};
        use std::sync::{Arc, PoisonError};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("eng.traineddata");
        let callers = || {
            IN_FLIGHT
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&path)
                .map(Arc::strong_count)
        };

        assert!(materialize_once(&path, || Err(OcrError::ProcessingFailed("offline".into()))).is_err());
        assert_eq!(callers(), None, "a failed caller leaves no entry");

        std::thread::scope(|scope| {
            let mut waiter = None;
            let published = materialize_once(&path, || {
                waiter = Some(scope.spawn(|| materialize_once(&path, || panic!("the waiter finds the file"))));
                let deadline = Instant::now() + TIMEOUT;
                while callers() < Some(3) {
                    assert!(Instant::now() < deadline, "the waiter never queued");
                    std::thread::sleep(POLL_INTERVAL);
                }
                std::fs::write(&path, b"pack").unwrap();
                Ok(true)
            });
            assert!(published.unwrap());
            assert!(!waiter.unwrap().join().unwrap().unwrap());
        });
        assert_eq!(callers(), None, "the last caller removes the entry");
    }

    #[test]
    fn the_offline_error_names_the_missing_file_and_the_prefetch_command() {
        use super::{TessdataModel, download_failure};

        let message = download_failure(
            "deu_latf",
            TessdataModel::Fast,
            std::path::Path::new("/cache/tessdata/fast"),
            "HTTP transfer failed: connection failed",
        )
        .to_string();
        let expected_file = std::path::Path::new("/cache/tessdata/fast").join("deu_latf.traineddata");
        assert!(
            message.contains(&format!("Missing file: {}", expected_file.display())),
            "{message}"
        );
        assert!(
            message.contains("`xberg cache warm --tessdata-model fast --tessdata-languages deu_latf`"),
            "{message}"
        );
    }

    #[test]
    fn german_and_fraktur_are_pinned_in_both_sets_and_frk_reads_the_deu_latf_file() {
        use super::{TessdataModel, pinned_pack, pinned_source_url};

        for model in [TessdataModel::Fast, TessdataModel::Best] {
            for lang in ["deu", "deu_latf", "frk"] {
                assert!(pinned_pack(lang, model).is_some(), "{lang} unpinned in {model}");
            }
            assert!(pinned_pack("klingon", model).is_none());
            let (frk, deu_latf) = (
                pinned_pack("frk", model).unwrap(),
                pinned_pack("deu_latf", model).unwrap(),
            );
            assert_eq!((frk.1, frk.2), (deu_latf.1, deu_latf.2));
            assert!(pinned_source_url("frk", model).ends_with("/deu_latf.traineddata"));
            assert!(pinned_source_url("deu", model).ends_with("/deu.traineddata"));
        }
    }

    #[test]
    fn a_failed_download_is_not_repeated_until_its_memo_expires() {
        use super::{DownloadError, FailureMemo, TessdataModel, download_unless_failed_recently};

        let memo = FailureMemo::new(Duration::from_secs(60));
        let start = Instant::now();
        let clock = std::cell::Cell::new(start);
        let calls = std::cell::Cell::new(0_u32);
        let fetch = |lang: &str, model, outcome: fn() -> Result<bool, DownloadError>| {
            download_unless_failed_recently(
                &memo,
                lang,
                model,
                std::path::Path::new("/cache/tessdata/best"),
                || clock.get(),
                || {
                    calls.set(calls.get() + 1);
                    outcome()
                },
            )
        };
        fn unreachable() -> Result<bool, DownloadError> {
            Err(DownloadError::Request(ureq::Error::ConnectionFailed))
        }

        for _ in 0..5 {
            let message = fetch("eng", TessdataModel::Best, unreachable).unwrap_err().to_string();
            for remedy in [
                "xberg cache warm --tessdata-model best --tessdata-languages eng",
                "TESSDATA_PREFIX",
                "ocr.tessdata_path",
                "Missing file: ",
                "eng.traineddata",
            ] {
                assert!(message.contains(remedy), "{message}");
            }
        }
        assert_eq!(calls.get(), 1, "one failure answers the following requests");

        assert!(fetch("eng", TessdataModel::Fast, unreachable).is_err());
        assert!(fetch("deu", TessdataModel::Best, unreachable).is_err());
        assert_eq!(calls.get(), 3, "the memo is per set and language");

        clock.set(start + Duration::from_secs(59));
        assert!(fetch("eng", TessdataModel::Best, unreachable).is_err());
        assert_eq!(calls.get(), 3);
        clock.set(start + Duration::from_secs(60));
        assert!(fetch("eng", TessdataModel::Best, || Ok(true)).unwrap());
        assert_eq!(calls.get(), 4, "the download is tried again once the memo expires");
    }

    #[test]
    fn a_failure_to_write_the_pack_is_not_remembered() {
        use super::{DownloadError, FailureMemo, TessdataModel, download_unless_failed_recently};

        let memo = FailureMemo::new(Duration::from_secs(60));
        let now = Instant::now();
        let read_only = || {
            Err(DownloadError::Publish(std::io::Error::from(
                std::io::ErrorKind::PermissionDenied,
            )))
        };

        assert!(
            download_unless_failed_recently(
                &memo,
                "eng",
                TessdataModel::Best,
                std::path::Path::new("."),
                || now,
                read_only
            )
            .is_err()
        );
        assert!(
            download_unless_failed_recently(
                &memo,
                "eng",
                TessdataModel::Best,
                std::path::Path::new("."),
                || now,
                || Ok(true)
            )
            .unwrap(),
            "another directory may be writable"
        );
    }

    #[test]
    fn concurrent_requests_for_one_pack_materialize_it_once() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("eng.traineddata");
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let start = std::sync::Barrier::new(8);

        let published: Vec<bool> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        super::materialize_once(&output, || {
                            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(50));
                            std::fs::write(&output, PAYLOAD).unwrap();
                            Ok(true)
                        })
                        .unwrap()
                    })
                })
                .collect();
            workers.into_iter().map(|worker| worker.join().unwrap()).collect()
        });

        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(published.iter().filter(|created| **created).count(), 1);
    }

    #[test]
    fn transport_timeouts_allow_a_slow_bounded_transfer() {
        let agent = download_agent();
        let timeouts = agent.config().timeouts();
        assert_eq!(timeouts.resolve, Some(Duration::from_secs(30)));
        assert_eq!(timeouts.connect, Some(Duration::from_secs(30)));
        assert_eq!(timeouts.recv_response, Some(Duration::from_secs(30)));
        assert_eq!(agent.config().timeout_per_read(), Some(Duration::from_secs(30)));
        assert_eq!(timeouts.global, Some(Duration::from_secs(600)));
    }

    #[test]
    fn transient_statuses_back_off_and_stop_after_three_attempts() {
        for final_status in [200, 503] {
            let directory = tempfile::tempdir().unwrap();
            let output = directory.path().join("eng.traineddata");
            let (primary, first) = serve_test_statuses(&[503]);
            let (mirror, retries) = serve_test_statuses(&[503, final_status]);
            let mut backoffs = Vec::new();
            let result = super::download_with_retries(
                &local_agent(TIMEOUT),
                [&primary, &mirror],
                &output,
                &payload_digest(),
                PAYLOAD.len() as u64,
                |delay| backoffs.push(delay),
            );
            first.join().unwrap();
            retries.join().unwrap();
            assert_eq!(backoffs, [Duration::from_secs(1), Duration::from_secs(2)]);
            if final_status == 200 {
                assert!(result.unwrap());
                assert_eq!(std::fs::read(output).unwrap(), PAYLOAD);
            } else {
                assert!(matches!(
                    result,
                    Err(super::DownloadError::Request(ureq::Error::StatusCode(503)))
                ));
                assert_eq!(directory.path().read_dir().unwrap().count(), 0);
            }
        }
    }

    #[test]
    fn a_checksum_mismatch_never_reaches_the_mirror_or_backoff() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("eng.traineddata");
        let (primary, server) = serve_test_payload(PAYLOAD);
        let result = super::download_with_retries(
            &local_agent(TIMEOUT),
            [&primary, &primary],
            &output,
            &"0".repeat(64),
            PAYLOAD.len() as u64,
            |_| panic!("checksum mismatches cannot be retried"),
        );
        server.join().unwrap();
        assert!(matches!(result, Err(super::DownloadError::Integrity { .. })));
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn refuses_bad_checksum_before_publishing_download() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("eng.traineddata");
        let (url, server) = serve_test_payload(PAYLOAD);
        let result = download_file(
            &local_agent(TIMEOUT),
            &url,
            &output,
            &"0".repeat(64),
            PAYLOAD.len() as u64,
        );
        server.join().unwrap();
        let error = result.expect_err("digest mismatch must fail");
        assert!(matches!(error, super::DownloadError::Integrity { .. }), "{error}");
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn does_not_replace_existing_pack_when_publishing_download() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("eng.traineddata");
        std::fs::write(&output, b"locally supplied pack").unwrap();
        let (url, server) = serve_test_payload(PAYLOAD);
        let created = download_file(
            &local_agent(TIMEOUT),
            &url,
            &output,
            &payload_digest(),
            PAYLOAD.len() as u64,
        )
        .unwrap();
        server.join().unwrap();
        assert!(!created);
        assert_eq!(std::fs::read(output).unwrap(), b"locally supplied pack");
        assert_eq!(directory.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn stalled_response_body_times_out_without_publishing() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("eng.traineddata");
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let (url, server) = serve_test_response(PAYLOAD.len(), move |_| {
            let _ = wait.recv_timeout(TIMEOUT);
        });
        let result = download_file(
            &local_agent(Duration::from_millis(500)),
            &url,
            &output,
            &payload_digest(),
            PAYLOAD.len() as u64,
        );
        drop(release);
        server.join().unwrap();
        let error = result.expect_err("stalled body must time out");
        assert!(
            matches!(
                error,
                super::DownloadError::Request(ureq::Error::Timeout(ureq::Timeout::PerRead))
            ),
            "{error}"
        );
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    }

    fn local_agent(timeout: Duration) -> ureq::Agent {
        ureq::Agent::config_builder()
            .proxy(None)
            .timeout_per_read(Some(timeout))
            .timeout_global(Some(TIMEOUT))
            .build()
            .into()
    }

    fn payload_digest() -> String {
        hex::encode(Sha256::digest(PAYLOAD))
    }

    fn serve_test_statuses(statuses: &[u16]) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/eng.traineddata", listener.local_addr().unwrap());
        let statuses = statuses.to_vec();
        let server = std::thread::spawn(move || {
            for status in statuses {
                let mut stream = accept_with_deadline(&listener);
                let _request = read_request(&stream);
                let payload = if status == 200 { PAYLOAD } else { b"" };
                write!(
                    stream,
                    "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                )
                .unwrap();
                stream.write_all(payload).unwrap();
            }
        });
        (url, server)
    }

    fn serve_test_payload(payload: &'static [u8]) -> (String, std::thread::JoinHandle<()>) {
        serve_test_response(payload.len(), |stream| stream.write_all(payload).unwrap())
    }

    fn serve_test_response(
        payload_size: usize,
        send_body: impl FnOnce(&mut std::net::TcpStream) + Send + 'static,
    ) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/eng.traineddata", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut stream = accept_with_deadline(&listener);
            let _request = read_request(&stream);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {payload_size}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            send_body(&mut stream);
        });
        (url, server)
    }

    #[test]
    fn should_decode_percent_encoded_proxy_credentials_when_downloading() {
        if let Some(output_path) = std::env::var_os(CHILD_OUTPUT) {
            let output_path = std::path::PathBuf::from(output_path);
            let created = download_file(
                &download_agent(),
                DOWNLOAD_URL,
                &output_path,
                &payload_digest(),
                PAYLOAD.len() as u64,
            )
            .expect("download through authenticated proxy");
            assert!(created);
            assert_eq!(std::fs::read(&output_path).unwrap(), PAYLOAD);
            assert_eq!(output_path.parent().unwrap().read_dir().unwrap().count(), 1);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;

                assert_eq!(output_path.metadata().unwrap().permissions().mode() & 0o777, 0o640);
            }
            return;
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let directory = tempfile::tempdir().unwrap();
        let output_path = directory.path().join("eng.traineddata");
        let proxy = format!("http://user%25name:p%25ass%3Aword@{}", listener.local_addr().unwrap());
        let mut child = proxy_child(&proxy, &output_path);
        let request = std::panic::catch_unwind(|| serve_proxy(&listener));
        if request.is_err() {
            let _ = child.kill();
        }
        let status = wait_for_child(&mut child);
        let (request, tunneled_request) = request.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        assert!(status.success(), "isolated downloader failed: {status}");
        assert_eq!(std::fs::read(output_path).unwrap(), PAYLOAD);
        assert_eq!(request[0], "CONNECT tessdata.invalid:80 HTTP/1.1");
        assert_eq!(tunneled_request[0], "GET /eng.traineddata HTTP/1.1");
        let authorization = request.iter().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("proxy-authorization").then_some(value.trim())
        });
        assert_eq!(authorization, Some("Basic dXNlciVuYW1lOnAlYXNzOndvcmQ="));
    }

    fn proxy_child(proxy: &str, output_path: &std::path::Path) -> Child {
        // ~keep A child isolates proxy environment and umask changes from other tests.
        let test_binary = std::env::current_exe().unwrap();
        #[cfg(unix)]
        let mut command = {
            let mut shell = Command::new("sh");
            shell.args(["-c", r#"umask 027 && exec "$@""#, "tessdata-proxy-test"]);
            shell.arg(test_binary);
            shell
        };
        #[cfg(not(unix))]
        let mut command = Command::new(test_binary);
        command.args(["--exact", TEST_NAME, "--nocapture"]);
        for name in ["HTTP_PROXY", "http_proxy"] {
            command.env(name, proxy);
        }
        for name in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
            command.env_remove(name);
        }
        command.env("NO_PROXY", "").env("no_proxy", "");
        command.env(CHILD_OUTPUT, output_path).spawn().unwrap()
    }

    fn accept_with_deadline(listener: &TcpListener) -> std::net::TcpStream {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + TIMEOUT;
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "downloader did not connect");
                    std::thread::sleep(POLL_INTERVAL);
                }
                Err(error) => panic!("accept proxy connection: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        stream.set_write_timeout(Some(TIMEOUT)).unwrap();
        stream
    }

    fn serve_proxy(listener: &TcpListener) -> (Vec<String>, Vec<String>) {
        let mut stream = accept_with_deadline(listener);
        let request = read_request(&stream);
        stream
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .unwrap();
        let tunneled_request = read_request(&stream);
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            PAYLOAD.len()
        )
        .into_bytes();
        response.extend_from_slice(PAYLOAD);
        stream.write_all(&response).unwrap();
        (request, tunneled_request)
    }

    fn read_request(stream: &std::net::TcpStream) -> Vec<String> {
        let mut reader = BufReader::new(stream);
        let mut request = Vec::new();
        loop {
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0, "incomplete proxy request");
            if line == "\r\n" {
                return request;
            }
            request.push(line.trim_end().to_owned());
        }
    }

    fn wait_for_child(child: &mut Child) -> ExitStatus {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("isolated downloader exceeded timeout");
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }
}
