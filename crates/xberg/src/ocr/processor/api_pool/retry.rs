use std::sync::Arc;

use super::super::script_retry::{ModelSet, RetryModelFiles};
use super::{ResourceLease, ResourcePool, lease_failure_message, new_engine};
use crate::ocr::error::OcrError;
use crate::ocr::processor::config::set_tesseract_variables;
use xberg_tesseract::TesseractAPI;

#[derive(Clone, Copy)]
pub(in crate::ocr::processor) enum RetryStage {
    Osd,
    Han,
    Khmer,
    Quantity,
    /// The segmentation retry, whose engine variables differ from those of the quantity re-read, so
    /// one shared pool of capacity one would rebuild the engine on every switch.
    #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
    Segmentation,
}

/// The engine variables are part of the key because a reset does not restore them: an engine only
/// serves reads that ask for the variables it was built with. ~keep
type RetryKey = (ModelSet, u8, Vec<(&'static str, String)>);

type RetryResources = Arc<ResourcePool<RetryKey, RetryEngine>>;

struct RetryEngine {
    api: TesseractAPI,
    // Tesseract can load implicit OSD after initialization. Keep the private files for the engine lifetime. ~keep
    _files: RetryModelFiles,
}

/// A retry holds its primary lease. Separate pools let it proceed when all primary slots are
/// occupied and let each stage retain its engine even when the configured capacity is one. ~keep
pub(in crate::ocr::processor) struct RetryApiPools {
    osd: RetryResources,
    han: RetryResources,
    khmer: RetryResources,
    quantity: RetryResources,
    #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
    segmentation: RetryResources,
}

impl RetryApiPools {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            osd: ResourcePool::new(capacity),
            han: ResourcePool::new(capacity),
            khmer: ResourcePool::new(capacity),
            quantity: ResourcePool::new(capacity),
            #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
            segmentation: ResourcePool::new(capacity),
        }
    }

    pub(in crate::ocr::processor) fn with_engine<T>(
        &self,
        stage: RetryStage,
        models: &ModelSet,
        oem: u8,
        variables: Vec<(&'static str, String)>,
        run: impl FnOnce(&TesseractAPI) -> Result<T, OcrError>,
    ) -> Result<T, OcrError> {
        self.with_initializer(stage, models, oem, variables, new_engine, run)
    }

    fn with_initializer<T>(
        &self,
        stage: RetryStage,
        models: &ModelSet,
        oem: u8,
        variables: Vec<(&'static str, String)>,
        initialize: impl FnOnce(&str, &str, u8) -> Result<TesseractAPI, OcrError>,
        run: impl FnOnce(&TesseractAPI) -> Result<T, OcrError>,
    ) -> Result<T, OcrError> {
        let resources = match stage {
            RetryStage::Osd => &self.osd,
            RetryStage::Han => &self.han,
            RetryStage::Khmer => &self.khmer,
            RetryStage::Quantity => &self.quantity,
            #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
            RetryStage::Segmentation => &self.segmentation,
        };
        let key = (models.clone(), oem, variables.clone());
        let mut lease = RetryLease(resources.checkout_until(key, super::wait_stopped, || {
            let files = RetryModelFiles::capture(models)?;
            let api = initialize(files.directory()?, &models.languages, oem)?;
            set_tesseract_variables(&api, &variables)?;
            Ok::<_, OcrError>(RetryEngine { api, _files: files })
        })?);
        lease
            .0
            .api
            .mark_in_use()
            .map_err(|error| OcrError::ProcessingFailed(lease_failure_message(&error).into()))?;
        let result = run(&lease.0.api);
        // OSD also reports failure for ordinary images with too few usable characters. ~keep
        if result.is_err() && !matches!(stage, RetryStage::Osd) {
            return result;
        }
        if crate::core::extractor::cacheability::ocr_stop_requested() {
            return result;
        }
        models.validate()?;
        lease.0.release_with(|engine| reset(&engine.api));
        result
    }
}

struct RetryLease(ResourceLease<RetryKey, RetryEngine>);

impl Drop for RetryLease {
    fn drop(&mut self) {
        self.0.release_with(|_| false);
    }
}

fn reset(api: &TesseractAPI) -> bool {
    if let Err(error) = api.clear().and_then(|()| api.clear_adaptive_classifier()) {
        tracing::warn!(%error, "Failed to reset pooled Tesseract retry engine; discarding handle");
        return false;
    }
    // SAFETY: the stage has finished using the handle. The pool marks it in use before reuse.
    #[allow(unsafe_code)]
    unsafe {
        api.mark_idle();
    }
    true
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
mod tests {
    use super::*;
    use crate::ocr::processor::api_pool::{TesseractApiPool, tests::bundled_tessdata};
    use crate::ocr::processor::model_context::ModelContext;
    use std::sync::mpsc;
    use std::time::Duration;

    const WHITELIST: &str = "tessedit_char_whitelist";

    #[test]
    fn script_retry_reuses_each_stage_engine_while_the_primary_pool_is_full() {
        let (finished, verified) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let directory = bundled_tessdata();
            let path = directory.path().to_str().unwrap().to_owned();
            let models = ModelContext::for_path(path.clone(), 6).unwrap();
            let retry_models = ModelSet::snapshot(path, &["eng".into()], false).unwrap();
            let pool = TesseractApiPool::with_capacity(1);
            let primary = pool.checkout(&models, "eng", 3).unwrap();
            let whitelisted = || vec![(WHITELIST, "A".to_owned())];
            for stage in [
                RetryStage::Osd,
                RetryStage::Han,
                RetryStage::Khmer,
                RetryStage::Quantity,
                #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
                RetryStage::Segmentation,
            ] {
                for (variables, expected) in [(whitelisted(), "A"), (Vec::new(), ""), (whitelisted(), "A")] {
                    pool.retry()
                        .with_engine(stage, &retry_models, 3, variables, |api| {
                            assert_eq!(api.get_string_variable(WHITELIST).unwrap(), expected);
                            Ok(())
                        })
                        .unwrap();
                }
                pool.retry()
                    .with_initializer(
                        stage,
                        &retry_models,
                        3,
                        whitelisted(),
                        |_, _, _| panic!("an engine with the same variables should be reused"),
                        |api| {
                            assert_eq!(api.get_string_variable(WHITELIST).unwrap(), "A");
                            Ok(())
                        },
                    )
                    .unwrap();
            }
            assert_eq!(primary.get_string_variable(WHITELIST).unwrap(), "");
            finished.send(()).unwrap();
        });
        verified
            .recv_timeout(Duration::from_secs(10))
            .expect("all retry engines should be reused while the primary lease is held");
        worker.join().unwrap();
    }

    #[test]
    fn source_model_rollback_during_native_initialization_cannot_change_the_loaded_bytes() {
        let source = bundled_tessdata();
        let path = source.path().to_str().unwrap().to_owned();
        let model_file = source.path().join("eng.traineddata");
        let original = std::fs::read(&model_file).unwrap();
        let osd_file = source.path().join("osd.traineddata");
        std::fs::write(&osd_file, b"OSD revision A").unwrap();
        let models = ModelSet::snapshot(path.clone(), &["eng".into()], true).unwrap();
        let pools = RetryApiPools::new(1);
        pools
            .with_initializer(
                RetryStage::Han,
                &models,
                3,
                Vec::new(),
                |directory, language, oem| {
                    std::fs::write(&model_file, b"revision B").unwrap();
                    std::fs::write(&osd_file, b"OSD revision B").unwrap();
                    let loaded = new_engine(directory, language, oem);
                    std::fs::write(&model_file, &original).unwrap();
                    std::fs::write(&osd_file, b"OSD revision A").unwrap();
                    assert_ne!(directory, path);
                    assert_eq!(
                        std::fs::read(std::path::Path::new(directory).join("eng.traineddata")).unwrap(),
                        original
                    );
                    assert_eq!(
                        std::fs::read(std::path::Path::new(directory).join("osd.traineddata")).unwrap(),
                        b"OSD revision A"
                    );
                    loaded
                },
                |api| {
                    api.set_variable(WHITELIST, "A").unwrap();
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(pools.han.counts(), (0, 1));
        pools
            .with_initializer(
                RetryStage::Han,
                &models,
                3,
                Vec::new(),
                |_, _, _| panic!("verified A should be reused"),
                |api| {
                    assert_eq!(api.get_string_variable(WHITELIST).unwrap(), "A");
                    Ok(())
                },
            )
            .unwrap();
    }

    #[test]
    fn different_captured_bytes_never_reach_native_initialization() {
        let source = bundled_tessdata();
        let path = source.path().to_str().unwrap().to_owned();
        let models = ModelSet::snapshot(path, &["eng".into()], false).unwrap();
        std::fs::write(source.path().join("eng.traineddata"), b"revision B").unwrap();
        let pools = RetryApiPools::new(1);
        let result: Result<(), OcrError> = pools.with_initializer(
            RetryStage::Han,
            &models,
            3,
            Vec::new(),
            |_, _, _| panic!("mismatched bytes reached the initializer"),
            |_| panic!("mismatched bytes reached recognition"),
        );
        assert!(matches!(result, Err(OcrError::ProcessingFailed(message)) if message.contains("models changed")));
        assert_eq!(pools.han.counts(), (0, 0));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "requires the verified OSD pack and Chinese fixture"]
    fn warm_retry_loads_deferred_osd_from_its_private_models() {
        const CASE: &str = "XBERG_RETRY_OSD_TEST_CASE";
        const TEST: &str = concat!(
            module_path!(),
            "::warm_retry_loads_deferred_osd_from_its_private_models"
        );
        if let Some(case) = std::env::var_os(CASE) {
            deferred_osd_child(case == "warm");
            return;
        }
        for (case, expected) in [("missing", false), ("warm", true)] {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST.split_once("::").unwrap().1, "--ignored", "--nocapture"])
                .env(CASE, case)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&child.stderr);
            let stdout = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && stdout.contains("1 passed"),
                "{case}: {stdout}\n{stderr}"
            );
            assert_eq!(stderr.contains("OSD: Weak margin"), expected, "{case}: {stderr}");
            assert_eq!(
                stderr.contains("osd language failed to load"),
                !expected,
                "{case}: {stderr}"
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn deferred_osd_child(warm: bool) {
        use xberg_tesseract::{Pix, TessPageSegMode};

        let osd_model = std::env::var_os("XBERG_OSD_TEST_MODEL")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::PathBuf::from(
                    std::env::var_os("XBERG_OSD_TESSDATA").expect("set XBERG_OSD_TEST_MODEL or XBERG_OSD_TESSDATA"),
                )
                .join("osd.traineddata")
            });
        let fixture = std::env::var_os("XBERG_OSD_FIXTURE").expect("set XBERG_OSD_FIXTURE");
        let image = image::open(fixture)
            .expect("decode the verified Chinese fixture")
            .into_rgb8();
        let pixels = Pix::from_raw_rgb(image.as_raw(), image.width(), image.height()).unwrap();
        let source = tempfile::tempdir().unwrap();
        let path = source.path().to_str().unwrap().to_owned();
        let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English model");
        std::fs::write(source.path().join("eng.traineddata"), english).unwrap();
        let recognize = |api: &TesseractAPI, mode| {
            api.set_page_seg_mode(mode).unwrap();
            api.set_image_2(&pixels).unwrap();
            api.set_source_resolution(300).unwrap();
            // Force the native OSD branch to emit its diagnostic regardless of fixture confidence. ~keep
            api.set_min_orientation_margin(f64::from(i32::MAX)).unwrap();
            api.recognize().unwrap();
        };
        if !warm {
            recognize(&new_engine(&path, "eng", 3).unwrap(), TessPageSegMode::PSM_AUTO_OSD);
            return;
        }
        let osd_file = source.path().join("osd.traineddata");
        std::fs::copy(osd_model, &osd_file).unwrap();
        let models = ModelSet::snapshot(path, &["eng".into()], true).unwrap();
        let pools = RetryApiPools::new(1);
        pools
            .with_engine(RetryStage::Han, &models, 3, Vec::new(), |api| {
                recognize(api, TessPageSegMode::PSM_AUTO);
                Ok(())
            })
            .unwrap();
        let parked_model = source.path().join("parked-osd");
        pools
            .with_initializer(
                RetryStage::Han,
                &models,
                3,
                Vec::new(),
                |_, _, _| panic!("the deferred OSD read must use the warm engine"),
                |api| {
                    std::fs::rename(&osd_file, &parked_model).unwrap();
                    recognize(api, TessPageSegMode::PSM_AUTO_OSD);
                    std::fs::rename(&parked_model, &osd_file).unwrap();
                    Ok(())
                },
            )
            .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_same_length_model_change_with_restored_mtime_discards_the_handle() {
        let directory = bundled_tessdata();
        let path = directory.path().to_str().unwrap().to_owned();
        let model_file = directory.path().join("eng.traineddata");
        let modified = model_file.metadata().unwrap().modified().unwrap();
        let models = ModelSet::snapshot(path, &["eng".into()], false).unwrap();
        let pools = RetryApiPools::new(1);
        let result = pools.with_engine(RetryStage::Han, &models, 3, Vec::new(), |_| {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new().write(true).open(&model_file).unwrap();
            file.write_all(b"XXXX").unwrap();
            file.set_modified(modified).unwrap();
            Ok(())
        });
        assert!(matches!(result, Err(OcrError::ProcessingFailed(message)) if message.contains("models changed")));
        assert_eq!(pools.han.counts(), (0, 0));
    }

    #[test]
    fn a_model_change_during_retry_discards_the_handle_even_after_rollback() {
        let directory = bundled_tessdata();
        let path = directory.path().to_str().unwrap().to_owned();
        let model_file = directory.path().join("eng.traineddata");
        let models = ModelSet::snapshot(path, &["eng".into()], false).unwrap();
        let pools = RetryApiPools::new(1);
        let result = pools.with_engine(RetryStage::Han, &models, 3, Vec::new(), |api| {
            api.set_variable(WHITELIST, "A").unwrap();
            std::fs::write(&model_file, b"replacement").unwrap();
            Ok(())
        });
        assert!(matches!(result, Err(OcrError::ProcessingFailed(message)) if message.contains("models changed")));
        assert_eq!(pools.han.counts(), (0, 0));
        std::fs::write(&model_file, xberg_tesseract::bundled_eng_traineddata().unwrap()).unwrap();
        let whitelist = pools
            .with_engine(RetryStage::Han, &models, 3, Vec::new(), |api| {
                Ok(api.get_string_variable(WHITELIST).unwrap())
            })
            .unwrap();
        assert_eq!(whitelist, "");
        assert_eq!(pools.han.counts(), (0, 1));
    }

    #[test]
    fn a_failed_engine_construction_does_not_leave_a_model_directory() {
        use crate::ocr::processor::script_retry::live_directory;

        let source = bundled_tessdata();
        let mut unique = xberg_tesseract::bundled_eng_traineddata().unwrap().to_vec();
        unique.extend_from_slice(b"unique revision");
        std::fs::write(source.path().join("eng.traineddata"), unique).unwrap();
        let path = source.path().to_str().unwrap().to_owned();
        let models = ModelSet::snapshot(path, &["eng".into()], true).unwrap();
        let pools = RetryApiPools::new(1);

        let result: Result<(), OcrError> = pools.with_initializer(
            RetryStage::Han,
            &models,
            3,
            Vec::new(),
            |_, _, _| Err(OcrError::TesseractInitializationFailed("injected failure".into())),
            |_| Ok(()),
        );

        assert!(result.is_err());
        let path = live_directory(&models).expect("capture should have created a directory");
        assert!(!path.exists(), "a failed engine construction left {}", path.display());
    }

    #[cfg(unix)]
    const TMPDIR_CHILD: &str = "XBERG_MODEL_TMPDIR_CHILD";
    #[cfg(unix)]
    const TMPDIR_TEST: &str =
        "ocr::processor::api_pool::retry::tests::a_pool_run_removes_its_model_directories_from_tmpdir";

    #[cfg(unix)]
    fn model_directories(root: &std::path::Path, source: &std::path::Path) -> usize {
        std::fs::read_dir(root)
            .expect("temporary root")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path() != source)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter(|entry| entry.path().join("eng.traineddata").is_file())
            .count()
    }

    #[cfg(unix)]
    fn tmpdir_child() {
        let root = std::env::temp_dir();
        let source = root.join("source-tessdata");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(
            source.join("eng.traineddata"),
            xberg_tesseract::bundled_eng_traineddata().unwrap(),
        )
        .unwrap();
        let path = source.to_str().unwrap().to_owned();
        let pool = TesseractApiPool::with_capacity(1);
        let models = ModelContext::for_path(path.clone(), 1).unwrap();
        let lease = pool.checkout(&models, "eng", 1).unwrap();
        let retry_models = ModelSet::snapshot(path, &["eng".into()], false).unwrap();
        pool.retry()
            .with_engine(RetryStage::Han, &retry_models, 1, Vec::new(), |_| Ok(()))
            .unwrap();
        drop(lease);

        assert_eq!(
            model_directories(&root, &source),
            2,
            "the primary and retry engines should each have one distinct model directory"
        );
        super::super::super::script_retry::remove_shared_model_directories();
        assert_eq!(model_directories(&root, &source), 0);

        drop(pool);
        std::fs::remove_dir_all(&source).unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .collect();
        assert!(
            leftovers.is_empty(),
            "the temporary root still holds {:?}",
            leftovers.iter().map(|entry| entry.path()).collect::<Vec<_>>()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_pool_run_removes_its_model_directories_from_tmpdir() {
        if std::env::var_os(TMPDIR_CHILD).is_some() {
            tmpdir_child();
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TMPDIR_TEST, "--nocapture", "--test-threads=1"])
            .env(TMPDIR_CHILD, "1")
            .env("TMPDIR", root.path())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "the child did not run its pool path: {stdout}\n{stderr}"
        );
        let leftovers: Vec<_> = std::fs::read_dir(root.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .collect();
        assert!(
            leftovers.is_empty(),
            "the child left {:?}",
            leftovers.iter().map(|entry| entry.path()).collect::<Vec<_>>()
        );
    }
}
