//! Model dependencies shared by OCR result caching and native handle ownership.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use super::script_retry::{self, HanModels, RetryModels, hash_language_models, hash_model_file};
use super::validation::{SearchDir, TessdataEnv, resolve_tessdata_path_in, retry_search_dirs};
use crate::ocr::error::OcrError;
use crate::ocr::types::TesseractConfig;

fn invalidate_script_cache(invalidated: &AtomicBool, script: &str, error: &OcrError) {
    if !invalidated.swap(true, Ordering::AcqRel) {
        crate::core::extractor::cacheability::invalidate_current();
        tracing::warn!(script, %error, "script retry skipped or changed; bypassing result cache");
    }
}

#[derive(Clone)]
pub(super) struct ModelContext {
    pub(super) directory: String,
    /// `directory` as caches key it, resolved once with the context rather than on every key.
    canonical_directory: std::path::PathBuf,
    pub(super) osd_revision: Option<blake3::Hash>,
    /// The identity of each primary language's model file
    /// ([`hash_pack_identities`](super::validation::hash_pack_identities)), for cache and pool
    /// keys. Unlike `primary` it is taken for every PSM; on Unix and Windows it reads a file at most
    /// once per version.
    identity: Option<PackIdentity>,
    primary: Option<PrimaryModels>,
    retry: Option<RetryContext>,
    invalidated: Arc<AtomicBool>,
    fast_english: Arc<OnceLock<bool>>,
    han_cache_invalidated: Arc<AtomicBool>,
    vertical_cache_invalidated: Arc<AtomicBool>,
    khmer_cache_invalidated: Arc<AtomicBool>,
    operation: Option<crate::core::extractor::cacheability::Cacheability>,
}

#[derive(Clone)]
struct PackIdentity {
    languages: Vec<String>,
    hash: blake3::Hash,
    /// False when a file has no stamp: results and engines are then neither stored nor reused,
    /// since `hash` cannot tell the file from a replacement of the same size.
    known: bool,
}

/// The identity hash of `languages`' model files in `directory`, and whether every file could be
/// identified.
fn identify_packs(directory: &str, languages: &[String]) -> (blake3::Hash, bool) {
    let mut hasher = blake3::Hasher::new();
    let known = super::validation::hash_pack_identities(
        &mut hasher,
        std::path::Path::new(directory),
        languages.iter().map(String::as_str),
    );
    (hasher.finalize(), known)
}

/// Open the engine's model context for `language` in `directory`, as an OCR read of a config
/// naming that directory does, for tests of the outer key outside this module.
#[cfg(all(test, feature = "pdf", any(unix, windows)))]
pub(crate) fn model_context_for_tests(directory: &std::path::Path, language: &str) {
    ModelContext::for_config(
        directory.to_str().unwrap().to_owned(),
        3,
        vec![language.to_owned()],
        ReadSelection::naming(directory),
    )
    .unwrap();
}

/// The tessdata selection a context reads its primary languages under, as the outer key binds
/// them: the config's model set and configured directory, and whether its languages are those a
/// wildcard (`all`/`*`) was expanded to.
#[derive(Clone, Copy)]
pub(super) struct ReadSelection<'a> {
    model: crate::core::config::TessdataModel,
    directory: Option<&'a std::path::Path>,
    wildcard: bool,
}

impl<'a> ReadSelection<'a> {
    pub(super) fn of(config: &'a TesseractConfig) -> Self {
        Self {
            model: config.tessdata_model,
            directory: config.tessdata_path.as_deref(),
            wildcard: false,
        }
    }

    /// This selection, for languages expanded from a wildcard: the read is recorded under the
    /// wildcard, which the outer key binds instead of the expanded list.
    pub(super) fn expanded_from_wildcard(self) -> Self {
        Self { wildcard: true, ..self }
    }

    /// Record that this selection read `languages` from `directory`.
    pub(super) fn record_read(self, languages: &[&str], directory: &std::path::Path) {
        // ~keep The key binds a wildcard under `*` alone; recording the expanded list too would
        // check it against a named selection of the same list that keyed another directory.
        let languages: &[&str] = if self.wildcard { &["*"] } else { languages };
        crate::core::extractor::cacheability::read_primary_directory(
            &crate::core::extractor::cacheability::PrimarySelection {
                model: self.model,
                directory: self.directory,
                languages,
            },
            directory,
        );
    }

    /// The selection of a `fast` config whose `tessdata_path` is `directory`.
    #[cfg(test)]
    pub(super) fn naming(directory: &'a std::path::Path) -> Self {
        Self {
            model: crate::core::config::TessdataModel::Fast,
            directory: Some(directory),
            wildcard: false,
        }
    }
}

#[derive(Clone)]
struct PrimaryModels {
    languages: Vec<String>,
    revision: blake3::Hash,
}

#[derive(Clone)]
struct RetryContext {
    directories: Vec<SearchDir>,
    models: Option<RetryModels>,
    noisy_below: f64,
    khmer_retry: bool,
}

impl ModelContext {
    #[cfg(test)]
    pub(super) fn resolve(config: &TesseractConfig) -> Result<Self, OcrError> {
        Self::resolve_with_retry(config, None)
    }

    #[cfg(test)]
    pub(super) fn resolve_with_retry(config: &TesseractConfig, retry_threshold: Option<f64>) -> Result<Self, OcrError> {
        Self::resolve_for(config, retry_threshold, false, ReadSelection::of(config))
    }

    /// Resolve the directory that serves `config`'s languages and open its model context,
    /// recording the primary read under `selection`. With `retry_threshold`, also select the
    /// script-retry models a result below it may be read again with.
    pub(super) fn resolve_for(
        config: &TesseractConfig,
        retry_threshold: Option<f64>,
        khmer_retry: bool,
        selection: ReadSelection<'_>,
    ) -> Result<Self, OcrError> {
        let languages = config
            .language
            .split('+')
            .map(|lang| lang.trim().to_string())
            .collect::<Vec<_>>();
        let env = TessdataEnv::from_process().for_model(config.tessdata_model);
        let override_path = config.tessdata_path.as_deref();
        let directory = resolve_tessdata_path_in(&languages, override_path, &env).inspect_err(|_| {
            if matches!(config.psm, 0 | 1 | 12) {
                crate::core::extractor::cacheability::invalidate_current();
            }
        })?;
        let mut context = Self::for_config(directory, config.psm, languages, selection)?;
        if let Some(noisy_below) = retry_threshold.filter(|_| script_retry::supports_retry(config, khmer_retry))
            && !crate::core::extractor::cacheability::ocr_stop_requested()
        {
            context.select_retry(config, retry_search_dirs(override_path, &env), noisy_below, khmer_retry);
        }
        Ok(context)
    }

    fn select_retry(
        &mut self,
        config: &TesseractConfig,
        directories: Vec<SearchDir>,
        noisy_below: f64,
        khmer_retry: bool,
    ) {
        RetryModels::observe_horizontal(&directories, &config.language);
        let horizontal =
            RetryModels::resolve_horizontal(&directories, &config.language, config.psm).unwrap_or_else(|error| {
                self.invalidate_han_cache(&error);
                None
            });
        let vertical =
            RetryModels::resolve_vertical(&directories, &config.language, config.psm).unwrap_or_else(|error| {
                self.invalidate_vertical_cache(&error);
                None
            });
        let han = HanModels::from_snapshots(horizontal, vertical);
        let khmer = match RetryModels::resolve_requested_khmer(&directories, &config.language, config.psm, khmer_retry)
        {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.invalidate_khmer_cache(&error);
                None
            }
        };
        let models = RetryModels::from_snapshots(han, khmer);
        if models.is_some() && self.primary.is_none() {
            // ~keep The first pass can use a different directory from the complete retry set.
            let languages: Vec<String> = config.language.split('+').map(|name| name.trim().into()).collect();
            match self.read_primary_revision(&languages) {
                Ok(revision) => self.primary = Some(PrimaryModels { languages, revision }),
                Err(error) => return self.invalidate_retry(&error),
            }
        }
        self.retry = Some(RetryContext {
            directories,
            models,
            noisy_below,
            khmer_retry,
        });
    }

    pub(super) fn capture_primary(&self, language: &str) -> Result<Option<script_retry::RetryModelFiles>, OcrError> {
        if self.primary.is_none() && self.osd_revision.is_none() {
            return Ok(None);
        }
        let languages: Vec<_> = language.split('+').map(|name| name.trim().to_owned()).collect();
        let mut hash = self.primary_hasher(&languages)?;
        if let Some(primary) = &self.primary
            && (languages != primary.languages || hash.finalize() != primary.revision)
        {
            return Err(OcrError::ProcessingFailed(
                "Primary Tesseract models changed before initialization".into(),
            ));
        }
        if let Some(expected) = self.osd_revision {
            hash.update(expected.as_bytes());
        }
        let models = script_retry::ModelSet::from_revision(
            self.directory.clone(),
            languages.join("+"),
            hash.finalize(),
            self.osd_revision.is_some(),
        );
        script_retry::RetryModelFiles::capture(&models).map(Some)
    }

    pub(super) fn primary_revision(&self) -> Option<blake3::Hash> {
        self.primary.as_ref().map(|primary| primary.revision)
    }

    /// The model directory as caches key it.
    pub(super) fn canonical_directory(&self) -> &std::path::Path {
        &self.canonical_directory
    }

    /// What identifies the primary model files this context was resolved against.
    pub(super) fn identity(&self) -> Option<blake3::Hash> {
        self.identity.as_ref().map(|identity| identity.hash)
    }

    /// Whether the primary model files are still the ones this context was resolved against and
    /// could be identified at all: a pack replaced between resolution and use must not have the
    /// text or engine read from it kept under the old key.
    ///
    /// Either failure also invalidates the enclosing operation: a pack restored before the outer
    /// result is published would otherwise let text read from the other pack be stored under the
    /// key computed for the restored one.
    fn packs_are_current(&self) -> bool {
        let Some(identity) = &self.identity else {
            return true;
        };
        if !identity.known {
            crate::core::extractor::cacheability::invalidate_current();
            return false;
        }
        if identify_packs(&self.directory, &identity.languages) == (identity.hash, true) {
            return true;
        }
        self.invalidated.store(true, Ordering::Release);
        crate::core::extractor::cacheability::invalidate_current();
        tracing::warn!("Tesseract model files changed during use; skipping cache reuse and discarding native state");
        false
    }

    fn read_primary_revision(&self, languages: &[String]) -> Result<blake3::Hash, OcrError> {
        self.primary_hasher(languages).map(|hash| hash.finalize())
    }

    fn primary_hasher(&self, languages: &[String]) -> Result<blake3::Hasher, OcrError> {
        hash_language_models(
            std::path::Path::new(&self.directory),
            languages.iter().map(String::as_str),
            hash_model_file,
        )
    }

    fn primary_is_current(&self) -> bool {
        let Some(primary) = self.primary.as_ref() else {
            return true;
        };
        let error = match self.read_primary_revision(&primary.languages) {
            Ok(revision) if revision == primary.revision => return true,
            Ok(_) => OcrError::ProcessingFailed("Primary Tesseract models changed during OCR".into()),
            Err(error) => error,
        };
        self.invalidate_retry(&error);
        false
    }

    /// Only the pinned fast English model has been measured for pale-stroke recovery.
    pub(super) fn is_pinned_fast_english(&self) -> bool {
        *self.fast_english.get_or_init(|| {
            let Some(&(_, expected, size)) =
                crate::ocr::tessdata_download::pinned_packs(crate::core::config::TessdataModel::Fast)
                    .iter()
                    .find(|&&(language, _, _)| language == "eng")
            else {
                return false;
            };
            let path = std::path::Path::new(&self.directory).join("eng.traineddata");
            match std::fs::metadata(&path) {
                Ok(metadata) if metadata.len() != size => return false,
                Ok(_) => {}
                Err(_) => {
                    self.invalidate_preprocessing();
                    return false;
                }
            }
            let Some(digest) = crate::ocr::tessdata_download::content_sha256(&path) else {
                self.invalidate_preprocessing();
                return false;
            };
            digest == expected
        })
    }

    /// A transient preprocessing failure must not publish the fallback OCR or its parent result.
    pub(super) fn invalidate_preprocessing(&self) {
        self.invalidated.store(true, Ordering::Release);
        crate::core::extractor::cacheability::invalidate_current();
    }

    pub(super) fn invalidate_retry(&self, error: &OcrError) {
        self.invalidated.store(true, Ordering::Release);
        crate::core::extractor::cacheability::invalidate_current();
        tracing::warn!(%error, "script retry skipped or changed; bypassing result cache");
    }

    pub(super) fn invalidate_han_cache(&self, error: &OcrError) {
        invalidate_script_cache(&self.han_cache_invalidated, "Han", error);
    }

    pub(super) fn invalidate_vertical_cache(&self, error: &OcrError) {
        invalidate_script_cache(&self.vertical_cache_invalidated, "vertical Japanese", error);
    }

    pub(super) fn invalidate_khmer_cache(&self, error: &OcrError) {
        invalidate_script_cache(&self.khmer_cache_invalidated, "Khmer", error);
    }

    pub(super) fn retry_models(
        &self,
        config: &TesseractConfig,
        mean_confidence: f64,
        han_is_plausible: impl FnOnce() -> bool,
    ) -> Option<RetryModels> {
        let retry = self.retry.as_ref()?;
        if mean_confidence >= retry.noisy_below || self.invalidated.load(Ordering::Acquire) {
            return None;
        }
        let mut models = retry.models.clone()?;
        models.han = models.han.filter(|_| han_is_plausible()).and_then(|han| {
            HanModels::from_snapshots(
                han.horizontal.filter(|_| self.han_retry_is_current(config)),
                han.vertical_japanese.filter(|_| self.vertical_retry_is_current(config)),
            )
        });
        if models.khmer.is_some() && !self.khmer_retry_is_current(config) {
            models.khmer = None;
        }
        RetryModels::from_snapshots(models.han, models.khmer)
    }

    pub(super) fn han_retry_is_current(&self, config: &TesseractConfig) -> bool {
        if self.invalidated.load(Ordering::Acquire) || self.han_cache_invalidated.load(Ordering::Acquire) {
            return false;
        }
        let Some(retry) = &self.retry else {
            return true;
        };
        let expected = retry
            .models
            .as_ref()
            .and_then(|models| models.han.as_ref())
            .and_then(|han| han.horizontal.as_ref());
        match RetryModels::resolve_horizontal(&retry.directories, &config.language, config.psm) {
            Ok(current) if current.as_ref() == expected => return true,
            Ok(_) => self.invalidate_han_cache(&OcrError::ProcessingFailed(
                "Selected Han retry models changed during OCR".into(),
            )),
            Err(error) => self.invalidate_han_cache(&error),
        }
        false
    }

    pub(super) fn vertical_retry_is_current(&self, config: &TesseractConfig) -> bool {
        if self.invalidated.load(Ordering::Acquire) || self.vertical_cache_invalidated.load(Ordering::Acquire) {
            return false;
        }
        let Some(retry) = &self.retry else {
            return true;
        };
        let expected = retry
            .models
            .as_ref()
            .and_then(|models| models.han.as_ref())
            .and_then(|han| han.vertical_japanese.as_ref());
        match RetryModels::resolve_vertical(&retry.directories, &config.language, config.psm) {
            Ok(current) if current.as_ref() == expected => return true,
            Ok(_) => self.invalidate_vertical_cache(&OcrError::ProcessingFailed(
                "Selected vertical Japanese model changed during OCR".into(),
            )),
            Err(error) => self.invalidate_vertical_cache(&error),
        }
        false
    }

    pub(super) fn khmer_retry_is_current(&self, config: &TesseractConfig) -> bool {
        if self.invalidated.load(Ordering::Acquire) || self.khmer_cache_invalidated.load(Ordering::Acquire) {
            return false;
        }
        let Some(retry) = &self.retry else {
            return true;
        };
        let expected = retry.models.as_ref().and_then(|models| models.khmer.as_ref());
        let error = match RetryModels::resolve_requested_khmer(
            &retry.directories,
            &config.language,
            config.psm,
            retry.khmer_retry,
        ) {
            Ok(current) if current.as_ref() == expected => return true,
            Ok(_) => OcrError::ProcessingFailed("Selected Khmer retry models changed during OCR".into()),
            Err(error) => error,
        };
        self.invalidate_khmer_cache(&error);
        false
    }

    pub(super) fn if_result_current<T>(&self, config: &TesseractConfig, action: impl FnOnce() -> T) -> Option<T> {
        if !self.vertical_retry_is_current(config)
            || !self.han_retry_is_current(config)
            || !self.khmer_retry_is_current(config)
        {
            return None;
        }
        self.if_current(action)
    }

    pub(super) fn for_provisioned(config: &TesseractConfig) -> Result<Self, OcrError> {
        let directory = config
            .tessdata_path
            .as_deref()
            .and_then(std::path::Path::to_str)
            .filter(|directory| !directory.is_empty())
            .ok_or_else(|| {
                OcrError::InvalidConfiguration("Provisioned OCR requires an explicit model directory".into())
            })?;
        super::validation::validate_language_and_traineddata(&config.language, directory)?;
        let languages = config.language.split('+').map(|name| name.trim().to_owned()).collect();
        Self::for_config(directory.to_owned(), config.psm, languages, ReadSelection::of(config))
    }

    fn for_config(
        directory: String,
        psm: u8,
        languages: Vec<String>,
        selection: ReadSelection<'_>,
    ) -> Result<Self, OcrError> {
        let mut context = Self::for_path(directory, psm)?;
        selection.record_read(
            &languages.iter().map(String::as_str).collect::<Vec<_>>(),
            &context.canonical_directory,
        );
        let (hash, known) = identify_packs(&context.directory, &languages);
        if known {
            crate::core::extractor::cacheability::observe_primary_packs(
                &context.canonical_directory,
                &languages.iter().map(String::as_str).collect::<Vec<_>>(),
                hash,
            );
        }
        context.identity = Some(PackIdentity {
            languages: languages.clone(),
            hash,
            known,
        });
        if context.osd_revision.is_some() {
            let revision = context.read_primary_revision(&languages)?;
            context.primary = Some(PrimaryModels { languages, revision });
        }
        Ok(context)
    }

    pub(super) fn for_path(directory: String, psm: u8) -> Result<Self, OcrError> {
        // Match pinned Tesseract's PSM_OSD_ENABLED: these modes load and retain osd.traineddata. ~keep
        let osd_revision = if matches!(psm, 0 | 1 | 12) {
            let revision = osd_revision_with(std::path::Path::new(&directory), hash_model_file)?;
            // ~keep The outer key identified this file through the memo; observing it the same way
            // here is what meets a swap and restore between the key and the engine.
            crate::core::extractor::cacheability::osd_identity(std::path::Path::new(&directory))
                .map_err(|error| OcrError::ProcessingFailed(format!("identify the OSD model: {error}")))?;
            Some(revision)
        } else {
            None
        };
        Ok(Self {
            canonical_directory: super::validation::canonical_tessdata_dir(&directory),
            directory,
            osd_revision,
            identity: None,
            primary: None,
            retry: None,
            invalidated: Arc::new(AtomicBool::new(false)),
            fast_english: Arc::new(OnceLock::new()),
            han_cache_invalidated: Arc::new(AtomicBool::new(false)),
            vertical_cache_invalidated: Arc::new(AtomicBool::new(false)),
            khmer_cache_invalidated: Arc::new(AtomicBool::new(false)),
            operation: osd_revision.and_then(|_| crate::core::extractor::cacheability::current()),
        })
    }

    pub(super) fn if_current<T>(&self, action: impl FnOnce() -> T) -> Option<T> {
        if self.invalidated.load(Ordering::Acquire)
            || self
                .operation
                .as_ref()
                .is_some_and(|operation| !operation.is_cacheable())
            || !self.packs_are_current()
            || !self.primary_is_current()
        {
            return None;
        }
        let Some(expected) = self.osd_revision else {
            return Some(action());
        };
        // Files can change while waiting for or using a handle; uncertain state must not be retained. ~keep
        match osd_revision_with(std::path::Path::new(&self.directory), crate::cache::blake3_hash_file) {
            Ok(current) if current == expected => Some(action()),
            Ok(_) => {
                self.invalidated.store(true, Ordering::Release);
                tracing::warn!(
                    "Tesseract OSD model changed during use; skipping cache reuse and discarding native state"
                );
                None
            }
            Err(error) => {
                self.invalidated.store(true, Ordering::Release);
                tracing::warn!(
                    %error,
                    "Cannot revalidate Tesseract OSD model; skipping cache reuse and discarding native state"
                );
                None
            }
        }
    }

    pub(super) fn result_key(&self, config: &TesseractConfig) -> String {
        let mut base = super::config::hash_config_in(config, &self.canonical_directory);
        // ~keep The directory path alone keeps matching after a pack is replaced in place.
        if let Some(identity) = self.identity() {
            let mut hash = blake3::Hasher::new();
            hash.update(b"tesseract-primary-model-identity-v1");
            hash.update(base.as_bytes());
            hash.update(identity.as_bytes());
            base = hash.finalize().to_hex().to_string();
        }
        if let Some(retry) = self.retry.as_ref() {
            let mut hash = blake3::Hasher::new();
            hash.update(b"tesseract-script-retry-v7");
            hash.update(base.as_bytes());
            hash.update(&retry.noisy_below.to_bits().to_le_bytes());
            if retry.khmer_retry {
                hash.update(b"mixed-pdf-khmer-supplement-v6");
            }
            if let Some(models) = &retry.models {
                models.hash_into(&mut hash);
            }
            if let Some(revision) = self.primary_revision() {
                hash.update(revision.as_bytes());
            }
            base = hash.finalize().to_hex().to_string();
        }
        let Some(revision) = self.osd_revision else {
            return base;
        };
        let mut hash = blake3::Hasher::new();
        hash.update(b"tesseract-osd-model-result-v2");
        hash.update(base.as_bytes());
        hash.update(revision.as_bytes());
        if let Some(primary) = self.primary_revision() {
            hash.update(primary.as_bytes());
        }
        hash.finalize().to_hex().to_string()
    }
}

fn osd_revision_with(
    directory: &std::path::Path,
    read_hash: impl FnOnce(&std::path::Path) -> crate::Result<String>,
) -> Result<blake3::Hash, OcrError> {
    crate::core::extractor::cacheability::osd_revision_with(directory, read_hash)
        .map_err(|error| model_read_error(&directory.join("osd.traineddata"), error))
}

fn model_read_error(path: &std::path::Path, error: impl std::fmt::Display) -> OcrError {
    OcrError::IOError(format!(
        "Cannot identify Tesseract OSD model '{}': {error}",
        path.display()
    ))
}

/// Make every model read of the file at `path` fail while it stays a regular file, on every
/// platform and for every user, root included.
#[cfg(test)]
pub(super) fn make_unreadable(path: &std::path::Path) {
    crate::cache::unreadable_for_tests::insert(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_key_changes_when_a_primary_model_is_replaced_in_place_without_osd() {
        let root = tempfile::tempdir().unwrap();
        let english = root.path().join("eng.traineddata");
        std::fs::write(&english, b"first model").unwrap();
        std::fs::write(root.path().join("deu.traineddata"), b"german").unwrap();
        let config = TesseractConfig {
            language: "eng".into(),
            tessdata_path: Some(root.path().into()),
            psm: 3,
            ..Default::default()
        };
        let key = || {
            let context = ModelContext::for_provisioned(&config).unwrap();
            assert!(context.osd_revision.is_none() && context.primary_revision().is_none());
            context.result_key(&config)
        };

        let first = key();
        assert_eq!(first, key(), "an unchanged model keeps its entries");
        std::fs::write(root.path().join("deu.traineddata"), b"another german model").unwrap();
        assert_eq!(first, key(), "a language that is not requested is not part of the key");
        // ~keep A different length: two writes within one clock tick can share a modification time.
        std::fs::write(&english, b"a replaced model").unwrap();
        assert_ne!(
            first,
            key(),
            "text read with the old model must not be served for the new one"
        );
    }

    #[test]
    fn result_key_ignores_how_the_directory_is_spelled() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("eng.traineddata"), b"model").unwrap();
        let key = |directory: String| {
            let config = TesseractConfig {
                language: "eng".into(),
                tessdata_path: Some(directory.into()),
                psm: 3,
                ..Default::default()
            };
            ModelContext::for_provisioned(&config).unwrap().result_key(&config)
        };
        let directory = root.path().to_str().unwrap();

        assert_eq!(
            key(directory.to_owned()),
            key(format!("{directory}{}", std::path::MAIN_SEPARATOR))
        );
    }

    #[cfg(unix)]
    #[test]
    fn result_key_names_the_directory_resolved_with_the_context() {
        let root = tempfile::tempdir().unwrap();
        let (first, second, link) = (root.path().join("a"), root.path().join("b"), root.path().join("link"));
        for directory in [&first, &second] {
            std::fs::create_dir(directory).unwrap();
            std::fs::write(directory.join("eng.traineddata"), b"model").unwrap();
        }
        std::os::unix::fs::symlink(&first, &link).unwrap();
        let config = TesseractConfig {
            language: "eng".into(),
            psm: 3,
            ..Default::default()
        };
        let context = ModelContext::for_path(link.to_str().unwrap().into(), config.psm).unwrap();
        let key = context.result_key(&config);
        assert_eq!(context.canonical_directory(), std::fs::canonicalize(&first).unwrap());

        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&second, &link).unwrap();
        assert_eq!(
            context.result_key(&config),
            key,
            "the directory is resolved once with the context, not again for every key"
        );
        assert_ne!(
            ModelContext::for_path(link.to_str().unwrap().into(), config.psm)
                .unwrap()
                .result_key(&config),
            key
        );
    }

    #[test]
    fn osd_only_key_requires_the_captured_osd_bytes() {
        let root = tempfile::tempdir().unwrap();
        let osd = root.path().join("osd.traineddata");
        std::fs::write(root.path().join("eng.traineddata"), b"language").unwrap();
        std::fs::write(&osd, b"revision A").unwrap();
        let models = ModelContext::for_path(root.path().to_str().unwrap().to_owned(), 1).unwrap();
        assert!(models.primary_revision().is_none());
        let files = models.capture_primary("eng").unwrap().unwrap();
        let captured = std::path::Path::new(files.directory().unwrap()).join("osd.traineddata");
        std::fs::write(&osd, b"revision B").unwrap();
        assert_eq!(std::fs::read(captured).unwrap(), b"revision A");
        assert!(matches!(
            models.capture_primary("eng"),
            Err(OcrError::ProcessingFailed(message)) if message.contains("models changed")
        ));
    }

    #[test]
    fn missing_present_and_non_file_osd_are_distinct_for_every_osd_mode() {
        let root = tempfile::tempdir().unwrap();
        let osd = root.path().join("osd.traineddata");
        for psm in [0, 1, 12] {
            let snapshot = || ModelContext::for_path(root.path().to_str().unwrap().into(), psm).unwrap();
            let missing = snapshot().osd_revision;
            std::fs::create_dir(&osd).unwrap();
            let not_file = snapshot().osd_revision;
            std::fs::remove_dir(&osd).unwrap();
            std::fs::write(&osd, b"orientation model fixture").unwrap();
            let present = snapshot().osd_revision;
            assert!(missing.is_some());
            assert_ne!(missing, not_file);
            assert_ne!(missing, present);
            assert_ne!(not_file, present);
            assert_eq!(present, snapshot().osd_revision);
            std::fs::remove_file(&osd).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn read_errors_are_contextual_and_non_osd_modes_never_inspect_the_model() {
        let root = tempfile::tempdir().unwrap();
        let osd = root.path().join("osd.traineddata");
        std::os::unix::fs::symlink(&osd, &osd).unwrap();
        for psm in 0..14 {
            let snapshot = ModelContext::for_path(root.path().to_str().unwrap().into(), psm);
            if matches!(psm, 0 | 1 | 12) {
                assert!(matches!(snapshot, Err(OcrError::IOError(message))
                    if message.contains("Cannot identify Tesseract OSD model") && message.contains("osd.traineddata")));
            } else {
                let snapshot = snapshot.unwrap();
                assert!(snapshot.osd_revision.is_none());
                let config = TesseractConfig {
                    psm,
                    ..Default::default()
                };
                assert_eq!(
                    snapshot.result_key(&config),
                    super::super::config::hash_config(&config, &snapshot.directory)
                );
            }
        }
    }

    #[test]
    fn result_keys_use_the_captured_revision_without_reading_models_again() {
        let root = tempfile::tempdir().unwrap();
        let osd = root.path().join("osd.traineddata");
        std::fs::write(&osd, b"orientation model fixture").unwrap();
        let snapshot = ModelContext::for_path(root.path().to_str().unwrap().into(), 1).unwrap();
        let config = TesseractConfig {
            psm: 1,
            ..Default::default()
        };
        let key = snapshot.result_key(&config);
        std::fs::remove_file(&osd).unwrap();
        assert_eq!(
            key,
            snapshot.result_key(&config),
            "result identity must use its shared resolved snapshot"
        );
        let missing = ModelContext::for_path(root.path().to_str().unwrap().into(), 1).unwrap();
        assert_ne!(key, missing.result_key(&config));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn khmer_snapshot_io_failure_keeps_han_and_blocks_cache() {
        use crate::core::extractor::cacheability;

        cacheability::scope(async {
            let root = tempfile::tempdir().unwrap();
            let directory = root.path().to_str().unwrap().to_owned();
            for name in ["eng", "osd", "chi_sim", "khm"] {
                std::fs::write(root.path().join(format!("{name}.traineddata")), name).unwrap();
            }
            make_unreadable(&root.path().join("khm.traineddata"));
            let config = TesseractConfig {
                psm: 3,
                ..Default::default()
            };
            let mut context = ModelContext::for_path(directory.clone(), config.psm).unwrap();
            context.select_retry(&config, vec![SearchDir::as_given(directory)], 75.0, true);
            assert!(
                context.retry_models(&config, 30.0, || true).is_some(),
                "Han must remain selectable"
            );
            assert!(context.if_result_current(&config, || ()).is_none());
            assert!(!cacheability::can_publish_outer_result());
        })
        .await;
    }

    #[cfg(feature = "ocr-tesseract-bundled-eng")]
    #[test]
    fn marks_only_first_pass_selects_han_osd() {
        let api = xberg_tesseract::TesseractAPI::new().unwrap();
        let root = tempfile::tempdir().unwrap();
        for name in ["eng", "osd", "chi_sim"] {
            std::fs::write(root.path().join(format!("{name}.traineddata")), name).unwrap();
        }
        let directory = root.path().to_str().unwrap().to_owned();
        let config = TesseractConfig {
            psm: 3,
            ..Default::default()
        };
        let mut context = ModelContext::for_path(directory.clone(), config.psm).unwrap();
        context.select_retry(&config, vec![SearchDir::as_given(directory)], 75.0, false);
        let header = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext";
        for (token, confidence, expected) in [("|", 20, true), ("|", 65, false), ("1", 20, false)] {
            let tsv = format!("{header}\n5\t1\t1\t1\t1\t1\t0\t100\t3\t40\t{confidence}\t{token}");
            let retry = context.retry_models(&config, f64::from(confidence), || {
                script_retry::first_read_suggests_han(&api, Some(&tsv))
            });
            assert_eq!(
                retry.is_some_and(|models| models.han.is_some()),
                expected,
                "{token} at {confidence}"
            );
        }
    }

    #[test]
    fn han_gate_keeps_requested_khmer_retry() {
        let root = tempfile::tempdir().unwrap();
        for name in ["eng", "osd", "chi_sim", "khm"] {
            std::fs::write(root.path().join(format!("{name}.traineddata")), name).unwrap();
        }
        let directory = root.path().to_str().unwrap().to_owned();
        let config = TesseractConfig {
            psm: 3,
            ..Default::default()
        };
        let mut context = ModelContext::for_path(directory.clone(), config.psm).unwrap();
        context.select_retry(&config, vec![SearchDir::as_given(directory)], 75.0, true);
        let models = context.retry_models(&config, 30.0, || false).unwrap();
        assert!(models.han.is_none());
        assert!(models.khmer.is_some());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn han_snapshot_io_failure_keeps_khmer_and_blocks_cache() {
        assert_han_snapshot_failure_keeps_khmer(true).await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn han_pre_read_drift_keeps_khmer_and_blocks_cache() {
        assert_han_snapshot_failure_keeps_khmer(false).await;
    }

    fn han_retry_fixture() -> (tempfile::TempDir, String) {
        let root = tempfile::tempdir().unwrap();
        for name in ["eng", "osd", "chi_sim"] {
            std::fs::write(
                root.path().join(format!("{name}.traineddata")),
                format!("{name} fixture"),
            )
            .unwrap();
        }
        let directory = root.path().to_str().unwrap().to_owned();
        (root, directory)
    }

    fn select_han_retry(directory: &str, config: &TesseractConfig) -> ModelContext {
        let mut context = ModelContext::for_path(directory.to_owned(), config.psm).unwrap();
        context.select_retry(config, vec![SearchDir::as_given(directory)], 75.0, false);
        context
    }

    #[test]
    fn han_retry_rechecks_do_not_hash_the_packs_again() {
        use crate::ocr::tessdata_download::without_reading_packs;

        let (root, directory) = han_retry_fixture();
        let config = TesseractConfig {
            psm: 3,
            ..Default::default()
        };
        let context = select_han_retry(&directory, &config);
        // ~keep A new stamp, so a pack identity could only come from reading the file, which the
        // memo-only run refuses; elsewhere no identity is ever memoized.
        std::fs::write(root.path().join("chi_sim.traineddata"), b"chi_sim fixture, replaced").unwrap();
        assert_eq!(
            without_reading_packs(|| context.han_retry_is_current(&config)),
            Some(false),
            "the recheck compares snapshots, sees the change, and never hashes a pack identity"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn primary_pack_rollback_between_key_and_ocr_cannot_publish() {
        use crate::core::extractor::cacheability;

        let root = tempfile::tempdir().unwrap();
        let directory = root.path().to_str().unwrap().to_owned();
        let english = root.path().join("eng.traineddata");
        std::fs::write(&english, b"primary model A").unwrap();
        let open = || {
            ModelContext::for_config(
                directory.clone(),
                3,
                vec!["eng".to_owned()],
                ReadSelection::naming(root.path()),
            )
            .unwrap()
        };

        cacheability::scope(async {
            open();
            assert!(cacheability::can_publish_outer_result());
            // ~keep A different length: two writes in one clock tick can share a modification time.
            std::fs::write(&english, b"primary model B, read meanwhile").unwrap();
            open();
            std::fs::write(&english, b"primary model A").unwrap();
            open();
            assert!(!cacheability::can_publish_outer_result());
        })
        .await;

        cacheability::scope(async {
            open();
            open();
            assert!(
                cacheability::can_publish_outer_result(),
                "an unchanged pack still publishes"
            );
        })
        .await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn primary_pack_swapped_after_the_key_and_restored_before_ocr_cannot_publish() {
        use crate::core::extractor::{cache_context::key_for_tests, cacheability};

        let root = tempfile::tempdir().unwrap();
        let directory = root.path().to_str().unwrap().to_owned();
        let english = root.path().join("eng.traineddata");
        std::fs::write(&english, b"primary model A").unwrap();

        cacheability::scope(async {
            assert!(key_for_tests(root.path(), &["eng"]));
            assert!(cacheability::can_publish_outer_result());
            // ~keep A different length: two writes in one clock tick can share a modification time.
            std::fs::write(&english, b"primary model B, read meanwhile").unwrap();
            ModelContext::for_config(
                directory.clone(),
                3,
                vec!["eng".to_owned()],
                ReadSelection::naming(root.path()),
            )
            .unwrap();
            std::fs::write(&english, b"primary model A").unwrap();
            ModelContext::for_config(
                directory.clone(),
                3,
                vec!["eng".to_owned()],
                ReadSelection::naming(root.path()),
            )
            .unwrap();
            assert!(
                !cacheability::can_publish_outer_result(),
                "text read from model B must not be published under the key of model A"
            );
        })
        .await;

        cacheability::scope(async {
            assert!(key_for_tests(root.path(), &["eng"]));
            ModelContext::for_config(
                directory.clone(),
                3,
                vec!["eng".to_owned()],
                ReadSelection::naming(root.path()),
            )
            .unwrap();
            assert!(
                cacheability::can_publish_outer_result(),
                "unchanged packs still publish"
            );
        })
        .await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn text_read_from_another_directory_than_the_key_recorded_cannot_publish() {
        use crate::core::extractor::{cache_context::key_for_tests, cacheability};

        let keyed = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        for root in [&keyed, &fallback] {
            std::fs::write(root.path().join("eng.traineddata"), b"one english model").unwrap();
            std::fs::write(root.path().join("deu.traineddata"), b"one german model").unwrap();
        }
        let read_from = |root: &tempfile::TempDir, language: &str| {
            ModelContext::for_config(
                root.path().to_str().unwrap().to_owned(),
                3,
                vec![language.to_owned()],
                ReadSelection::naming(root.path()),
            )
            .unwrap();
        };

        cacheability::scope(async {
            assert!(key_for_tests(keyed.path(), &["eng"]));
            read_from(&fallback, "eng");
            // ~keep The key's directory serves again by the time the publish check recomputes it.
            assert!(key_for_tests(keyed.path(), &["eng"]));
            assert!(
                !cacheability::can_publish_outer_result(),
                "text read from the fallback directory must not be published under the key of the first"
            );
        })
        .await;

        cacheability::scope(async {
            read_from(&fallback, "eng");
            assert!(key_for_tests(keyed.path(), &["eng"]));
            assert!(
                !cacheability::can_publish_outer_result(),
                "the order of the key and the read does not matter"
            );
        })
        .await;

        cacheability::scope(async {
            assert!(key_for_tests(keyed.path(), &["eng"]));
            read_from(&keyed, "eng");
            read_from(&fallback, "deu");
            assert!(
                cacheability::can_publish_outer_result(),
                "a read from the keyed directory, or of languages the key did not bind, still publishes"
            );
        })
        .await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn a_read_from_the_directory_another_selection_keyed_the_same_languages_to_cannot_publish() {
        use crate::core::extractor::{cache_context::key_for_tests, cacheability};

        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        for root in [&first, &second] {
            std::fs::write(root.path().join("eng.traineddata"), b"one english model").unwrap();
        }
        let read = |from: &tempfile::TempDir, selected: &tempfile::TempDir| {
            ModelContext::for_config(
                from.path().to_str().unwrap().to_owned(),
                3,
                vec!["eng".to_owned()],
                ReadSelection::naming(selected.path()),
            )
            .unwrap();
        };

        cacheability::scope(async {
            assert!(key_for_tests(first.path(), &["eng"]));
            assert!(key_for_tests(second.path(), &["eng"]));
            // ~keep The first selection's directory stopped serving its packs, so its read fell
            // back to the directory the second selection keyed.
            read(&second, &first);
            assert!(
                !cacheability::can_publish_outer_result(),
                "text the first selection read from the second's directory must not be published under its key"
            );
        })
        .await;

        cacheability::scope(async {
            read(&second, &first);
            assert!(key_for_tests(second.path(), &["eng"]));
            assert!(key_for_tests(first.path(), &["eng"]));
            assert!(
                !cacheability::can_publish_outer_result(),
                "the order of the keys and the read does not matter"
            );
        })
        .await;

        cacheability::scope(async {
            assert!(key_for_tests(first.path(), &["eng"]));
            assert!(key_for_tests(second.path(), &["eng"]));
            read(&first, &first);
            read(&second, &second);
            assert!(
                cacheability::can_publish_outer_result(),
                "each selection read from the directory it keyed, so the text still publishes"
            );
        })
        .await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn a_wildcard_read_from_another_directory_than_the_key_recorded_cannot_publish() {
        use crate::core::extractor::{cache_context::key_for_tests, cacheability};

        let keyed = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        for root in [&keyed, &fallback] {
            std::fs::write(root.path().join("eng.traineddata"), b"one english model").unwrap();
            std::fs::write(root.path().join("deu.traineddata"), b"one german model").unwrap();
        }
        let expanded = |from: &tempfile::TempDir| {
            ModelContext::for_config(
                from.path().to_str().unwrap().to_owned(),
                3,
                vec!["deu".to_owned(), "eng".to_owned()],
                ReadSelection::naming(keyed.path()).expanded_from_wildcard(),
            )
            .unwrap();
        };

        for wildcard in ["all", "*"] {
            cacheability::scope(async {
                assert!(key_for_tests(keyed.path(), &[wildcard]));
                expanded(&fallback);
                // ~keep The key's directory serves again by the time the publish check recomputes it.
                assert!(key_for_tests(keyed.path(), &[wildcard]));
                assert!(
                    !cacheability::can_publish_outer_result(),
                    "text a `{wildcard}` request read from the fallback directory must not be published under the key of the first"
                );
            })
            .await;
        }

        cacheability::scope(async {
            expanded(&fallback);
            assert!(key_for_tests(keyed.path(), &["all"]));
            assert!(
                !cacheability::can_publish_outer_result(),
                "the order of the key and the read does not matter"
            );
        })
        .await;

        cacheability::scope(async {
            assert!(key_for_tests(keyed.path(), &["all"]));
            expanded(&keyed);
            assert!(
                cacheability::can_publish_outer_result(),
                "a wildcard read from the keyed directory still publishes"
            );
        })
        .await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn a_wildcard_read_and_a_named_selection_of_its_expanded_list_both_publish() {
        use crate::core::extractor::{cache_context::key_for_tests, cacheability};

        let wildcard = tempfile::tempdir().unwrap();
        let named = tempfile::tempdir().unwrap();
        for root in [&wildcard, &named] {
            std::fs::write(root.path().join("eng.traineddata"), b"one english model").unwrap();
            std::fs::write(root.path().join("deu.traineddata"), b"one german model").unwrap();
        }
        let languages = || vec!["deu".to_owned(), "eng".to_owned()];

        cacheability::scope(async {
            assert!(key_for_tests(wildcard.path(), &["all"]));
            assert!(key_for_tests(named.path(), &["deu", "eng"]));
            ModelContext::for_config(
                wildcard.path().to_str().unwrap().to_owned(),
                3,
                languages(),
                ReadSelection::naming(wildcard.path()).expanded_from_wildcard(),
            )
            .unwrap();
            ModelContext::for_config(
                named.path().to_str().unwrap().to_owned(),
                3,
                languages(),
                ReadSelection::naming(named.path()),
            )
            .unwrap();
            assert!(
                cacheability::can_publish_outer_result(),
                "each read came from the directory its own selection keyed"
            );
        })
        .await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn a_wildcard_pack_swapped_after_the_key_and_restored_before_ocr_cannot_publish() {
        use crate::core::extractor::{cache_context::key_for_tests, cacheability};

        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("eng.traineddata"), b"one english model").unwrap();
        let german = root.path().join("deu.traineddata");
        std::fs::write(&german, b"german model A").unwrap();
        // ~keep Packs the engine never expands the wildcard to.
        for name in ["osd", "equ", "notalanguage"] {
            std::fs::write(root.path().join(format!("{name}.traineddata")), b"not expanded").unwrap();
        }
        let expanded = || {
            ModelContext::for_config(
                root.path().to_str().unwrap().to_owned(),
                3,
                vec!["deu".to_owned(), "eng".to_owned()],
                ReadSelection::naming(root.path()).expanded_from_wildcard(),
            )
            .unwrap();
        };

        cacheability::scope(async {
            assert!(key_for_tests(root.path(), &["all"]));
            // ~keep A different length: two writes in one clock tick can share a modification time.
            std::fs::write(&german, b"german model B, read meanwhile").unwrap();
            expanded();
            std::fs::write(&german, b"german model A").unwrap();
            assert!(key_for_tests(root.path(), &["all"]));
            assert!(
                !cacheability::can_publish_outer_result(),
                "text read from german model B must not be published under the key of model A"
            );
        })
        .await;

        cacheability::scope(async {
            assert!(key_for_tests(root.path(), &["all"]));
            expanded();
            assert!(
                cacheability::can_publish_outer_result(),
                "unchanged packs still publish"
            );
        })
        .await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn osd_model_swapped_after_the_key_and_restored_before_ocr_cannot_publish() {
        use crate::core::extractor::cacheability;

        let root = tempfile::tempdir().unwrap();
        let directory = root.path().to_str().unwrap().to_owned();
        let osd = root.path().join("osd.traineddata");
        std::fs::write(&osd, b"orientation model A").unwrap();

        cacheability::scope(async {
            cacheability::osd_identity(root.path()).unwrap();
            assert!(cacheability::can_publish_outer_result());
            // ~keep A different length: two writes in one clock tick can share a modification time.
            std::fs::write(&osd, b"orientation model B, read meanwhile").unwrap();
            ModelContext::for_path(directory.clone(), 1).unwrap();
            std::fs::write(&osd, b"orientation model A").unwrap();
            cacheability::osd_identity(root.path()).unwrap();
            assert!(
                !cacheability::can_publish_outer_result(),
                "text read with model B must not be published under the key of model A"
            );
        })
        .await;

        cacheability::scope(async {
            cacheability::osd_identity(root.path()).unwrap();
            ModelContext::for_path(directory.clone(), 1).unwrap();
            assert!(
                cacheability::can_publish_outer_result(),
                "an unchanged model still publishes"
            );
        })
        .await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn han_retry_model_rollback_between_key_and_ocr_cannot_publish() {
        use crate::core::extractor::cacheability;
        use script_retry::HanRetryModels;

        let (root, directory) = han_retry_fixture();
        let directories = [SearchDir::as_given(directory.clone())];
        let han = root.path().join("chi_sim.traineddata");
        let config = TesseractConfig {
            psm: 3,
            ..Default::default()
        };

        cacheability::scope(async {
            let before = RetryModels::observe_horizontal(&directories, "eng");
            assert!(matches!(before, HanRetryModels::Identified(_)));
            assert!(cacheability::can_publish_outer_result());
            std::fs::write(&han, b"chi_sim fixture, replaced").unwrap();
            // ~keep Outside an OCR request scope, so only the observation can notice the rollback.
            select_han_retry(&directory, &config);
            std::fs::write(&han, b"chi_sim fixture").unwrap();

            assert_eq!(RetryModels::observe_horizontal(&directories, "eng"), before);
            assert!(!cacheability::can_publish_outer_result());
        })
        .await;

        cacheability::scope(async {
            RetryModels::observe_horizontal(&directories, "eng");
            select_han_retry(&directory, &config);
            assert!(
                cacheability::can_publish_outer_result(),
                "unchanged models still publish"
            );
        })
        .await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn assert_han_snapshot_failure_keeps_khmer(fail_at_selection: bool) {
        use crate::core::extractor::cacheability;

        cacheability::scope(async {
            let root = tempfile::tempdir().unwrap();
            let directory = root.path().to_str().unwrap().to_owned();
            let han = root.path().join("chi_sim.traineddata");
            for name in ["eng", "osd", "khm"] {
                std::fs::write(root.path().join(format!("{name}.traineddata")), name).unwrap();
            }
            std::fs::write(&han, b"Han revision one").unwrap();
            if fail_at_selection {
                make_unreadable(&han);
            }
            let config = TesseractConfig {
                psm: 3,
                ..Default::default()
            };
            let mut context = ModelContext::for_path(directory.clone(), config.psm).unwrap();
            context.select_retry(&config, vec![SearchDir::as_given(directory)], 75.0, true);
            if !fail_at_selection {
                assert!(context.if_result_current(&config, || ()).is_some());
                std::fs::write(&han, b"Han revision two").unwrap();
            }
            let models = context
                .retry_models(&config, 30.0, || true)
                .expect("Khmer must remain selectable");
            assert!(models.han.is_none());
            assert!(models.khmer.is_some());
            assert!(context.khmer_retry_is_current(&config));
            assert!(context.if_result_current(&config, || ()).is_none());
            assert!(!cacheability::can_publish_outer_result());
        })
        .await;
    }

    #[test]
    fn retry_cache_misses_when_a_complete_set_appears_moves_or_changes() {
        let root = tempfile::tempdir().unwrap();
        let primary = root.path().join("primary");
        let fallback = root.path().join("fallback");
        for dir in [&primary, &fallback] {
            std::fs::create_dir(dir).unwrap();
        }
        let write = |dir: &std::path::Path, lang: &str, bytes: &[u8]| {
            std::fs::write(dir.join(format!("{lang}.traineddata")), bytes).unwrap();
        };
        write(&primary, "eng", b"eng");
        write(&fallback, "osd", b"osd");
        let directories = vec![
            SearchDir::as_given(primary.to_str().unwrap()),
            SearchDir::as_given(fallback.to_str().unwrap()),
        ];
        let config = TesseractConfig {
            psm: 3,
            ..Default::default()
        };
        let snapshot = |threshold| {
            let mut context = ModelContext::for_path(directories[0].path.clone(), config.psm).unwrap();
            context.select_retry(&config, directories.clone(), threshold, false);
            context
        };
        let cache = crate::ocr::cache::OcrCache::new(Some(root.path().join("results"))).unwrap();
        let result = crate::types::OcrExtractionResult {
            content: "cached OCR output".into(),
            mime_type: "text/plain".into(),
            metadata: Default::default(),
            tables: vec![],
            ocr_elements: None,
            internal_document: None,
            raw_ocr_source_frame: None,
            retained_hocr_read: None,
            read_receipt: None,
        };
        let lookup = |context: &ModelContext| {
            cache
                .get_cached_result("page", "tesseract", &context.result_key(&config), None)
                .unwrap()
        };
        let seed = |context: &ModelContext| {
            cache
                .set_cached_result("page", "tesseract", &context.result_key(&config), None, &result)
                .unwrap();
            assert_eq!(lookup(context).unwrap().content, result.content);
        };

        let missing = snapshot(75.0);
        assert!(missing.retry_models(&config, 30.0, || true).is_none());
        seed(&missing);
        write(&fallback, "chi_sim", b"han1");
        assert!(missing.if_result_current(&config, || ()).is_none());
        let complete = snapshot(75.0);
        assert!(lookup(&complete).is_none());
        assert!(complete.retry_models(&config, 30.0, || true).is_some());
        assert!(complete.retry_models(&config, 75.0, || true).is_none());
        seed(&complete);
        assert!(lookup(&snapshot(80.0)).is_none());

        write(&primary, "eng", b"ENG");
        let replaced_primary = snapshot(75.0);
        assert!(replaced_primary.retry_models(&config, 30.0, || true).is_some());
        assert!(lookup(&replaced_primary).is_none());
        assert!(complete.if_result_current(&config, || ()).is_none());
        seed(&replaced_primary);

        write(&primary, "chi_sim", b"han1");
        let moved = snapshot(75.0);
        assert!(lookup(&moved).is_none());
        seed(&moved);
        write(&primary, "chi_sim", b"han2");
        assert!(moved.if_result_current(&config, || ()).is_none());
        let replaced_han = snapshot(75.0);
        assert!(lookup(&replaced_han).is_none());
        seed(&replaced_han);
        write(&fallback, "osd", b"OSD");
        assert!(lookup(&snapshot(75.0)).is_none());
    }

    #[test]
    fn changed_osd_bytes_invalidate_an_existing_serialized_ocr_result() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        std::fs::create_dir(&models).unwrap();
        let osd = models.join("osd.traineddata");
        std::fs::write(&osd, b"revision one").unwrap();
        let config = TesseractConfig {
            psm: 1,
            ..Default::default()
        };
        let before = ModelContext::for_path(models.to_str().unwrap().into(), config.psm).unwrap();
        let cache = crate::ocr::cache::OcrCache::new(Some(root.path().join("results"))).unwrap();
        let result = crate::types::OcrExtractionResult {
            content: "old model result".into(),
            mime_type: "text/plain".into(),
            metadata: Default::default(),
            tables: vec![],
            ocr_elements: None,
            internal_document: None,
            raw_ocr_source_frame: None,
            retained_hocr_read: None,
            read_receipt: None,
        };
        cache
            .set_cached_result("page", "tesseract", &before.result_key(&config), None, &result)
            .unwrap();
        assert_eq!(cache.get_stats().unwrap().total_files, 1);
        assert_eq!(
            cache
                .get_cached_result("page", "tesseract", &before.result_key(&config), None)
                .unwrap()
                .unwrap()
                .content,
            "old model result"
        );
        std::fs::write(&osd, b"revision two").unwrap();
        assert_eq!(std::fs::metadata(&osd).unwrap().len(), 12);
        let after = ModelContext::for_path(models.to_str().unwrap().into(), config.psm).unwrap();
        assert!(
            cache
                .get_cached_result("page", "tesseract", &after.result_key(&config), None)
                .unwrap()
                .is_none(),
            "same-path equal-length OSD mutation must not return the old artifact"
        );
    }
    #[test]
    fn changed_revision_does_not_publish_a_result_under_the_old_key_after_rollback() {
        let root = tempfile::tempdir().unwrap();
        let osd = root.path().join("osd.traineddata");
        std::fs::write(&osd, b"revision one").unwrap();
        let config = TesseractConfig {
            psm: 1,
            ..Default::default()
        };
        let before = ModelContext::for_path(root.path().to_str().unwrap().into(), 1).unwrap();
        let cache = crate::ocr::cache::OcrCache::new(Some(root.path().join("results"))).unwrap();
        let result = crate::types::OcrExtractionResult {
            content: "seeded model B result".into(),
            mime_type: "text/plain".into(),
            metadata: Default::default(),
            tables: vec![],
            ocr_elements: None,
            internal_document: None,
            raw_ocr_source_frame: None,
            retained_hocr_read: None,
            read_receipt: None,
        };
        std::fs::write(&osd, b"revision two").unwrap();
        let published = before
            .if_current(|| cache.set_cached_result("page", "tesseract", &before.result_key(&config), None, &result));
        std::fs::write(&osd, b"revision one").unwrap();
        assert!(published.is_none(), "changed OSD must skip the inner artifact write");
        let cached = || {
            cache
                .get_cached_result("page", "tesseract", &before.result_key(&config), None)
                .unwrap()
        };
        assert!(
            cached().is_none(),
            "rollback must not find the model B artifact under A"
        );
        assert!(before.if_current(|| cache.set_cached_result(
            "page", "tesseract", &before.result_key(&config), None, &result,
        )).is_none(), "rollback must not publish an output from an invalidated operation");
        let fresh = ModelContext::for_path(root.path().to_str().unwrap().into(), 1).unwrap();
        fresh
            .if_current(|| cache.set_cached_result("page", "tesseract", &fresh.result_key(&config), None, &result))
            .unwrap()
            .unwrap();
        assert_eq!(cached().unwrap().content, "seeded model B result");
    }

    #[tokio::test]
    async fn observed_osd_rollback_invalidates_the_request() {
        use crate::core::extractor::cacheability;

        let root = tempfile::tempdir().unwrap();
        let osd = root.path().join("osd.traineddata");
        std::fs::write(&osd, b"revision one").unwrap();
        let snapshot = || ModelContext::for_path(root.path().to_str().unwrap().into(), 1).unwrap();

        cacheability::scope(async {
            cacheability::with_ocr_cancellation(None, async {
                let before = snapshot();
                assert_eq!(before.if_current(|| 7), Some(7));
                std::fs::write(&osd, b"revision two").unwrap();
                let changed = before.if_current(|| ());
                std::fs::write(&osd, b"revision one").unwrap();

                assert!(changed.is_none());
                assert!(!cacheability::can_publish_outer_result());
                assert!(snapshot().if_current(|| ()).is_none());
            })
            .await;
        })
        .await;

        assert_eq!(snapshot().if_current(|| 7), Some(7));
    }

    #[tokio::test]
    async fn a_pack_replaced_and_restored_before_publication_invalidates_the_request() {
        use crate::core::extractor::cacheability;

        let root = tempfile::tempdir().unwrap();
        let pack = root.path().join("eng.traineddata");
        std::fs::write(&pack, b"first model").unwrap();

        cacheability::scope(async {
            let before = ModelContext::for_config(
                root.path().to_str().unwrap().into(),
                3,
                vec!["eng".into()],
                ReadSelection::naming(root.path()),
            )
            .unwrap();
            assert!(cacheability::can_publish_outer_result());
            // ~keep Different lengths: two writes within one clock tick can share a modification time.
            std::fs::write(&pack, b"a replaced model").unwrap();
            assert!(before.if_current(|| ()).is_none());
            std::fs::write(&pack, b"first model").unwrap();

            assert!(!cacheability::can_publish_outer_result());
        })
        .await;
    }

    #[test]
    fn a_pack_replaced_after_resolution_is_neither_cached_nor_pooled() {
        let root = tempfile::tempdir().unwrap();
        let pack = root.path().join("eng.traineddata");
        std::fs::write(&pack, b"first model").unwrap();
        let resolve = || {
            ModelContext::for_config(
                root.path().to_str().unwrap().into(),
                3,
                vec!["eng".into()],
                ReadSelection::naming(root.path()),
            )
            .unwrap()
        };

        let before = resolve();
        assert_eq!(before.if_current(|| 7), Some(7));
        // ~keep A different length: two writes within one clock tick can share a modification time.
        std::fs::write(&pack, b"a replaced model").unwrap();
        assert!(
            before
                .if_current(|| panic!("text or an engine of the old pack must not be kept"))
                .is_none()
        );
        let after = resolve();
        assert_ne!(after.identity(), before.identity());
        assert_eq!(after.if_current(|| 7), Some(7));
    }

    #[cfg(unix)]
    #[test]
    fn revision_read_error_skips_reuse_but_non_osd_modes_do_not_read() {
        let root = tempfile::tempdir().unwrap();
        let osd = root.path().join("osd.traineddata");
        std::fs::write(&osd, b"revision one").unwrap();
        let before = ModelContext::for_path(root.path().to_str().unwrap().into(), 1).unwrap();
        let plain = ModelContext::for_path(root.path().to_str().unwrap().into(), 6).unwrap();
        std::fs::remove_file(&osd).unwrap();
        std::os::unix::fs::symlink(&osd, &osd).unwrap();
        assert!(
            before
                .if_current(|| panic!("uncertain revision must not publish or reuse"))
                .is_none()
        );
        assert_eq!(plain.if_current(|| 7), Some(7));
    }
}

#[cfg(all(
    test,
    feature = "pdf",
    feature = "ocr-pipeline",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
#[path = "model_context/outer_cache_tests.rs"]
mod outer_cache_tests;
