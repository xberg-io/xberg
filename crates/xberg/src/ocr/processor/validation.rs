//! Image and configuration validation logic.
//!
//! This module handles validation of images, language files, and Tesseract configuration
//! before OCR processing begins.

use crate::core::config::TessdataModel;
use crate::ocr::error::OcrError;
use crate::ocr::validation::TESSERACT_SUPPORTED_LANGUAGE_CODES;
use std::borrow::Cow;
use std::env;
use std::path::{Path, PathBuf};

use crate::ocr::tessdata_download::{PINNED, PinTables};

/// Validate language configuration and check for traineddata files.
///
/// This function validates that:
/// 1. Language string is not empty
/// 2. Traineddata files exist for all specified languages
///
/// # Arguments
///
/// * `language` - Language code(s) to validate (can be "eng" or "eng+fra" etc.)
/// * `tessdata_path` - Path to tessdata directory
///
/// # Returns
///
/// `Ok(())` if validation passes, otherwise returns an error
pub(super) fn validate_language_and_traineddata(language: &str, tessdata_path: &str) -> Result<(), OcrError> {
    // Validate language before initializing to prevent segfault ~keep
    if language.trim().is_empty() {
        return Err(OcrError::TesseractInitializationFailed(
            "Language cannot be empty. Please specify a valid language code (e.g., 'eng')".to_string(),
        ));
    }

    // Validate language file exists before initializing to prevent segfault ~keep
    if !tessdata_path.is_empty() {
        let languages: Vec<&str> = language.split('+').collect();
        for lang in languages {
            let lang = lang.trim();
            if lang.is_empty() {
                continue;
            }
            require_language_names(&[lang])?;
            let traineddata_path = Path::new(tessdata_path).join(format!("{}.traineddata", lang));
            if !traineddata_path.exists() {
                return Err(OcrError::TesseractInitializationFailed(format!(
                    "Language '{}' not found. Traineddata file does not exist: {}",
                    lang,
                    traineddata_path.display()
                )));
            }
        }
    }

    Ok(())
}

/// Resolve tessdata path with runtime fallback chain and language validation.
///
/// Implements a multi-step resolution order. The first location that contains
/// every requested language wins:
/// 1. `OcrConfig.tessdata_path` override (`override_path` argument)
/// 2. `TESSDATA_PREFIX` environment variable
/// 3. Read-only model store roots from `XBERG_MODEL_PATH`: each root's `<root>/tessdata/<model>`
///    directory, pin-verified for both [`TessdataModel::Fast`] and [`TessdataModel::Best`]
///    (a pack must classify as the requested set) and searched before the writable cache
/// 4. xberg's cache for `model`: `<cache>/tessdata/<model>`, where `<cache>` is `XBERG_CACHE_DIR`
///    or [`crate::cache_dir::cache_base_for`]'s platform default
/// 5. For [`TessdataModel::Fast`] only: the flat `<cache>/tessdata` older releases downloaded
///    into, then the system fallback paths (macOS, Linux, Windows) unless
///    `XBERG_TESSDATA_SYSTEM_PATHS` is `0` or `false`. Both hold tessdata_fast data, so they never
///    satisfy a [`TessdataModel::Best`] request.
/// 6. If languages are still missing, materialize them into `<cache>/tessdata/<model>`: for
///    `fast`, from a flat-cache file that matches its pin or the bundled `eng`, otherwise by a
///    pinned, SHA-256 verified download from the model's GitHub repository.
///
/// The override and `TESSDATA_PREFIX` are the caller's choice and are used whichever model set
/// they hold; `model` applies only to the directories xberg manages and the model store. In the
/// managed and built-in `best` directories and in model store directories for either set, a
/// pinned language counts as present only when its file is the pinned pack of that set; in the
/// managed best directory a wrong file is moved aside and the pack fetched, or, when the
/// directory cannot be written, used as given with a warning.
///
/// # Arguments
///
/// * `languages` - List of language codes to resolve (e.g., `["eng", "fra"]`)
/// * `override_path` - Optional explicit tessdata directory from `OcrConfig.tessdata_path`,
///   checked before any environment or system location.
/// * `model` - The model set xberg's own directories are searched and filled for.
///
/// # Returns
///
/// `Ok(String)` with the path to a valid tessdata directory containing all
/// requested languages, or `Err(OcrError)` if resolution fails.
#[cfg(test)]
pub(crate) fn resolve_tessdata_path(
    languages: &[String],
    override_path: Option<&Path>,
    model: TessdataModel,
) -> Result<String, OcrError> {
    resolve_tessdata_path_in(languages, override_path, &TessdataEnv::from_process().for_model(model))
}

/// The environment values the tessdata search order reads, plus the model set xberg's own
/// directories are resolved for.
#[derive(Debug)]
pub(crate) struct TessdataEnv {
    /// The `TESSDATA_PREFIX` value.
    pub(crate) tessdata_prefix: Option<String>,
    /// The `XBERG_CACHE_DIR` value.
    pub(crate) cache_dir: Option<PathBuf>,
    /// Whether the system tessdata locations are searched: false when
    /// `XBERG_TESSDATA_SYSTEM_PATHS` is `0` or `false`, true otherwise.
    pub(crate) system_paths: bool,
    /// The model set (`OcrConfig.tessdata_model`); not read from the environment.
    pub(crate) model: TessdataModel,
    /// The read-only model store roots from `XBERG_MODEL_PATH`, searched before the writable
    /// cache: each contributes `<root>/tessdata/<model>`.
    pub(crate) model_store_roots: Vec<PathBuf>,
}

impl TessdataEnv {
    /// Read the values from the process environment, for the default model set.
    pub(crate) fn from_process() -> Self {
        let mut tessdata_env = Self::from_lookup(|name| env::var(name).ok());
        // Read the root list with var_os so a non-UTF-8 path survives, sharing the same splitting
        // helper as Hugging Face model-store lookup.
        tessdata_env.model_store_roots = crate::cache_dir::model_store_roots();
        tessdata_env
    }

    /// Read the values through `lookup`, which maps a variable name to its value.
    pub(crate) fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        Self {
            tessdata_prefix: lookup("TESSDATA_PREFIX"),
            cache_dir: lookup("XBERG_CACHE_DIR").map(PathBuf::from),
            system_paths: !lookup("XBERG_TESSDATA_SYSTEM_PATHS").is_some_and(|value| {
                let value = value.trim();
                value == "0" || value.eq_ignore_ascii_case("false")
            }),
            model: TessdataModel::default(),
            model_store_roots: lookup("XBERG_MODEL_PATH")
                .map(|value| crate::cache_dir::model_store_roots_for(Some(std::ffi::OsStr::new(&value))))
                .unwrap_or_default(),
        }
    }

    /// The same values, resolving xberg's own directories for `model`.
    #[must_use]
    pub(crate) fn for_model(mut self, model: TessdataModel) -> Self {
        self.model = model;
        self
    }
}

/// xberg's cache directory for `model`: `<cache_base>/tessdata/<model>`.
pub(crate) fn model_cache_dir(cache_base: &Path, model: TessdataModel) -> PathBuf {
    cache_base.join("tessdata").join(model.as_str())
}

/// [`resolve_tessdata_path`] with the environment values given as arguments.
pub(crate) fn resolve_tessdata_path_in(
    languages: &[String],
    override_path: Option<&Path>,
    tessdata_env: &TessdataEnv,
) -> Result<String, OcrError> {
    let provision = Provision {
        system: &SYSTEM_TESSDATA_DIRS,
        pins: &PINNED,
        fetch: &download_pack,
    };
    resolve_tessdata_path_with(languages, override_path, tessdata_env, &provision)
}

/// Where packs come from: the system directories, the pins they are checked against and the
/// downloader. Production uses the real ones; tests inject small tables and a downloader that
/// fails the test if it is called.
struct Provision<'a> {
    system: &'a SystemTessdataDirs<'a>,
    pins: &'a PinTables<'a>,
    fetch: &'a dyn Fn(&str, TessdataModel, &Path) -> Result<bool, OcrError>,
}

fn download_pack(lang: &str, model: TessdataModel, directory: &Path) -> Result<bool, OcrError> {
    crate::ocr::tessdata_download::ensure_language_pack(lang, model, directory, &[])
}

/// [`resolve_tessdata_path_in`] with the pack sources given as an argument.
fn resolve_tessdata_path_with(
    languages: &[String],
    override_path: Option<&Path>,
    tessdata_env: &TessdataEnv,
    provision: &Provision<'_>,
) -> Result<String, OcrError> {
    require_language_names(languages)?;
    let cache_base = crate::cache_dir::cache_base_for(tessdata_env.cache_dir.as_deref());
    let managed = model_cache_dir(&cache_base, tessdata_env.model);
    let flat = cache_base.join("tessdata");
    let sources = adoption_sources(
        &flat,
        tessdata_env.model,
        tessdata_env.system_paths,
        provision.system,
        &tessdata_env.model_store_roots,
    );
    let xberg_owned =
        |dir: &Path| dir == managed.as_path() || (tessdata_env.model == TessdataModel::Fast && dir == flat);

    if let Some(dir) = first_serving_dir(languages, override_path, tessdata_env, provision.system, provision.pins) {
        if xberg_owned(Path::new(&dir)) {
            adopt_shared_packs(
                Path::new(&dir),
                tessdata_env.model,
                &sources,
                provision.pins,
                verified_dir_model(&dir, override_path, tessdata_env, provision.system) == Some(tessdata_env.model),
            );
        }
        log_resolved(&dir, languages, override_path, tessdata_env, provision.pins);
        return Ok(dir);
    }

    // ~keep A flat cache that already serves some of the requested languages stays the fast
    // destination, as before model sets existed, so a pack placed there by hand keeps being used
    // beside the newly downloaded ones.
    let destination = if tessdata_env.model == TessdataModel::Fast && any_language_exists(&flat, languages) {
        flat
    } else {
        managed.clone()
    };
    std::fs::create_dir_all(&destination).map_err(|e| {
        OcrError::TesseractInitializationFailed(format!(
            "Failed to create tessdata cache directory '{}': {}",
            destination.display(),
            e
        ))
    })?;

    // ~keep A best request is only ever filled into the managed best directory, whose packs are
    // held to their pins unless the caller named that directory, which then keeps its packs.
    let destination_verified = destination
        .to_str()
        .and_then(|dir| verified_dir_model(dir, override_path, tessdata_env, provision.system));
    let repair = destination_verified.is_some();
    let used_as_given =
        materialize_missing_languages(&destination, languages, tessdata_env.model, &sources, provision, repair)?;
    adopt_shared_packs(&destination, tessdata_env.model, &sources, provision.pins, repair);

    let dest_str = destination
        .to_str()
        .ok_or_else(|| OcrError::TesseractInitializationFailed("Tessdata path is not valid UTF-8".to_string()))?;

    // ~keep A wrong pack that cannot be moved aside is served as given, with the warning
    // set_aside_locked gave, rather than failing every request on a read-only cache.
    let held_to_pins: Vec<String> = languages
        .iter()
        .filter(|lang| !used_as_given.contains(*lang))
        .cloned()
        .collect();
    let serves_as_given = used_as_given
        .iter()
        .all(|lang| destination.join(format!("{lang}.traineddata")).is_file());
    if serves_as_given
        && (held_to_pins.is_empty() || directory_serves(dest_str, &held_to_pins, destination_verified, provision.pins))
    {
        log_resolved(dest_str, languages, override_path, tessdata_env, provision.pins);
        Ok(dest_str.to_string())
    } else {
        Err(OcrError::TesseractInitializationFailed(format!(
            "Failed to resolve all requested languages: {:?}",
            languages
        )))
    }
}

/// The directory as caches key it: symlinks, `.` and `..` resolved when it exists, trailing
/// separators dropped otherwise, so `/a/b` and `/a/b/` name one directory.
pub(crate) fn canonical_tessdata_dir(directory: &str) -> PathBuf {
    std::fs::canonicalize(directory).unwrap_or_else(|_| {
        let trimmed = directory.trim_end_matches(['/', std::path::MAIN_SEPARATOR]);
        PathBuf::from(if trimmed.is_empty() { directory } else { trimmed })
    })
}

/// How close to a file's last modification or status change a read may be and still be
/// remembered ([`FileStamp::settled_at`]). Covers the coarsest timestamps a tessdata directory is
/// likely to sit on: one second on HFS+ and many network file systems, two on FAT.
#[cfg(any(unix, windows))]
const RACY_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

/// Wait until the file at `path` is old enough for its digest to be remembered
/// ([`FileStamp::settled_at`]). A status-change time cannot be set back, so a test that needs a
/// file it just wrote answered from a memo waits out [`RACY_WINDOW`].
#[cfg(all(test, any(unix, windows)))]
pub(crate) fn wait_until_settled(path: &Path) {
    let deadline = web_time::Instant::now() + RACY_WINDOW * 5;
    while !FileStamp::of_path(path).is_some_and(|stamp| stamp.settled_at(std::time::SystemTime::now())) {
        assert!(
            web_time::Instant::now() < deadline,
            "{} did not settle; is its timestamp in the future?",
            path.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// What tells one version of a file from another without reading it: its size and modification
/// time and, on Unix, its device, inode and status-change time, on Windows its volume, file ID
/// and change time, which replacing the file changes even when the size and modification time
/// are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    inode: (u64, u64),
    #[cfg(unix)]
    changed: (i64, i64),
    /// `None` where the file system reports no file ID or change time (FAT, some network
    /// shares): such a stamp is never settled, so nothing is remembered under it.
    #[cfg(windows)]
    identity: Option<WindowsIdentity>,
}

/// The Windows counterpart of a Unix device, inode and status-change time.
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowsIdentity {
    volume: u64,
    file_id: [u8; 16],
    /// `FILE_BASIC_INFO::ChangeTime`: 100 ns ticks since 1601, moved by every write, rename and
    /// attribute change, and out of reach of `SetFileTime`, which copy tools keep times with.
    changed: i64,
}

impl FileStamp {
    /// The stamp of the open `file`, whose metadata is `metadata`, or `None` when the platform
    /// reports no modification time: such a file cannot be told from a replacement of the same size.
    pub(crate) fn of(file: &std::fs::File, metadata: &std::fs::Metadata) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        #[cfg(not(windows))]
        let _ = file;

        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok()?,
            #[cfg(unix)]
            inode: (metadata.dev(), metadata.ino()),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            #[cfg(windows)]
            identity: windows_identity(file),
        })
    }

    /// The stamp of the file at `path`, opened for it.
    #[cfg(all(test, any(unix, windows)))]
    pub(crate) fn of_path(path: &Path) -> Option<Self> {
        let file = std::fs::File::open(path).ok()?;
        Self::of(&file, &file.metadata().ok()?)
    }

    /// Whether bytes read from this version by `read_at` may be remembered under this stamp:
    /// false while its modification or status-change time is less than [`RACY_WINDOW`] before
    /// `read_at`, or after it, and false when there is no status-change time. A write landing in
    /// the same timestamp tick as the one stamped keeps every field, so a digest taken that close
    /// to it could be served for other bytes until the file changes again; such a file is read
    /// again next time instead (git's racy-clean rule).
    #[cfg(any(unix, windows))]
    pub(crate) fn settled_at(&self, read_at: std::time::SystemTime) -> bool {
        let settled = |time: std::time::SystemTime| read_at.duration_since(time).is_ok_and(|age| age >= RACY_WINDOW);
        settled(self.modified) && self.changed_at().is_some_and(settled)
    }

    #[cfg(unix)]
    fn changed_at(&self) -> Option<std::time::SystemTime> {
        match (u64::try_from(self.changed.0), u32::try_from(self.changed.1)) {
            (Ok(seconds), Ok(nanos)) => std::time::UNIX_EPOCH.checked_add(std::time::Duration::new(seconds, nanos)),
            (Err(_), _) => Some(std::time::UNIX_EPOCH),
            (Ok(_), Err(_)) => None,
        }
    }

    #[cfg(windows)]
    fn changed_at(&self) -> Option<std::time::SystemTime> {
        system_time_from_file_time(self.identity?.changed)
    }
}

/// The volume, file ID and change time of the open `file`, or `None` when the file system does
/// not report them.
#[cfg(windows)]
#[allow(unsafe_code)]
fn windows_identity(file: &std::fs::File) -> Option<WindowsIdentity> {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FILE_ID_INFO, FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx,
    };

    let handle = file.as_raw_handle();
    let mut id = FILE_ID_INFO::default();
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: `handle` stays open for the borrow of `file`, and each buffer is the structure its
    // information class names, passed with its own size.
    let read = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            (&raw mut id).cast(),
            u32::try_from(size_of::<FILE_ID_INFO>()).ok()?,
        ) != 0
            && GetFileInformationByHandleEx(
                handle,
                FileBasicInfo,
                (&raw mut basic).cast(),
                u32::try_from(size_of::<FILE_BASIC_INFO>()).ok()?,
            ) != 0
    };
    // ~keep All zeros means the file system has no 128-bit IDs and all ones that none could be
    // established; Microsoft documents both as no usable ID, so the stamp carries no identity.
    let usable = ![[0; 16], [0xFF; 16]].contains(&id.FileId.Identifier);
    (read && usable).then_some(WindowsIdentity {
        volume: id.VolumeSerialNumber,
        file_id: id.FileId.Identifier,
        changed: basic.ChangeTime,
    })
}

/// The instant a Windows `FILETIME`-style count of 100 ns ticks since 1601-01-01 names; `None`
/// for zero or less, which a file system that keeps no such time reports.
#[cfg(any(windows, test))]
fn system_time_from_file_time(ticks: i64) -> Option<std::time::SystemTime> {
    const TICKS_PER_SECOND: u64 = 10_000_000;
    const NANOS_PER_TICK: u64 = 100;
    const SECONDS_FROM_1601_TO_1970: u64 = 11_644_473_600;

    let ticks = u64::try_from(ticks).ok().filter(|ticks| *ticks > 0)?;
    let since_1601 = std::time::Duration::new(
        ticks / TICKS_PER_SECOND,
        u32::try_from((ticks % TICKS_PER_SECOND) * NANOS_PER_TICK).ok()?,
    );
    let epoch_1601 = std::time::UNIX_EPOCH.checked_sub(std::time::Duration::from_secs(SECONDS_FROM_1601_TO_1970))?;
    epoch_1601.checked_add(since_1601)
}

/// Hash what identifies each language's model file in `directory`: the language, then for a
/// pinned pack its set and pinned SHA-256, for any other file its SHA-256 (its [`FileStamp`] on
/// WASM, which has no digest), or that it is no regular file. A stamp's device, inode and
/// status-change time only decide when the bytes are read again, so a chmod, hard link, restore or
/// remount of the same bytes keeps its keys.
///
/// Cache keys carry this beside the directory so a pack replaced in place stops matching entries
/// and engines made from the old one, while a pinned pack written again with the same bytes (a
/// remount, a copy, a re-adoption) keeps them. It costs a `stat` and an `open` per language; a
/// file is read once per call, and on Unix and Windows only once per settled version, as
/// [`PinTables::classify`] does. Returns false when a file cannot be identified: nothing keyed on
/// it may be stored or reused.
#[must_use]
pub(crate) fn hash_pack_identities<'a>(
    hasher: &mut blake3::Hasher,
    directory: &Path,
    languages: impl IntoIterator<Item = &'a str>,
) -> bool {
    hash_pack_identities_with(hasher, directory, languages, &PINNED)
}

#[must_use]
fn hash_pack_identities_with<'a>(
    hasher: &mut blake3::Hasher,
    directory: &Path,
    languages: impl IntoIterator<Item = &'a str>,
    pins: &PinTables<'_>,
) -> bool {
    let mut identified = true;
    for lang in languages {
        hasher.update(&(lang.len() as u64).to_le_bytes());
        hasher.update(lang.as_bytes());
        let path = directory.join(format!("{lang}.traineddata"));
        match std::fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => {
                if !hash_pack_key(hasher, lang, &path, &metadata, pins) {
                    identified = false;
                    hasher.update(&[2]);
                    hasher.update(&metadata.len().to_le_bytes());
                }
            }
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                // ~keep A file that cannot be inspected is not an absent one.
                warn_uninspectable_once(&path, &error);
                identified = false;
                hasher.update(&[2]);
            }
            _ => {
                hasher.update(&[0]);
            }
        }
    }
    identified
}

/// Hash what tells the regular file at `path` from every other version of it, or return false
/// when nothing can.
fn hash_pack_key(
    hasher: &mut blake3::Hasher,
    lang: &str,
    path: &Path,
    _metadata: &std::fs::Metadata,
    pins: &PinTables<'_>,
) -> bool {
    use crate::ocr::tessdata_download::{PackIdentity, VerifiedSet};

    let digest = match pins.pack_identity(lang, path) {
        PackIdentity::Pinned(set, digest) => {
            let set = match set {
                VerifiedSet::Fast => 1,
                VerifiedSet::Best => 2,
                VerifiedSet::Shared => 3,
                VerifiedSet::Unknown => 0,
            };
            hasher.update(&[3, set]);
            hasher.update(digest.as_bytes());
            return true;
        }
        PackIdentity::Unpinned(Some(digest)) => digest,
        PackIdentity::Unpinned(None) => match crate::ocr::tessdata_download::content_sha256(path) {
            Some(digest) => digest,
            None => return false,
        },
    };
    hasher.update(&[4]);
    hasher.update(digest.as_bytes());
    true
}

/// Warn, once per file in this process, that a model file cannot be inspected.
fn warn_uninspectable_once(path: &Path, error: &std::io::Error) {
    static WARNED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
        std::sync::LazyLock::new(Default::default);
    if WARNED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(path.to_path_buf())
    {
        tracing::warn!(path = %path.display(), %error, "Cannot inspect a Tesseract model file");
    }
}

/// Refuse a language that is not a model name before it is joined into a file path.
///
/// `OcrConfig::validate` rejects these first; this covers callers that build a `TesseractConfig`
/// without it. ~keep
fn require_language_names<S: AsRef<str>>(languages: &[S]) -> Result<(), OcrError> {
    match languages
        .iter()
        .map(AsRef::as_ref)
        .find(|name| !crate::core::config::ocr::is_tesseract_language_name(name))
    {
        Some(name) => Err(OcrError::InvalidLanguageCode(format!(
            "Tesseract language '{name}' is not a model name; set tessdata_path to use models from another directory"
        ))),
        None => Ok(()),
    }
}

fn any_language_exists(directory: &Path, languages: &[String]) -> bool {
    languages
        .iter()
        .any(|lang| directory.join(format!("{lang}.traineddata")).is_file())
}

/// Local directories a missing pack of the requested set may be copied from after its pin is
/// verified: the flat cache `flat` and the `fast` cache beside it (for `best` too, since `osd`
/// and `equ` are the same bytes in both sets; a directory is never its own source), then each
/// read-only model store root's set directory — and its `fast` directory for `best` shared packs
/// — the built-in `best` directory and the system paths.
fn adoption_sources(
    flat: &Path,
    model: TessdataModel,
    system_paths: bool,
    system: &SystemTessdataDirs<'_>,
    model_store_roots: &[PathBuf],
) -> Vec<PathBuf> {
    let mut sources = vec![flat.to_path_buf(), flat.join(TessdataModel::Fast.as_str())];
    sources.extend(
        model_store_roots
            .iter()
            .map(|root| model_store_tessdata_dir(root, model)),
    );
    if model == TessdataModel::Best {
        // Shared packs (`osd`, `equ`) have the same bytes in both sets; a fast model store can
        // supply them without a download. Pins still reject non-shared best packs from that set.
        let fast_sources: Vec<PathBuf> = model_store_roots
            .iter()
            .map(|root| model_store_tessdata_dir(root, TessdataModel::Fast))
            .filter(|dir| !sources.contains(dir))
            .collect();
        sources.extend(fast_sources);
    }
    if system_paths {
        if model == TessdataModel::Best {
            sources.extend(system.best.iter().map(PathBuf::from));
        }
        sources.extend(system.fast.iter().map(PathBuf::from));
    }
    sources
}

/// Where a read-only model store root (`XBERG_MODEL_PATH`) keeps the language packs of `model`.
fn model_store_tessdata_dir(root: &Path, model: TessdataModel) -> PathBuf {
    root.join("tessdata").join(model.as_str())
}

/// [`adoption_sources`] for a caller that fills a set directory outside the resolver (`cache
/// warm`): the same list for the cache whose flat tessdata directory is `flat`, with the system
/// directories unless `XBERG_TESSDATA_SYSTEM_PATHS` turns them off.
pub(crate) fn adoption_sources_beside(flat: &Path, model: TessdataModel) -> Vec<PathBuf> {
    let env = TessdataEnv::from_process();
    adoption_sources(
        flat,
        model,
        env.system_paths,
        &SYSTEM_TESSDATA_DIRS,
        &env.model_store_roots,
    )
}

/// The size and modification time of each candidate source file, to tell whether a failed
/// adoption is worth retrying.
type SourceState = Vec<Option<(u64, std::time::SystemTime)>>;

/// Copy the packs both sets share (`osd`, `equ`) into the managed directory from verified local
/// copies, so OSD keeps finding `osd` beside the primary models. Never downloads.
///
/// Presence is checked on every call, so concurrent first requests cannot skip it; a failed
/// attempt is retried only once a candidate source file changes, so an unusable source is not
/// re-hashed on every request.
///
/// `repair` is whether `directory` was reached as xberg's own pin-verified directory
/// ([`verified_dir_model`]); a directory the caller named (`tessdata_path`, `TESSDATA_PREFIX`)
/// keeps a pack it already has, even when it is the managed one.
fn adopt_shared_packs(directory: &Path, model: TessdataModel, sources: &[PathBuf], pins: &PinTables<'_>, repair: bool) {
    static FAILED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<PathBuf, SourceState>>> =
        std::sync::LazyLock::new(Default::default);

    for lang in pins.shared_languages() {
        let file_name = format!("{lang}.traineddata");
        let target = directory.join(&file_name);
        // ~keep Held until the pack is adopted, so no other process moves it aside meanwhile.
        let mut _pack_lock = None;
        if target.is_file() {
            // ~keep The managed best directory vouches for its packs, so a shared one that is not
            // the pinned file is moved aside and adopted again; a fast directory keeps what it has.
            match repair.then(|| pins.set_aside_locked(lang, model, directory)) {
                Some(Ok((crate::ocr::tessdata_download::SetAside::Moved, lock))) => _pack_lock = lock,
                _ => continue,
            }
            // ~keep A failure recorded before the wrong pack was moved aside says nothing now.
            if let Ok(mut failed) = FAILED.lock() {
                failed.remove(&target);
            }
        }
        let state: SourceState = sources
            .iter()
            .map(|source| {
                let metadata = std::fs::metadata(source.join(&file_name)).ok()?;
                Some((metadata.len(), metadata.modified().ok()?))
            })
            .collect();
        if FAILED.lock().is_ok_and(|failed| failed.get(&target) == Some(&state)) {
            continue;
        }
        if !pins.adopt(lang, model, directory, sources)
            && let Ok(mut failed) = FAILED.lock()
        {
            failed.insert(target, state);
        }
    }
}

fn log_resolved(
    directory: &str,
    languages: &[String],
    override_path: Option<&Path>,
    tessdata_env: &TessdataEnv,
    pins: &PinTables<'_>,
) {
    let canonical = canonical_tessdata_dir(directory);
    let names_directory = |named: &str| canonical_tessdata_dir(named) == canonical;
    let explicit = override_path.and_then(Path::to_str).is_some_and(names_directory)
        || tessdata_env.tessdata_prefix.as_deref().is_some_and(names_directory);
    tracing::debug!(
        directory,
        model = %tessdata_env.model,
        model_applies = !explicit,
        "Resolved tessdata directory"
    );
    if explicit && tessdata_env.model == TessdataModel::Best {
        warn_unverified_best(directory, languages, pins);
    }
}

/// Warn that a `best` request is served from an explicit directory whose models are not verified
/// `tessdata_best`, once per directory and finding: naming the languages when their packs are
/// verified `tessdata_fast`, and with the general notice when a pack is no pinned one (a
/// user-trained model stays usable). Silent when every requested pack is verified `best`.
fn warn_unverified_best(directory: &str, languages: &[String], pins: &PinTables<'_>) {
    if pins.verified_model(Path::new(directory), languages) == Some(TessdataModel::Best) {
        return;
    }
    let fast = packs_verified_fast(directory, languages, pins);
    if fast.is_empty() {
        if first_best_warning_for(directory) {
            warn_explicit_directory_used_as_given(directory);
        }
        return;
    }
    let languages = fast.join("+");
    if first_best_warning_for(&format!("{directory}\0{languages}")) {
        tracing::warn!(
            directory,
            languages = %languages,
            "tessdata_model 'best' was requested, but this explicit tessdata directory (tessdata_path or \
             TESSDATA_PREFIX) holds tessdata_fast models for these languages, and they are used as given. For \
             tessdata_best, unset the directory so xberg downloads verified models (`xberg cache warm \
             --tessdata-model best` fetches them ahead of time), or replace the files with tessdata_best ones"
        );
    }
}

fn warn_explicit_directory_used_as_given(directory: &str) {
    tracing::warn!(
        directory,
        "tessdata_model 'best' was requested, but this explicit tessdata directory \
         (tessdata_path or TESSDATA_PREFIX) is used as given, whichever model set it holds"
    );
}

/// The requested languages whose pack in `directory` is verified to be the pinned
/// `tessdata_fast` one.
fn packs_verified_fast<'a>(directory: &str, languages: &'a [String], pins: &PinTables<'_>) -> Vec<&'a str> {
    languages
        .iter()
        .map(String::as_str)
        .filter(|lang| {
            let pack = Path::new(directory).join(format!("{lang}.traineddata"));
            pins.classify(lang, &pack) == crate::ocr::tessdata_download::VerifiedSet::Fast
        })
        .collect()
}

/// Whether `key` (a directory, or a directory and finding) has not yet had its explicit-directory
/// warning in this process.
fn first_best_warning_for(directory: &str) -> bool {
    static WARNED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::LazyLock::new(Default::default);
    WARNED
        .lock()
        .map(|mut warned| warned.insert(directory.to_owned()))
        .unwrap_or(false)
}

/// Whether a `best` request would be served from `directory` although it holds no
/// xberg-verified `best` data: `TESSDATA_PREFIX`, or a `tessdata_path` naming a system package
/// directory (the search itself never visits those for `best`), which hold `tessdata_fast` unless
/// the operator installed otherwise. For doctor.
pub(crate) fn best_served_by_unverified_dir(directory: &str, tessdata_env: &TessdataEnv) -> bool {
    tessdata_env.model == TessdataModel::Best
        && (tessdata_env.tessdata_prefix.as_deref() == Some(directory)
            || SYSTEM_TESSDATA_DIRS.fast.contains(&directory))
}

/// The first candidate directory that already holds a `.traineddata` for every one of
/// `languages`, or `None` when none does.
///
/// [`resolve_tessdata_path_in`] without the fall-through that creates a cache directory and
/// downloads the missing packs. A capability probe must not be able to reach the network:
/// `OcrBackend::supports_language_for` answers a question about this machine, and asking it
/// about a language this machine has never seen would otherwise start a download. Shares
/// [`tessdata_search_dirs`] with the real resolver so the two still agree on priority order.
/// GH#1891. ~keep
pub(crate) fn existing_tessdata_dir_for(
    languages: &[String],
    override_path: Option<&Path>,
    tessdata_env: &TessdataEnv,
) -> Option<String> {
    first_serving_dir(languages, override_path, tessdata_env, &SYSTEM_TESSDATA_DIRS, &PINNED)
}

/// The first candidate directory that serves every one of `languages`, in the resolver's order.
fn first_serving_dir(
    languages: &[String],
    override_path: Option<&Path>,
    tessdata_env: &TessdataEnv,
    system: &SystemTessdataDirs<'_>,
    pins: &PinTables<'_>,
) -> Option<String> {
    // ~keep The offline probe is reached without the resolver's check, from cache keys too.
    require_language_names(languages).ok()?;
    tessdata_search_dirs_with(override_path, tessdata_env, system)
        .into_iter()
        .find(|dir| {
            let verified = verified_dir_model(dir, override_path, tessdata_env, system);
            directory_serves(dir, languages, verified, pins)
        })
}

/// The model set `directory` is pin-verified for, when reached through the search order rather
/// than named by the caller: the managed best cache, the built-in best image directory, or a
/// read-only model store root's directory for the requested set (both `fast` and `best`). A pack
/// there is held to that set's pin; everywhere else a file is used as it is.
fn verified_dir_model(
    directory: &str,
    override_path: Option<&Path>,
    tessdata_env: &TessdataEnv,
    system: &SystemTessdataDirs<'_>,
) -> Option<TessdataModel> {
    let canonical = canonical_tessdata_dir(directory);
    let names_directory = |named: &str| canonical_tessdata_dir(named) == canonical;
    if override_path.and_then(Path::to_str).is_some_and(names_directory)
        || tessdata_env.tessdata_prefix.as_deref().is_some_and(names_directory)
    {
        return None;
    }
    let cache_base = crate::cache_dir::cache_base_for(tessdata_env.cache_dir.as_deref());
    if tessdata_env.model == TessdataModel::Best
        && (Path::new(directory) == model_cache_dir(&cache_base, TessdataModel::Best)
            || system.best.contains(&directory))
    {
        return Some(TessdataModel::Best);
    }
    if tessdata_env
        .model_store_roots
        .iter()
        .any(|root| Path::new(directory) == model_store_tessdata_dir(root, tessdata_env.model))
    {
        return Some(tessdata_env.model);
    }
    None
}

/// Whether `directory` holds a usable pack for every one of `languages`: a regular file, which in
/// a pin-verified directory must also be the pinned pack of that directory's set when its language
/// has one. A wrong, empty or truncated file there counts as missing.
fn directory_serves(
    directory: &str,
    languages: &[String],
    verified_model: Option<TessdataModel>,
    pins: &PinTables<'_>,
) -> bool {
    !directory.is_empty()
        && !languages.is_empty()
        && languages.iter().all(|lang| {
            let pack = Path::new(directory).join(format!("{lang}.traineddata"));
            pack_serves(&pack, lang, verified_model, pins)
        })
}

fn pack_serves(pack: &Path, lang: &str, verified_model: Option<TessdataModel>, pins: &PinTables<'_>) -> bool {
    match verified_model {
        Some(model) if pins.pin(lang, model).is_some() => pins.classify(lang, pack).is(model),
        _ => pack.is_file(),
    }
}

/// A candidate tessdata directory and the model set its packs are held to, when any
/// ([`verified_dir_model`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchDir {
    pub(crate) path: String,
    pub(crate) verified_model: Option<TessdataModel>,
}

impl SearchDir {
    /// A directory whose files are used as they are.
    #[cfg(test)]
    pub(crate) fn as_given(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            verified_model: None,
        }
    }
}

/// [`tessdata_search_dirs`], each held to the pins the primary resolution holds it to, so the
/// script retry passes never read a pack of another set than the first pass.
pub(crate) fn retry_search_dirs(override_path: Option<&Path>, tessdata_env: &TessdataEnv) -> Vec<SearchDir> {
    tessdata_search_dirs(override_path, tessdata_env)
        .into_iter()
        .map(|path| SearchDir {
            verified_model: verified_dir_model(&path, override_path, tessdata_env, &SYSTEM_TESSDATA_DIRS),
            path,
        })
        .collect()
}

/// The first of `directories` that serves every one of `languages`, by the same rule as the
/// primary resolution ([`directory_serves`]).
pub(crate) fn first_directory_holding(directories: &[SearchDir], languages: &[String]) -> Option<String> {
    require_language_names(languages).ok()?;
    directories
        .iter()
        .find(|dir| directory_serves(&dir.path, languages, dir.verified_model, &PINNED))
        .map(|dir| dir.path.clone())
}

/// Candidate tessdata directories in the resolver's priority order:
/// `override_path` (`OcrConfig.tessdata_path`), `TESSDATA_PREFIX`, the read-only model store
/// roots (`<root>/tessdata/<model>` for `XBERG_MODEL_PATH`), then for
/// [`TessdataModel::Fast`] the flat `<cache>/tessdata`, `<cache>/tessdata/fast` and the system
/// paths, and for [`TessdataModel::Best`] `<cache>/tessdata/best` and the read-only `best`
/// directory an image can provide; system and image directories only unless
/// [`TessdataEnv::system_paths`] is false.
///
/// Shared by [`resolve_tessdata_path_in`] and doctor's check-only probe so both
/// report on the same search chain.
pub(crate) fn tessdata_search_dirs(override_path: Option<&Path>, tessdata_env: &TessdataEnv) -> Vec<String> {
    tessdata_search_dirs_with(override_path, tessdata_env, &SYSTEM_TESSDATA_DIRS)
}

fn tessdata_search_dirs_with(
    override_path: Option<&Path>,
    tessdata_env: &TessdataEnv,
    system: &SystemTessdataDirs<'_>,
) -> Vec<String> {
    let mut dirs = Vec::new();

    if let Some(path) = override_path
        && let Some(path_str) = path.to_str()
        && !path_str.is_empty()
    {
        dirs.push(path_str.to_string());
    }

    if let Some(path) = &tessdata_env.tessdata_prefix
        && !path.is_empty()
    {
        dirs.push(path.clone());
    }

    // Read-only model store roots (`XBERG_MODEL_PATH`) rank before the writable cache, matching
    // how Hugging Face models resolve from the same store.
    dirs.extend(tessdata_env.model_store_roots.iter().map(|root| {
        model_store_tessdata_dir(root, tessdata_env.model)
            .to_string_lossy()
            .into_owned()
    }));

    let cache_base = crate::cache_dir::cache_base_for(tessdata_env.cache_dir.as_deref());
    // ~keep The flat cache comes first for fast so a cache filled before model sets existed,
    // including packs placed there by hand, resolves exactly as it did.
    if tessdata_env.model == TessdataModel::Fast {
        dirs.push(cache_base.join("tessdata").to_string_lossy().into_owned());
    }
    dirs.push(
        model_cache_dir(&cache_base, tessdata_env.model)
            .to_string_lossy()
            .into_owned(),
    );

    // ~keep The flat cache and system packages hold tessdata_fast; searching them for `best` would
    // silently serve fast models and make results depend on what happens to be installed.
    match tessdata_env.model {
        TessdataModel::Fast => {
            if tessdata_env.system_paths {
                dirs.extend(system.fast.iter().map(|path| (*path).to_string()));
            }
        }
        TessdataModel::Best => {
            if tessdata_env.system_paths {
                dirs.extend(system.best.iter().map(|path| (*path).to_string()));
            }
        }
    }

    dirs
}

/// System tessdata directories per model set.
pub(crate) struct SystemTessdataDirs<'a> {
    /// Package-manager directories; they ship `tessdata_fast`.
    pub(crate) fast: &'a [&'a str],
    /// Read-only `best` directories an image can provide.
    pub(crate) best: &'a [&'a str],
}

const SYSTEM_TESSDATA_DIRS: SystemTessdataDirs<'static> = SystemTessdataDirs {
    fast: SYSTEM_TESSDATA_PATHS,
    best: BUILTIN_BEST_TESSDATA_DIRS,
};

/// Where an image can ship read-only `tessdata_best` packs (Unix images only).
#[cfg(unix)]
const BUILTIN_BEST_TESSDATA_DIRS: &[&str] = &["/usr/share/xberg/tessdata/best"];
#[cfg(not(unix))]
const BUILTIN_BEST_TESSDATA_DIRS: &[&str] = &[];

const SYSTEM_TESSDATA_PATHS: &[&str] = &[
    "/opt/homebrew/share/tessdata",
    "/opt/homebrew/opt/tesseract/share/tessdata",
    "/usr/local/opt/tesseract/share/tessdata",
    "/usr/share/tesseract-ocr/5/tessdata",
    "/usr/share/tesseract-ocr/4/tessdata",
    "/usr/share/tessdata",
    "/usr/local/share/tessdata",
    r#"C:\Program Files\Tesseract-OCR\tessdata"#,
    r#"C:\ProgramData\Tesseract-OCR\tessdata"#,
];

/// Materialize missing `model` language files into `tessdata_path`.
///
/// A pack is copied from the first of `sources` holding a file that matches its pin; for
/// [`TessdataModel::Fast`], `eng` can come from the bundled bytes; everything else is a pinned,
/// verified download. A `best` request never uses the bundled model, which is tessdata_fast.
///
/// Returns the languages whose wrong file in the `best` directory could not be moved aside
/// because the directory cannot be written: they are left as they are.
fn materialize_missing_languages(
    tessdata_path: &Path,
    languages: &[String],
    model: TessdataModel,
    sources: &[PathBuf],
    provision: &Provision<'_>,
    verified_best: bool,
) -> Result<Vec<String>, OcrError> {
    let mut used_as_given = Vec::new();
    // ~keep In the managed best directory reached through the search order, a file that is not
    // the pinned pack (hand-copied fast data, an empty or truncated file) is replaced rather than
    // served; a directory the caller named keeps its packs.
    for lang in languages {
        let traineddata_path = tessdata_path.join(format!("{}.traineddata", lang));
        if pack_serves(&traineddata_path, lang, verified_best.then_some(model), provision.pins) {
            continue;
        }
        // ~keep Held until the pack is published, so no other process moves it aside meanwhile.
        let mut _pack_lock = None;
        if verified_best {
            let (set_aside, lock) = provision
                .pins
                .set_aside_locked(lang, model, tessdata_path)
                .map_err(|e| {
                    OcrError::TesseractInitializationFailed(format!(
                        "'{}' is not the pinned {} language pack and could not be moved aside: {e}. Remove or replace it (check the file and directory owner), or \
                         set ocr.tessdata_path to a directory of your own packs to use them as given",
                        traineddata_path.display(),
                        model.repository()
                    ))
                })?;
            if set_aside == crate::ocr::tessdata_download::SetAside::Blocked {
                used_as_given.push(lang.clone());
                continue;
            }
            _pack_lock = lock;
        }
        if provision.pins.adopt(lang, model, tessdata_path, sources) {
            continue;
        }

        if model == TessdataModel::Fast
            && lang == "eng"
            && let Some(bundled_bytes) = xberg_tesseract::bundled_eng_traineddata()
        {
            // ~keep Other threads accept this directory as soon as the file exists, so it must
            // never be visible half-written.
            crate::ocr::tessdata_download::publish(bundled_bytes, &traineddata_path).map_err(|e| {
                OcrError::TesseractInitializationFailed(format!(
                    "Failed to write bundled eng.traineddata to '{}': {}",
                    traineddata_path.display(),
                    e
                ))
            })?;
            tracing::info!("Materialized bundled eng.traineddata to '{}'", tessdata_path.display());
            continue;
        }

        (provision.fetch)(lang, model, tessdata_path)?;
    }

    Ok(used_as_given)
}

/// Resolve all installed Tesseract languages from the tessdata directory.
///
/// Scans the tessdata directory for `*.traineddata` files, filters against
/// known Tesseract language codes (excluding non-language files like `osd`),
/// and returns a `+`-separated language string (e.g., `"eng+fra+deu"`).
///
/// # Arguments
///
/// * `tessdata_dir` - The tessdata directory
///
/// # Returns
///
/// A `+`-separated string of installed language codes, or an error if no languages are found.
pub(super) fn resolve_all_installed_languages(tessdata_dir: &Path) -> Result<String, OcrError> {
    if tessdata_dir.as_os_str().is_empty() {
        return Err(OcrError::TesseractInitializationFailed(
            "Cannot resolve installed languages: tessdata path is empty. \
             Set TESSDATA_PREFIX or install Tesseract with language data."
                .to_string(),
        ));
    }

    if !tessdata_dir.exists() {
        return Err(OcrError::TesseractInitializationFailed(format!(
            "Tessdata directory does not exist: {}",
            tessdata_dir.display()
        )));
    }

    let entries = std::fs::read_dir(tessdata_dir).map_err(|e| {
        OcrError::TesseractInitializationFailed(format!(
            "Failed to read tessdata directory '{}': {}",
            tessdata_dir.display(),
            e
        ))
    })?;

    let mut languages: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let path = entry.path();
            let file_name = path.file_name()?.to_str()?;
            let lang = file_name.strip_suffix(".traineddata")?;
            is_wildcard_language(lang).then(|| lang.to_string())
        })
        .collect();

    if languages.is_empty() {
        return Err(OcrError::TesseractInitializationFailed(format!(
            "No installed Tesseract languages found in '{}'",
            tessdata_dir.display()
        )));
    }

    languages.sort();
    Ok(languages.join("+"))
}

/// Whether a `.traineddata` pack named `language` is one the `all`/`*` wildcard expands to: a
/// known language code, not the orientation (`osd`) or equation (`equ`) model.
pub(crate) fn is_wildcard_language(language: &str) -> bool {
    !matches!(language, "osd" | "equ") && TESSERACT_SUPPORTED_LANGUAGE_CODES.contains(language)
}

/// Strip control characters from text, preserving whitespace.
///
/// Removes control characters (0x00-0x1F, 0x7F) except for newlines, carriage returns, and tabs.
///
/// # Arguments
///
/// * `text` - Text to clean
///
/// # Returns
///
/// Cleaned text with control characters removed
pub(super) fn strip_control_characters(text: &str) -> Cow<'_, str> {
    if text
        .chars()
        .any(|c| matches!(c, '\u{0000}'..='\u{001F}' | '\u{007F}') && c != '\n' && c != '\r' && c != '\t')
    {
        Cow::Owned(
            text.chars()
                .filter(|c| !matches!(c, '\u{0000}'..='\u{001F}' | '\u{007F}') || matches!(c, '\n' | '\r' | '\t'))
                .collect(),
        )
    } else {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests;
