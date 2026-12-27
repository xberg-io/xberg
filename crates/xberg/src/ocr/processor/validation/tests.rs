use super::*;

#[test]
fn test_resolve_all_installed_languages_success() {
    let dir = tempfile::tempdir().unwrap();
    let tessdata = dir.path();

    std::fs::write(tessdata.join("eng.traineddata"), b"").unwrap();
    std::fs::write(tessdata.join("fra.traineddata"), b"").unwrap();
    std::fs::write(tessdata.join("deu.traineddata"), b"").unwrap();

    let result = resolve_all_installed_languages(tessdata).unwrap();
    assert_eq!(result, "deu+eng+fra");
}

#[test]
fn test_resolve_all_installed_languages_excludes_osd() {
    let dir = tempfile::tempdir().unwrap();
    let tessdata = dir.path();

    std::fs::write(tessdata.join("eng.traineddata"), b"").unwrap();
    std::fs::write(tessdata.join("osd.traineddata"), b"").unwrap();

    let result = resolve_all_installed_languages(tessdata).unwrap();
    assert_eq!(result, "eng");
}

#[test]
fn test_resolve_all_installed_languages_excludes_equ() {
    let dir = tempfile::tempdir().unwrap();
    let tessdata = dir.path();

    std::fs::write(tessdata.join("eng.traineddata"), b"").unwrap();
    std::fs::write(tessdata.join("equ.traineddata"), b"").unwrap();

    let result = resolve_all_installed_languages(tessdata).unwrap();
    assert_eq!(result, "eng");
}

#[test]
fn test_resolve_all_installed_languages_excludes_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let tessdata = dir.path();

    std::fs::write(tessdata.join("eng.traineddata"), b"").unwrap();
    std::fs::write(tessdata.join("notareal.traineddata"), b"").unwrap();

    let result = resolve_all_installed_languages(tessdata).unwrap();
    assert_eq!(result, "eng");
}

#[test]
fn test_resolve_all_installed_languages_empty_dir() {
    let dir = tempfile::tempdir().unwrap();
    let result = resolve_all_installed_languages(dir.path());
    assert!(result.is_err());
}

#[test]
fn test_resolve_all_installed_languages_empty_path() {
    let result = resolve_all_installed_languages(Path::new(""));
    assert!(result.is_err());
}

#[test]
fn test_directory_serves_returns_true_when_present() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("eng.traineddata"), b"x").unwrap();
    std::fs::write(dir.path().join("fra.traineddata"), b"x").unwrap();

    let langs = vec!["eng".to_string(), "fra".to_string()];
    assert!(directory_serves(dir.path().to_str().unwrap(), &langs, None, &PINNED));
}

#[test]
fn test_directory_serves_returns_false_when_one_missing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("eng.traineddata"), b"x").unwrap();

    let langs = vec!["eng".to_string(), "deu".to_string()];
    assert!(!directory_serves(dir.path().to_str().unwrap(), &langs, None, &PINNED));
}

#[test]
fn test_directory_serves_false_for_empty_path_or_langs() {
    assert!(!directory_serves("", &["eng".to_string()], None, &PINNED));
    let dir = tempfile::tempdir().unwrap();
    assert!(!directory_serves(dir.path().to_str().unwrap(), &[], None, &PINNED));
}

#[test]
fn test_directory_serves_false_for_missing_dir() {
    let langs = vec!["eng".to_string()];
    assert!(!directory_serves("/nonexistent/path/xyz", &langs, None, &PINNED));
}

#[test]
fn test_resolve_tessdata_path_prefers_override() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("eng.traineddata"), b"x").unwrap();

    let langs = vec!["eng".to_string()];
    for model in [TessdataModel::Fast, TessdataModel::Best] {
        let resolved = resolve_tessdata_path(&langs, Some(dir.path()), model).unwrap();
        assert_eq!(resolved, dir.path().to_str().unwrap(), "{model}");
    }
}

#[test]
fn test_resolve_tessdata_path_skips_override_missing_lang() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("eng.traineddata"), b"x").unwrap();

    let langs = vec!["deu".to_string()];
    let result = resolve_tessdata_path(&langs, Some(dir.path()), TessdataModel::default());
    if let Ok(path) = result {
        assert_ne!(path, dir.path().to_str().unwrap());
    }
}

#[test]
fn test_a_language_that_is_a_path_never_reaches_the_file_system() {
    let outside = tempfile::tempdir().unwrap();
    let directory = outside.path().join("tessdata");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(outside.path().join("secret.traineddata"), b"x").unwrap();
    std::fs::write(directory.join("eng.traineddata"), b"x").unwrap();
    let cache = tempfile::tempdir().unwrap();

    for language in ["../secret", "/etc/passwd", r"..\secret", "eng/../../secret", ""] {
        let error = resolve_tessdata_path_with(
            &[language.to_string()],
            Some(&directory),
            &cache_env(cache.path(), TessdataModel::Fast),
            &offline(&NO_SYSTEM, &PINNED),
        )
        .expect_err("a path is not a language");
        assert!(matches!(error, OcrError::InvalidLanguageCode(_)), "{language}: {error}");
    }
    assert!(!cache.path().join("tessdata").exists(), "nothing may be created");
    let outside_pack = ["../secret".to_string()];
    let explicit_env = TessdataEnv {
        tessdata_prefix: Some(directory.to_str().unwrap().to_owned()),
        ..cache_env(cache.path(), TessdataModel::Fast)
    };
    assert_eq!(existing_tessdata_dir_for(&outside_pack, None, &explicit_env), None);
    assert_eq!(
        first_directory_holding(&[SearchDir::as_given(directory.to_str().unwrap())], &outside_pack),
        None
    );
    assert!(matches!(
        validate_language_and_traineddata("eng+../secret", directory.to_str().unwrap()),
        Err(OcrError::InvalidLanguageCode(_))
    ));
}

fn given_env(model: TessdataModel, system_paths: bool) -> TessdataEnv {
    TessdataEnv {
        tessdata_prefix: Some("/given/prefix".to_string()),
        cache_dir: Some(PathBuf::from("/given/cache")),
        system_paths,
        model,
        model_store_roots: Vec::new(),
    }
}

fn given_cache(parts: &[&str]) -> String {
    parts
        .iter()
        .fold(PathBuf::from("/given/cache"), |path, part| path.join(part))
        .to_string_lossy()
        .into_owned()
}

#[test]
fn test_tessdata_search_dirs_uses_only_the_given_environment_values() {
    let dirs = tessdata_search_dirs(
        Some(Path::new("/given/override")),
        &given_env(TessdataModel::Fast, true),
    );

    let mut expected = vec![
        "/given/override".to_string(),
        "/given/prefix".to_string(),
        given_cache(&["tessdata"]),
        given_cache(&["tessdata", "fast"]),
    ];
    expected.extend(SYSTEM_TESSDATA_PATHS.iter().map(|path| (*path).to_string()));
    assert_eq!(dirs, expected);
}

const GIVEN_SYSTEM: SystemTessdataDirs<'static> = SystemTessdataDirs {
    fast: &["/given/system/fast"],
    best: &["/given/system/best"],
};

#[test]
fn test_best_search_dirs_hold_no_fast_only_directory() {
    let dirs = tessdata_search_dirs_with(
        Some(Path::new("/given/override")),
        &given_env(TessdataModel::Best, true),
        &GIVEN_SYSTEM,
    );

    assert_eq!(
        dirs,
        [
            "/given/override".to_string(),
            "/given/prefix".to_string(),
            given_cache(&["tessdata", "best"]),
            "/given/system/best".to_string(),
        ]
    );
    let without_system = tessdata_search_dirs_with(None, &given_env(TessdataModel::Best, false), &GIVEN_SYSTEM);
    assert!(!without_system.contains(&"/given/system/best".to_string()));
}

#[test]
fn test_fast_search_dirs_never_hold_the_built_in_best_directory() {
    let dirs = tessdata_search_dirs_with(None, &given_env(TessdataModel::Fast, true), &GIVEN_SYSTEM);

    assert!(dirs.contains(&"/given/system/fast".to_string()));
    assert!(!dirs.contains(&"/given/system/best".to_string()), "{dirs:?}");
    #[cfg(unix)]
    assert_eq!(SYSTEM_TESSDATA_DIRS.best, ["/usr/share/xberg/tessdata/best"]);
    #[cfg(not(unix))]
    assert!(
        SYSTEM_TESSDATA_DIRS.best.is_empty(),
        "the built-in best directory is Unix-only"
    );
    assert!(!SYSTEM_TESSDATA_DIRS.fast.contains(&"/usr/share/xberg/tessdata/best"));
}

#[test]
fn test_adoption_sources_per_model() {
    let base = Path::new("/given/cache");
    let sources =
        |model, system_paths| adoption_sources(&base.join("tessdata"), model, system_paths, &GIVEN_SYSTEM, &[]);

    assert_eq!(
        sources(TessdataModel::Best, true),
        [
            base.join("tessdata"),
            base.join("tessdata").join("fast"),
            PathBuf::from("/given/system/best"),
            PathBuf::from("/given/system/fast"),
        ]
    );
    assert_eq!(
        sources(TessdataModel::Fast, true),
        [
            base.join("tessdata"),
            base.join("tessdata").join("fast"),
            PathBuf::from("/given/system/fast"),
        ]
    );
    assert_eq!(
        sources(TessdataModel::Fast, false),
        [base.join("tessdata"), base.join("tessdata").join("fast")]
    );
    assert_eq!(
        adoption_sources_beside(&base.join("tessdata"), TessdataModel::Best)[..2],
        [base.join("tessdata"), base.join("tessdata").join("fast")],
        "cache warm adopts from the same directories as the resolver"
    );
}

#[test]
fn model_store_roots_are_searched_before_the_writable_cache_and_adopted_from() {
    let base = Path::new("/given/cache");
    let stores = [PathBuf::from("/store/a"), PathBuf::from("/store/b")];
    let env = TessdataEnv {
        tessdata_prefix: None,
        cache_dir: Some(base.to_path_buf()),
        system_paths: true,
        model: TessdataModel::Fast,
        model_store_roots: stores.to_vec(),
    };
    let dirs = tessdata_search_dirs_with(None, &env, &GIVEN_SYSTEM);
    assert_eq!(
        dirs[..4],
        [
            "/store/a/tessdata/fast".to_string(),
            "/store/b/tessdata/fast".to_string(),
            base.join("tessdata").to_string_lossy().into_owned(),
            base.join("tessdata").join("fast").to_string_lossy().into_owned(),
        ]
    );
    let sources = adoption_sources(
        &base.join("tessdata"),
        TessdataModel::Fast,
        true,
        &GIVEN_SYSTEM,
        &stores,
    );
    assert_eq!(
        sources[..4],
        [
            base.join("tessdata"),
            base.join("tessdata").join("fast"),
            PathBuf::from("/store/a/tessdata/fast"),
            PathBuf::from("/store/b/tessdata/fast"),
        ]
    );
    let best_sources = adoption_sources(
        &base.join("tessdata"),
        TessdataModel::Best,
        false,
        &GIVEN_SYSTEM,
        &stores,
    );
    assert_eq!(
        best_sources[..6],
        [
            base.join("tessdata"),
            base.join("tessdata").join("fast"),
            PathBuf::from("/store/a/tessdata/best"),
            PathBuf::from("/store/b/tessdata/best"),
            PathBuf::from("/store/a/tessdata/fast"),
            PathBuf::from("/store/b/tessdata/fast"),
        ],
        "a best request can adopt shared packs from a fast model store"
    );
}

#[test]
fn test_tessdata_env_reuses_the_model_store_path_splitting() {
    let joined = std::env::join_paths(["/store/a", "", "/store/b"]).unwrap();
    let joined = joined.to_str().unwrap().to_string();
    let env = TessdataEnv::from_lookup(|name| (name == "XBERG_MODEL_PATH").then(|| joined.clone()));

    assert_eq!(
        env.model_store_roots,
        vec![PathBuf::from("/store/a"), PathBuf::from("/store/b")]
    );
}

#[test]
fn a_wrong_fast_pack_in_the_model_store_is_skipped_for_a_verified_cache_pack() {
    let store = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let store_fast = model_store_tessdata_dir(store.path(), TessdataModel::Fast);
    let cache_fast = model_cache_dir(cache.path(), TessdataModel::Fast);
    std::fs::create_dir_all(&store_fast).unwrap();
    std::fs::create_dir_all(&cache_fast).unwrap();
    std::fs::write(store_fast.join("zzz.traineddata"), b"wrong fast").unwrap();
    std::fs::write(cache_fast.join("zzz.traineddata"), b"real fast").unwrap();
    let digest = sha256_hex(b"real fast");
    let fast = [("zzz", digest.as_str(), 9)];
    let pins = PinTables { fast: &fast, best: &[] };
    let mut env = cache_env(cache.path(), TessdataModel::Fast);
    env.model_store_roots = vec![store.path().to_path_buf()];
    let languages = ["zzz".to_string()];

    assert_eq!(
        verified_dir_model(&store_fast.to_string_lossy(), None, &env, &NO_SYSTEM),
        Some(TessdataModel::Fast),
        "a fast model store directory is held to the fast pins"
    );
    assert_eq!(
        resolve_tessdata_path_with(&languages, None, &env, &offline(&NO_SYSTEM, &pins)).unwrap(),
        cache_fast.to_str().unwrap(),
        "the resolver must skip a wrong fast pack in the read-only store"
    );
    assert_eq!(
        std::fs::read(store_fast.join("zzz.traineddata")).unwrap(),
        b"wrong fast",
        "the read-only model store is never modified"
    );

    std::fs::write(store_fast.join("zzz.traineddata"), b"real fast").unwrap();
    assert_eq!(
        resolve_tessdata_path_with(&languages, None, &env, &offline(&NO_SYSTEM, &pins)).unwrap(),
        store_fast.to_str().unwrap(),
        "a verified fast pack in the model store wins over the cache"
    );
}

#[test]
fn a_shared_best_pack_in_the_model_store_is_held_to_its_pin() {
    let store = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let best_dir = store.path().join("tessdata").join("best");
    std::fs::create_dir_all(&best_dir).unwrap();
    std::fs::write(best_dir.join("eng.traineddata"), b"fast-data-not-best").unwrap();
    let env = TessdataEnv {
        tessdata_prefix: None,
        cache_dir: Some(cache.path().to_path_buf()),
        system_paths: false,
        model: TessdataModel::Best,
        model_store_roots: vec![store.path().to_path_buf()],
    };

    assert_eq!(
        verified_dir_model(&best_dir.to_string_lossy(), None, &env, &NO_SYSTEM),
        Some(TessdataModel::Best),
        "a best directory in the model store is held to the pins like the built-in best dir"
    );
    assert_eq!(
        existing_tessdata_dir_for(&["eng".to_string()], None, &env),
        None,
        "a model store best directory must not serve non-best data"
    );
}

#[test]
fn test_each_model_has_its_own_cache_directory() {
    let base = Path::new("/given/cache");
    let fast = model_cache_dir(base, TessdataModel::Fast);
    let best = model_cache_dir(base, TessdataModel::Best);

    assert_eq!(fast, base.join("tessdata").join("fast"));
    assert_eq!(best, base.join("tessdata").join("best"));
    assert!(!best.starts_with(&fast) && !fast.starts_with(&best));
}

#[test]
fn test_best_request_never_resolves_to_a_fast_only_directory() {
    let cache = tempfile::tempdir().unwrap();
    let fast_system = tempfile::tempdir().unwrap();
    let best_system = tempfile::tempdir().unwrap();
    for directory in [
        cache.path().join("tessdata"),
        cache.path().join("tessdata").join("fast"),
        fast_system.path().to_path_buf(),
    ] {
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("eng.traineddata"), b"fast").unwrap();
    }
    let fast_dirs = [fast_system.path().to_str().unwrap()];
    let best_dirs = [best_system.path().to_str().unwrap()];
    let system = SystemTessdataDirs {
        fast: &fast_dirs,
        best: &best_dirs,
    };
    let env = |model| TessdataEnv {
        tessdata_prefix: None,
        cache_dir: Some(cache.path().to_path_buf()),
        system_paths: true,
        model,
        model_store_roots: Vec::new(),
    };
    let langs = vec!["eng".to_string()];
    let find = |model| {
        let directories: Vec<SearchDir> = tessdata_search_dirs_with(None, &env(model), &system)
            .into_iter()
            .map(SearchDir::as_given)
            .collect();
        first_directory_holding(&directories, &langs)
    };

    assert_eq!(
        find(TessdataModel::Fast).as_deref(),
        cache.path().join("tessdata").to_str(),
        "the flat cache comes first for fast"
    );
    assert_eq!(
        find(TessdataModel::Best),
        None,
        "a best request must not be served fast data"
    );

    std::fs::remove_dir_all(cache.path().join("tessdata")).unwrap();
    assert_eq!(find(TessdataModel::Fast).as_deref(), fast_system.path().to_str());
    assert_eq!(find(TessdataModel::Best), None, "system packages hold fast data");

    std::fs::write(best_system.path().join("eng.traineddata"), b"best").unwrap();
    assert_eq!(find(TessdataModel::Best).as_deref(), best_system.path().to_str());
    assert_eq!(
        find(TessdataModel::Fast).as_deref(),
        fast_system.path().to_str(),
        "the built-in best directory is never searched for fast"
    );
}

#[test]
fn test_doctor_flags_best_served_by_tessdata_prefix_or_a_system_path() {
    let env = given_env(TessdataModel::Best, true);

    assert!(best_served_by_unverified_dir("/given/prefix", &env));
    assert!(best_served_by_unverified_dir(
        "/usr/share/tesseract-ocr/5/tessdata",
        &env
    ));
    assert!(!best_served_by_unverified_dir("/opt/models", &env));
    assert!(!best_served_by_unverified_dir(
        "/given/prefix",
        &given_env(TessdataModel::Fast, true)
    ));
}

#[test]
fn test_best_explicit_directory_warning_fires_once_per_directory() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path().to_str().unwrap();

    assert!(first_best_warning_for(directory));
    assert!(!first_best_warning_for(directory));
}

#[test]
fn test_an_explicit_best_directory_is_checked_pack_by_pack_and_stays_usable() {
    let explicit = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let directory = explicit.path().to_str().unwrap();
    let (fast_pack, best_pack) = (sha256_hex(b"fast"), sha256_hex(b"best!"));
    let fast = [("deu", fast_pack.as_str(), 4), ("eng", fast_pack.as_str(), 4)];
    let best = [("deu", best_pack.as_str(), 5), ("eng", best_pack.as_str(), 5)];
    let pins = PinTables {
        fast: &fast,
        best: &best,
    };
    let languages = ["eng".to_string(), "deu".to_string(), "custom".to_string()];
    std::fs::write(explicit.path().join("eng.traineddata"), b"best!").unwrap();
    std::fs::write(explicit.path().join("deu.traineddata"), b"fast").unwrap();
    std::fs::write(explicit.path().join("custom.traineddata"), b"user trained").unwrap();

    assert_eq!(packs_verified_fast(directory, &languages, &pins), ["deu"]);
    assert_eq!(
        pins.verified_model(explicit.path(), &languages[..1]),
        Some(TessdataModel::Best)
    );
    assert_eq!(pins.verified_model(explicit.path(), &languages), None);
    let resolved = resolve_tessdata_path_with(
        &languages,
        Some(explicit.path()),
        &cache_env(cache.path(), TessdataModel::Best),
        &offline(&NO_SYSTEM, &pins),
    )
    .unwrap();
    assert_eq!(resolved, directory, "an explicit directory is used whatever it holds");
}

#[test]
fn test_fast_request_still_resolves_the_flat_cache() {
    let cache = tempfile::tempdir().unwrap();
    let flat = cache.path().join("tessdata");
    std::fs::create_dir_all(&flat).unwrap();
    std::fs::write(flat.join("eng.traineddata"), b"fast").unwrap();
    let env = TessdataEnv {
        tessdata_prefix: None,
        cache_dir: Some(cache.path().to_path_buf()),
        system_paths: false,
        model: TessdataModel::Fast,
        model_store_roots: Vec::new(),
    };

    let resolved = existing_tessdata_dir_for(&["eng".to_string()], None, &env);

    assert_eq!(resolved.as_deref(), flat.to_str());
}

#[test]
fn test_override_and_tessdata_prefix_win_for_every_model() {
    let explicit = tempfile::tempdir().unwrap();
    let prefix = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    for directory in [explicit.path(), prefix.path()] {
        std::fs::write(directory.join("eng.traineddata"), b"x").unwrap();
    }
    let langs = vec!["eng".to_string()];
    for model in [TessdataModel::Fast, TessdataModel::Best] {
        let model_cache = model_cache_dir(cache.path(), model);
        std::fs::create_dir_all(&model_cache).unwrap();
        std::fs::write(model_cache.join("eng.traineddata"), b"x").unwrap();
        let env = TessdataEnv {
            tessdata_prefix: Some(prefix.path().to_str().unwrap().to_string()),
            cache_dir: Some(cache.path().to_path_buf()),
            system_paths: false,
            model,
            model_store_roots: Vec::new(),
        };

        assert_eq!(
            resolve_tessdata_path_in(&langs, Some(explicit.path()), &env).unwrap(),
            explicit.path().to_str().unwrap(),
            "{model}"
        );
        assert_eq!(
            resolve_tessdata_path_in(&langs, None, &env).unwrap(),
            prefix.path().to_str().unwrap(),
            "{model}"
        );
    }
}

#[test]
fn test_tessdata_env_reads_tessdata_prefix_and_xberg_cache_dir() {
    let requested = std::cell::RefCell::new(Vec::new());
    let tessdata_env = TessdataEnv::from_lookup(|name| {
        requested.borrow_mut().push(name.to_string());
        match name {
            "TESSDATA_PREFIX" => Some("/looked/up/prefix".to_string()),
            "XBERG_CACHE_DIR" => Some("/looked/up/cache".to_string()),
            _ => None,
        }
    });

    assert_eq!(
        requested.into_inner(),
        [
            "TESSDATA_PREFIX",
            "XBERG_CACHE_DIR",
            "XBERG_TESSDATA_SYSTEM_PATHS",
            "XBERG_MODEL_PATH",
        ]
    );
    assert!(tessdata_env.system_paths);
    assert_eq!(tessdata_env.model, TessdataModel::default());
    let cache_tessdata = PathBuf::from("/looked/up/cache").join("tessdata");
    let dirs = tessdata_search_dirs(None, &tessdata_env.for_model(TessdataModel::Fast));
    assert_eq!(
        dirs[..3],
        [
            "/looked/up/prefix".to_string(),
            cache_tessdata.to_string_lossy().into_owned(),
            cache_tessdata.join("fast").to_string_lossy().into_owned(),
        ]
    );
}

#[test]
fn test_tessdata_search_dirs_ends_with_system_paths_when_the_switch_is_unset() {
    let tessdata_env = TessdataEnv::from_lookup(|_| None).for_model(TessdataModel::Fast);

    let dirs = tessdata_search_dirs(None, &tessdata_env);

    let system: Vec<String> = SYSTEM_TESSDATA_PATHS.iter().map(|path| (*path).to_string()).collect();
    assert!(dirs.ends_with(&system), "{dirs:?}");
}

#[test]
fn test_tessdata_search_dirs_omits_system_paths_when_the_switch_is_off() {
    let dirs = tessdata_search_dirs(
        Some(Path::new("/given/override")),
        &given_env(TessdataModel::Fast, false),
    );

    assert_eq!(
        dirs,
        [
            "/given/override".to_string(),
            "/given/prefix".to_string(),
            given_cache(&["tessdata"]),
            given_cache(&["tessdata", "fast"]),
        ]
    );
}

#[test]
fn test_tessdata_env_parses_the_system_paths_switch() {
    let parse = |value: &'static str| {
        TessdataEnv::from_lookup(|name| (name == "XBERG_TESSDATA_SYSTEM_PATHS").then(|| value.to_string())).system_paths
    };

    assert!(!parse("0"));
    assert!(!parse("false"));
    assert!(!parse("FALSE"));
    assert!(parse("1"));
    assert!(parse("true"));
    assert!(parse(""));
}

#[cfg(feature = "ocr-tesseract-bundled-eng")]
#[test]
fn test_materialize_eng_from_bundled_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let langs = vec!["eng".to_string()];

    let provision = offline(&NO_SYSTEM, &PINNED);
    materialize_missing_languages(dir.path(), &langs, TessdataModel::Fast, &[], &provision, false).unwrap();
    assert!(dir.path().join("eng.traineddata").exists());
    assert!(directory_serves(dir.path().to_str().unwrap(), &langs, None, &PINNED));
    assert_eq!(
        std::fs::read(dir.path().join("eng.traineddata")).unwrap(),
        xberg_tesseract::bundled_eng_traineddata().unwrap()
    );
    assert_eq!(
        dir.path().read_dir().unwrap().count(),
        1,
        "the model is published by rename, leaving no temporary file"
    );
}

#[test]
fn test_publishing_a_model_never_exposes_a_partial_file() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("eng.traineddata");
    let bytes = vec![7_u8; 1 << 20];
    let finished = std::sync::atomic::AtomicBool::new(false);

    let seen_partial = std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            loop {
                // ~keep Read before the stat: a publish that failed leaves no file, and the scope
                // would otherwise wait on this loop forever instead of reporting the failure.
                let publish_returned = finished.load(std::sync::atomic::Ordering::Acquire);
                match std::fs::metadata(&target) {
                    Ok(metadata) => break metadata.len() != bytes.len() as u64,
                    Err(_) if publish_returned => break false,
                    Err(_) => std::thread::yield_now(),
                }
            }
        });
        let published = crate::ocr::tessdata_download::publish(&bytes, &target);
        finished.store(true, std::sync::atomic::Ordering::Release);
        assert!(published.unwrap());
        reader.join().unwrap()
    });

    assert!(!seen_partial, "the file must appear with its full length");
    assert!(!crate::ocr::tessdata_download::publish(b"other", &target).unwrap());
    assert_eq!(std::fs::read(&target).unwrap(), bytes);
}

const NO_SYSTEM: SystemTessdataDirs<'static> = SystemTessdataDirs { fast: &[], best: &[] };

fn no_network(lang: &str, _model: TessdataModel, _directory: &Path) -> Result<bool, OcrError> {
    panic!("this test must not download {lang}")
}

fn offline<'a>(system: &'a SystemTessdataDirs<'a>, pins: &'a PinTables<'a>) -> Provision<'a> {
    Provision {
        system,
        pins,
        fetch: &no_network,
    }
}

fn cache_env(cache: &Path, model: TessdataModel) -> TessdataEnv {
    TessdataEnv {
        tessdata_prefix: None,
        cache_dir: Some(cache.to_path_buf()),
        system_paths: false,
        model,
        model_store_roots: Vec::new(),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    hex::encode(Sha256::digest(bytes))
}

#[test]
fn test_best_resolution_copies_a_verified_pack_from_the_fast_cache() {
    let cache = tempfile::tempdir().unwrap();
    let fast = model_cache_dir(cache.path(), TessdataModel::Fast);
    std::fs::create_dir_all(&fast).unwrap();
    std::fs::write(fast.join("zzz.traineddata"), b"shared model").unwrap();
    let digest = sha256_hex(b"shared model");
    let pin = [("zzz", digest.as_str(), 12)];
    let pins = PinTables { fast: &pin, best: &pin };

    let resolved = resolve_tessdata_path_with(
        &["zzz".to_string()],
        None,
        &cache_env(cache.path(), TessdataModel::Best),
        &offline(&NO_SYSTEM, &pins),
    )
    .unwrap();

    let best = model_cache_dir(cache.path(), TessdataModel::Best);
    assert_eq!(resolved, best.to_str().unwrap());
    assert_eq!(std::fs::read(best.join("zzz.traineddata")).unwrap(), b"shared model");
}

#[test]
fn test_shared_packs_reach_the_best_directory_once_a_source_appears() {
    let cache = tempfile::tempdir().unwrap();
    let best = model_cache_dir(cache.path(), TessdataModel::Best);
    let fast = model_cache_dir(cache.path(), TessdataModel::Fast);
    std::fs::create_dir_all(&best).unwrap();
    std::fs::write(best.join("eng.traineddata"), b"best english").unwrap();
    let digest = sha256_hex(b"orientation");
    let pin = [("osd", digest.as_str(), 11)];
    let pins = PinTables { fast: &pin, best: &pin };
    let resolve = || {
        resolve_tessdata_path_with(
            &["eng".to_string()],
            None,
            &cache_env(cache.path(), TessdataModel::Best),
            &offline(&NO_SYSTEM, &pins),
        )
        .unwrap()
    };

    assert_eq!(resolve(), best.to_str().unwrap());
    assert!(!best.join("osd.traineddata").exists(), "nothing to adopt yet");

    std::fs::create_dir_all(&fast).unwrap();
    std::fs::write(fast.join("osd.traineddata"), b"orientation").unwrap();
    assert_eq!(resolve(), best.to_str().unwrap());
    assert_eq!(
        std::fs::read(best.join("osd.traineddata")).unwrap(),
        b"orientation",
        "a directory is not skipped after an earlier attempt found no source"
    );
}

#[test]
fn a_best_request_adopts_shared_packs_from_a_fast_model_store() {
    let cache = tempfile::tempdir().unwrap();
    let store = tempfile::tempdir().unwrap();
    let best = model_cache_dir(cache.path(), TessdataModel::Best);
    let store_fast = model_store_tessdata_dir(store.path(), TessdataModel::Fast);
    std::fs::create_dir_all(&best).unwrap();
    std::fs::create_dir_all(&store_fast).unwrap();
    std::fs::write(best.join("eng.traineddata"), b"best!").unwrap();
    std::fs::write(store_fast.join("osd.traineddata"), b"orientation").unwrap();
    let eng_digest = sha256_hex(b"best!");
    let osd_digest = sha256_hex(b"orientation");
    let fast = [("osd", osd_digest.as_str(), 11)];
    let best_pins = [("eng", eng_digest.as_str(), 5), ("osd", osd_digest.as_str(), 11)];
    let pins = PinTables {
        fast: &fast,
        best: &best_pins,
    };
    let mut env = cache_env(cache.path(), TessdataModel::Best);
    env.model_store_roots = vec![store.path().to_path_buf()];

    assert_eq!(
        resolve_tessdata_path_with(&["eng".to_string()], None, &env, &offline(&NO_SYSTEM, &pins)).unwrap(),
        best.to_str().unwrap()
    );
    assert_eq!(
        std::fs::read(best.join("osd.traineddata")).unwrap(),
        b"orientation",
        "osd is shared by both sets and can be adopted from the fast model store"
    );
}

#[test]
fn test_a_wrong_file_in_the_managed_best_directory_is_replaced_not_served() {
    let (fast_pack, best_pack) = (sha256_hex(b"fast"), sha256_hex(b"best!"));
    let (fast, best) = ([("eng", fast_pack.as_str(), 4)], [("eng", best_pack.as_str(), 5)]);
    let pins = PinTables {
        fast: &fast,
        best: &best,
    };
    let wrong_files: [&[u8]; 3] = [b"fast", b"", b"BEST!"];

    for wrong in wrong_files {
        let cache = tempfile::tempdir().unwrap();
        let managed = model_cache_dir(cache.path(), TessdataModel::Best);
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(managed.join("eng.traineddata"), wrong).unwrap();
        let env = cache_env(cache.path(), TessdataModel::Best);
        let languages = ["eng".to_string()];
        assert_eq!(
            first_serving_dir(&languages, None, &env, &NO_SYSTEM, &pins),
            None,
            "{wrong:?} must not count as the best pack"
        );

        let fetched = std::cell::Cell::new(0_u32);
        let fetch = |lang: &str, model: TessdataModel, directory: &Path| -> Result<bool, OcrError> {
            assert_eq!((lang, model), ("eng", TessdataModel::Best));
            fetched.set(fetched.get() + 1);
            std::fs::write(directory.join("eng.traineddata"), b"best!").unwrap();
            Ok(true)
        };
        let provision = Provision {
            system: &NO_SYSTEM,
            pins: &pins,
            fetch: &fetch,
        };

        let resolved = resolve_tessdata_path_with(&languages, None, &env, &provision).unwrap();
        assert_eq!(resolved, managed.to_str().unwrap());
        assert_eq!(std::fs::read(managed.join("eng.traineddata")).unwrap(), b"best!");
        assert_eq!(
            std::fs::read(managed.join("eng.traineddata.unverified")).unwrap(),
            wrong
        );
        assert_eq!(
            resolve_tessdata_path_with(&languages, None, &env, &provision).unwrap(),
            resolved
        );
        assert_eq!(fetched.get(), 1, "the verified pack is not fetched again");
    }
}

#[test]
fn test_a_named_managed_best_directory_missing_a_language_keeps_the_users_packs() {
    let (fast_pack, best_pack) = (sha256_hex(b"fast"), sha256_hex(b"best!"));
    let fast = [("deu", fast_pack.as_str(), 4), ("eng", fast_pack.as_str(), 4)];
    let best = [("deu", best_pack.as_str(), 5), ("eng", best_pack.as_str(), 5)];
    let pins = PinTables {
        fast: &fast,
        best: &best,
    };
    for spelling in ["", "/", "/./"] {
        let cache = tempfile::tempdir().unwrap();
        let managed = model_cache_dir(cache.path(), TessdataModel::Best);
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(managed.join("eng.traineddata"), b"my own english").unwrap();
        let named = PathBuf::from(format!("{}{spelling}", managed.display()));
        let fetch = |lang: &str, _: TessdataModel, directory: &Path| -> Result<bool, OcrError> {
            assert_eq!(lang, "deu", "only the missing language is fetched");
            std::fs::write(directory.join("deu.traineddata"), b"best!").unwrap();
            Ok(true)
        };
        let provision = Provision {
            system: &NO_SYSTEM,
            pins: &pins,
            fetch: &fetch,
        };

        let resolved = resolve_tessdata_path_with(
            &["eng".to_string(), "deu".to_string()],
            Some(named.as_path()),
            &cache_env(cache.path(), TessdataModel::Best),
            &provision,
        )
        .unwrap();

        assert_eq!(resolved, managed.to_str().unwrap(), "{spelling:?}");
        assert_eq!(
            std::fs::read(managed.join("eng.traineddata")).unwrap(),
            b"my own english",
            "{spelling:?}"
        );
        assert!(!managed.join("eng.traineddata.unverified").exists(), "{spelling:?}");
    }
}

#[test]
fn test_a_wrong_best_pack_that_cannot_be_replaced_is_an_error() {
    let (fast_pack, best_pack) = (sha256_hex(b"fast"), sha256_hex(b"best!"));
    let (fast, best) = ([("eng", fast_pack.as_str(), 4)], [("eng", best_pack.as_str(), 5)]);
    let pins = PinTables {
        fast: &fast,
        best: &best,
    };
    let cache = tempfile::tempdir().unwrap();
    let managed = model_cache_dir(cache.path(), TessdataModel::Best);
    std::fs::create_dir_all(&managed).unwrap();
    std::fs::write(managed.join("eng.traineddata"), b"fast").unwrap();
    let offline_fetch = |_: &str, _: TessdataModel, _: &Path| -> Result<bool, OcrError> {
        Err(OcrError::TesseractInitializationFailed("offline".into()))
    };
    let provision = Provision {
        system: &NO_SYSTEM,
        pins: &pins,
        fetch: &offline_fetch,
    };

    let result = resolve_tessdata_path_with(
        &["eng".to_string()],
        None,
        &cache_env(cache.path(), TessdataModel::Best),
        &provision,
    );

    assert!(result.is_err(), "fast data must not be served for best: {result:?}");
}

#[test]
fn test_a_wrong_pack_in_the_built_in_best_directory_is_skipped() {
    let (fast_pack, best_pack) = (sha256_hex(b"fast"), sha256_hex(b"best!"));
    let (fast, best) = ([("eng", fast_pack.as_str(), 4)], [("eng", best_pack.as_str(), 5)]);
    let pins = PinTables {
        fast: &fast,
        best: &best,
    };
    let cache = tempfile::tempdir().unwrap();
    let image = tempfile::tempdir().unwrap();
    let image_dirs = [image.path().to_str().unwrap()];
    let system = SystemTessdataDirs {
        fast: &[],
        best: &image_dirs,
    };
    let env = TessdataEnv {
        system_paths: true,
        ..cache_env(cache.path(), TessdataModel::Best)
    };
    let languages = ["eng".to_string(), "custom".to_string()];
    std::fs::write(image.path().join("custom.traineddata"), b"user trained").unwrap();
    let serving = || first_serving_dir(&languages, None, &env, &system, &pins);

    std::fs::write(image.path().join("eng.traineddata"), b"fast").unwrap();
    assert_eq!(serving(), None);
    assert_eq!(
        first_serving_dir(&languages, Some(image.path()), &env, &system, &pins).as_deref(),
        image.path().to_str(),
        "the same directory named by the caller is used as given"
    );
    std::fs::remove_file(image.path().join("eng.traineddata")).unwrap();
    std::fs::write(image.path().join("eng.traineddata"), b"best!").unwrap();
    assert_eq!(
        serving().as_deref(),
        image.path().to_str(),
        "a language with no pin only has to be a file"
    );
    assert_eq!(
        std::fs::read(image.path().join("eng.traineddata")).unwrap(),
        b"best!",
        "a read-only image directory is never written"
    );
}

#[test]
fn test_a_directory_named_like_a_pack_is_not_a_pack() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("eng.traineddata")).unwrap();

    assert!(!directory_serves(
        dir.path().to_str().unwrap(),
        &["eng".to_string()],
        None,
        &PINNED
    ));
}

#[test]
fn test_the_offline_probe_holds_the_managed_best_directory_to_the_real_pins() {
    let cache = tempfile::tempdir().unwrap();
    let managed = model_cache_dir(cache.path(), TessdataModel::Best);
    std::fs::create_dir_all(&managed).unwrap();
    std::fs::write(managed.join("eng.traineddata"), b"not the pinned pack").unwrap();
    std::fs::write(managed.join("my_custom.traineddata"), b"user trained").unwrap();
    let env = cache_env(cache.path(), TessdataModel::Best);

    assert_eq!(existing_tessdata_dir_for(&["eng".to_string()], None, &env), None);
    assert_eq!(
        existing_tessdata_dir_for(&["my_custom".to_string()], None, &env).as_deref(),
        managed.to_str()
    );
}

#[test]
fn test_shared_packs_never_adopt_an_unverified_file() {
    let directory = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("osd.traineddata"), b"wrong bytes").unwrap();
    let digest = sha256_hex(b"orientation");
    let pin = [("osd", digest.as_str(), 11)];
    let pins = PinTables { fast: &pin, best: &pin };

    adopt_shared_packs(
        directory.path(),
        TessdataModel::Best,
        &[source.path().to_path_buf()],
        &pins,
        true,
    );

    assert!(!directory.path().join("osd.traineddata").exists());
}

#[test]
fn test_a_wrong_shared_pack_in_the_managed_best_directory_is_replaced_from_a_verified_source() {
    let directory = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("osd.traineddata"), b"orientation").unwrap();
    std::fs::write(directory.path().join("osd.traineddata"), b"damaged one").unwrap();
    let digest = sha256_hex(b"orientation");
    let pin = [("osd", digest.as_str(), 11)];
    let pins = PinTables { fast: &pin, best: &pin };
    let sources = [source.path().to_path_buf()];

    adopt_shared_packs(directory.path(), TessdataModel::Fast, &sources, &pins, false);
    assert_eq!(
        std::fs::read(directory.path().join("osd.traineddata")).unwrap(),
        b"damaged one",
        "a fast directory keeps the file it has"
    );

    adopt_shared_packs(directory.path(), TessdataModel::Best, &sources, &pins, true);
    assert_eq!(
        std::fs::read(directory.path().join("osd.traineddata")).unwrap(),
        b"orientation"
    );
}

#[test]
fn test_a_custom_shared_pack_in_a_named_managed_best_directory_is_kept() {
    let cache = tempfile::tempdir().unwrap();
    let best = model_cache_dir(cache.path(), TessdataModel::Best);
    let source = model_cache_dir(cache.path(), TessdataModel::Fast);
    std::fs::create_dir_all(&best).unwrap();
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(best.join("eng.traineddata"), b"custom english").unwrap();
    std::fs::write(best.join("osd.traineddata"), b"my own osd").unwrap();
    std::fs::write(source.join("osd.traineddata"), b"orientation").unwrap();
    let digest = sha256_hex(b"orientation");
    let pin = [("osd", digest.as_str(), 11)];
    let pins = PinTables { fast: &pin, best: &pin };

    let resolved = resolve_tessdata_path_with(
        &["eng".to_string()],
        Some(best.as_path()),
        &cache_env(cache.path(), TessdataModel::Best),
        &offline(&NO_SYSTEM, &pins),
    )
    .unwrap();

    assert_eq!(resolved, best.to_str().unwrap());
    assert_eq!(std::fs::read(best.join("osd.traineddata")).unwrap(), b"my own osd");
    assert_eq!(best.read_dir().unwrap().count(), 2, "nothing was moved aside");
}

#[test]
fn test_a_wrong_shared_pack_moved_aside_after_a_failed_adoption_is_adopted_again() {
    let directory = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("osd.traineddata"), b"orientation").unwrap();
    let sources = [source.path().to_path_buf()];
    let right = sha256_hex(b"orientation");
    let other = sha256_hex(b"another pack");

    let unmatched = [("osd", other.as_str(), 11)];
    adopt_shared_packs(
        directory.path(),
        TessdataModel::Best,
        &sources,
        &PinTables {
            fast: &unmatched,
            best: &unmatched,
        },
        true,
    );
    assert!(
        !directory.path().join("osd.traineddata").exists(),
        "nothing verified yet"
    );

    std::fs::write(directory.path().join("osd.traineddata"), b"damaged one").unwrap();
    let matched = [("osd", right.as_str(), 11)];
    adopt_shared_packs(
        directory.path(),
        TessdataModel::Best,
        &sources,
        &PinTables {
            fast: &matched,
            best: &matched,
        },
        true,
    );
    assert_eq!(
        std::fs::read(directory.path().join("osd.traineddata")).unwrap(),
        b"orientation"
    );
}

#[test]
fn test_a_pack_that_cannot_be_inspected_is_not_an_absent_one() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut hasher = blake3::Hasher::new();
    assert!(
        !super::hash_pack_identities(&mut hasher, file.path(), ["eng"]),
        "a directory that is a file cannot be inspected"
    );
    let mut absent = blake3::Hasher::new();
    let empty = tempfile::tempdir().unwrap();
    assert!(super::hash_pack_identities(&mut absent, empty.path(), ["eng"]));
}

#[test]
fn test_a_custom_pack_in_the_flat_cache_keeps_serving_fast_requests() {
    let cache = tempfile::tempdir().unwrap();
    let flat = cache.path().join("tessdata");
    std::fs::create_dir_all(&flat).unwrap();
    std::fs::write(flat.join("eng.traineddata"), b"custom english").unwrap();
    std::fs::write(flat.join("fra.traineddata"), b"french").unwrap();
    let env = cache_env(cache.path(), TessdataModel::Fast);

    let resolved = resolve_tessdata_path_with(
        &["eng".to_string(), "fra".to_string()],
        None,
        &env,
        &offline(&NO_SYSTEM, &PINNED),
    )
    .unwrap();

    assert_eq!(resolved, flat.to_str().unwrap());
    assert_eq!(std::fs::read(flat.join("eng.traineddata")).unwrap(), b"custom english");
    assert!(!model_cache_dir(cache.path(), TessdataModel::Fast).exists());
}

#[test]
fn test_a_flat_cache_holding_part_of_a_request_stays_the_fast_destination() {
    let cache = tempfile::tempdir().unwrap();
    let flat = cache.path().join("tessdata");
    std::fs::create_dir_all(&flat).unwrap();
    std::fs::write(flat.join("eng.traineddata"), b"custom english").unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::write(elsewhere.path().join("fra.traineddata"), b"french").unwrap();
    let elsewhere_dirs = [elsewhere.path().to_str().unwrap()];
    let system = SystemTessdataDirs {
        fast: &elsewhere_dirs,
        best: &[],
    };
    let digest = sha256_hex(b"french");
    let fast_pins = [("fra", digest.as_str(), 6)];
    let pins = PinTables {
        fast: &fast_pins,
        best: &[],
    };
    let env = TessdataEnv {
        system_paths: true,
        ..cache_env(cache.path(), TessdataModel::Fast)
    };

    let resolved = resolve_tessdata_path_with(
        &["eng".to_string(), "fra".to_string()],
        None,
        &env,
        &offline(&system, &pins),
    )
    .unwrap();

    assert_eq!(resolved, flat.to_str().unwrap());
    assert_eq!(std::fs::read(flat.join("eng.traineddata")).unwrap(), b"custom english");
    assert_eq!(std::fs::read(flat.join("fra.traineddata")).unwrap(), b"french");
    assert!(!model_cache_dir(cache.path(), TessdataModel::Fast).exists());
}

#[test]
fn test_air_gapped_fast_request_split_across_the_flat_and_fast_caches_resolves_offline() {
    let cache = tempfile::tempdir().unwrap();
    let flat = cache.path().join("tessdata");
    let fast = model_cache_dir(cache.path(), TessdataModel::Fast);
    std::fs::create_dir_all(&fast).unwrap();
    std::fs::write(flat.join("eng.traineddata"), b"custom english").unwrap();
    std::fs::write(fast.join("deu.traineddata"), b"german").unwrap();
    std::fs::write(fast.join("osd.traineddata"), b"orientation").unwrap();
    let deu = sha256_hex(b"german");
    let osd = sha256_hex(b"orientation");
    let pin = [("deu", deu.as_str(), 6), ("osd", osd.as_str(), 11)];
    let pins = PinTables { fast: &pin, best: &pin };

    let resolved = resolve_tessdata_path_with(
        &["eng".to_string(), "deu".to_string()],
        None,
        &cache_env(cache.path(), TessdataModel::Fast),
        &offline(&NO_SYSTEM, &pins),
    )
    .unwrap();

    assert_eq!(resolved, flat.to_str().unwrap());
    assert_eq!(std::fs::read(flat.join("eng.traineddata")).unwrap(), b"custom english");
    assert_eq!(std::fs::read(flat.join("deu.traineddata")).unwrap(), b"german");
    assert_eq!(
        std::fs::read(flat.join("osd.traineddata")).unwrap(),
        b"orientation",
        "shared packs reach the flat destination too"
    );
}

#[test]
fn test_strip_control_characters() {
    let input = "Hello\x00World\x01Test";
    let output = strip_control_characters(input);
    assert_eq!(output, "HelloWorldTest");

    let input_with_newlines = "Hello\nWorld\rTest\t!";
    let output = strip_control_characters(input_with_newlines);
    assert_eq!(output, "Hello\nWorld\rTest\t!");
}

#[test]
fn test_strip_control_characters_all_control() {
    let input = "\x00\x01\x02\x03";
    let output = strip_control_characters(input);
    assert_eq!(output, "");
}

#[test]
fn test_strip_control_characters_no_control() {
    let input = "Hello World Test";
    let output = strip_control_characters(input);
    assert_eq!(output, "Hello World Test");
}

#[test]
fn test_strip_control_characters_delete_char() {
    let input = "Hello\x7FWorld";
    let output = strip_control_characters(input);
    assert_eq!(output, "HelloWorld");
}

/// Replace `path` with `bytes`, keeping its size and modification time, the way a copy tool that
/// preserves times does: through a new file renamed over it.
#[cfg(not(target_arch = "wasm32"))]
fn replace_keeping_size_and_time(path: &Path, bytes: &[u8]) {
    let before = std::fs::metadata(path).unwrap();
    assert_eq!(before.len(), bytes.len() as u64, "the replacement must keep the size");
    let staged = path.with_extension("staged");
    std::fs::write(&staged, bytes).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&staged)
        .unwrap()
        .set_modified(before.modified().unwrap())
        .unwrap();
    std::fs::rename(&staged, path).unwrap();
    let after = std::fs::metadata(path).unwrap();
    assert_eq!(
        (after.len(), after.modified().unwrap()),
        (before.len(), before.modified().unwrap())
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn test_pack_identity_sees_a_replacement_that_keeps_size_and_modification_time() {
    let directory = tempfile::tempdir().unwrap();
    let pack = directory.path().join("eng.traineddata");
    std::fs::write(&pack, b"first model").unwrap();
    let identity = || {
        let mut hasher = blake3::Hasher::new();
        assert!(hash_pack_identities(&mut hasher, directory.path(), ["eng"]));
        hasher.finalize()
    };

    let first = identity();
    assert_eq!(identity(), first);
    replace_keeping_size_and_time(&pack, b"other model");
    assert_ne!(identity(), first);
}

#[cfg(unix)]
#[test]
fn test_pack_identity_survives_a_permission_change_a_hard_link_and_a_restore() {
    use std::os::unix::fs::PermissionsExt as _;

    let directory = tempfile::tempdir().unwrap();
    let pack = directory.path().join("eng.traineddata");
    std::fs::write(&pack, b"custom model").unwrap();
    let identity = || {
        let mut hasher = blake3::Hasher::new();
        assert!(hash_pack_identities(&mut hasher, directory.path(), ["eng"]));
        hasher.finalize()
    };

    let first = identity();
    std::fs::set_permissions(&pack, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(identity(), first, "a chmod keeps the model");
    std::fs::hard_link(&pack, directory.path().join("linked")).unwrap();
    assert_eq!(identity(), first, "a hard link keeps the model");
    replace_keeping_size_and_time(&pack, b"custom model");
    assert_eq!(
        identity(),
        first,
        "the same bytes restored to a new inode keep the model"
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn test_a_pinned_pack_written_again_with_the_same_bytes_keeps_its_identity() {
    let fast_pack = sha256_hex(b"fast");
    let fast = [("eng", fast_pack.as_str(), 4)];
    let pins = PinTables { fast: &fast, best: &[] };
    let directory = tempfile::tempdir().unwrap();
    let pack = directory.path().join("eng.traineddata");
    let identity = || {
        let mut hasher = blake3::Hasher::new();
        assert!(hash_pack_identities_with(&mut hasher, directory.path(), ["eng"], &pins));
        hasher.finalize()
    };
    // ~keep A new file with another modification time, as a restore or copy that keeps no times
    // writes it: everything a stamp sees differs, only the bytes are the same.
    let write_again = |bytes: &[u8], seconds: u64| {
        let staged = directory.path().join("staged");
        std::fs::write(&staged, bytes).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&staged)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
            .unwrap();
        std::fs::rename(&staged, &pack).unwrap();
    };

    write_again(b"fast", 1_000_000);
    let pinned = identity();
    write_again(b"fast", 2_000_000);
    assert_eq!(identity(), pinned, "the same pinned bytes keep their cache keys");
    write_again(b"fasT", 3_000_000);
    assert_ne!(identity(), pinned, "other bytes are another pack");
    write_again(b"fast", 4_000_000);
    assert_eq!(identity(), pinned, "the pinned bytes are recognised again");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn test_a_wrong_best_pack_in_a_read_only_cache_is_used_as_given() {
    let best_pack = sha256_hex(b"best!");
    let best = [("eng", best_pack.as_str(), 5)];
    let pins = PinTables { fast: &[], best: &best };
    let cache = tempfile::tempdir().unwrap();
    let managed = model_cache_dir(cache.path(), TessdataModel::Best);
    std::fs::create_dir_all(&managed).unwrap();
    std::fs::write(managed.join("eng.traineddata"), b"fast").unwrap();
    crate::ocr::tessdata_download::read_only_for_tests::insert(&managed);

    let resolved = resolve_tessdata_path_with(
        &["eng".to_string()],
        None,
        &cache_env(cache.path(), TessdataModel::Best),
        &offline(&NO_SYSTEM, &pins),
    );
    assert_eq!(resolved.unwrap(), managed.to_str().unwrap());
    assert_eq!(std::fs::read(managed.join("eng.traineddata")).unwrap(), b"fast");
}

#[test]
fn a_windows_change_time_names_the_instant_its_ticks_count_to_and_zero_names_none() {
    use std::time::{Duration, UNIX_EPOCH};

    const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;
    assert_eq!(system_time_from_file_time(UNIX_EPOCH_TICKS), Some(UNIX_EPOCH));
    assert_eq!(
        system_time_from_file_time(UNIX_EPOCH_TICKS + 12_345_678),
        Some(UNIX_EPOCH + Duration::new(1, 234_567_800))
    );
    assert_eq!(
        system_time_from_file_time(1),
        UNIX_EPOCH.checked_sub(Duration::new(11_644_473_599, 999_999_900))
    );
    assert_eq!(
        system_time_from_file_time(0),
        None,
        "a file system that keeps no change time"
    );
    assert_eq!(system_time_from_file_time(-1), None);
}

#[cfg(any(unix, windows))]
#[test]
fn a_stamp_is_settled_only_once_both_its_times_are_outside_the_racy_window() {
    use std::time::{Duration, SystemTime};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("eng.traineddata");
    std::fs::write(&path, b"model").unwrap();
    let stamp = |path: &Path| FileStamp::of_path(path).unwrap();
    let now = SystemTime::now();
    let hour = Duration::from_secs(3600);

    assert!(!stamp(&path).settled_at(now), "a file written just now is racy");
    assert!(stamp(&path).settled_at(now + hour), "an hour later it is settled");
    assert!(
        !stamp(&path).settled_at(now - hour),
        "a stamp from after the read is never settled"
    );

    // ~keep Backdating the modification time (`cp -p`, an extracted archive) leaves the
    // status-change time at now, and a write within its tick would still keep the whole stamp.
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(now - hour)
        .unwrap();
    assert!(!stamp(&path).settled_at(SystemTime::now()));
    assert!(stamp(&path).settled_at(SystemTime::now() + hour));
}
