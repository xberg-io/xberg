use super::*;

#[test]
fn a_language_is_matched_without_case_and_subtags() {
    for (given, expected) in [
        (None, "en"),
        (Some("de"), "de"),
        (Some("DE"), "de"),
        (Some("de-DE"), "de"),
        (Some("zh_Hans"), "zh"),
        (Some("haw"), "haw"),
    ] {
        assert_eq!(
            resolve_language(given).expect("a supported code"),
            expected,
            "{given:?}"
        );
    }
}

#[test]
fn an_unknown_language_is_an_error_and_not_english() {
    for given in ["deu", "german", "xx", "", "-de"] {
        let error = resolve_language(Some(given)).expect_err("an unsupported code");

        assert!(
            matches!(&error, TranscriptionError::UnsupportedLanguage(code) if code == given),
            "{given}: {error}"
        );
    }
}

#[test]
fn whisper_engine_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<WhisperEngine>();
}

struct RestoreSessions(usize);
impl Drop for RestoreSessions {
    fn drop(&mut self) {
        crate::set_ort_sessions_per_model(i32::try_from(self.0).unwrap_or(1));
    }
}

#[test]
#[serial_test::serial]
fn transcription_sessions_pool_with_shared_weights_and_initializers() {
    let name = "transcription_sessions_pool_with_shared_weights_and_initializers";
    if crate::inference::discovery::test_ort_environment(name).is_none() {
        return;
    }
    let _restore = RestoreSessions(crate::ort_sessions_per_model());
    crate::set_ort_sessions_per_model(2);
    let directory = tempfile::tempdir().unwrap();
    let model_path = directory.path().join("tiny.onnx");
    std::fs::write(
        &model_path,
        crate::inference::pool::test_support::tiny_initializer_model_bytes(8, 2.0),
    )
    .unwrap();
    let pool = build_session_pool(&model_path, None).expect("a two-session pool must build");
    assert_eq!(pool.len(), 2);
    assert!(pool.prepacked_weights().is_some());
    assert_eq!(pool.shared_initializer_count(), 1);
    let first = pool.acquire();
    let second = pool.acquire();
    assert!(
        !std::ptr::eq(&*first, &*second),
        "two concurrent callers must get two pooled sessions"
    );
}

#[cfg(not(feature = "ort-cuda"))]
#[test]
fn an_explicit_provider_this_build_lacks_fails_the_engine_load() {
    let name = "an_explicit_provider_this_build_lacks_fails_the_engine_load";
    if crate::inference::discovery::test_ort_environment(name).is_none() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let paths = WhisperEngine::tiny_model_paths(directory.path()).expect("tiny model files");
    let cuda = AccelerationConfig {
        provider: crate::ExecutionProviderType::Cuda,
        device_id: 0,
    };

    let Err(error) = WhisperEngine::load(&paths, Some(&cuda)) else {
        panic!("a CUDA request loaded on a build without CUDA");
    };

    assert_eq!(
        error.to_string(),
        "ONNX Runtime error: CUDA execution provider requested but this build was compiled without CUDA \
         support; rebuild with the `ort-cuda` feature."
    );
}

struct RestoreOptions(crate::OrtSessionOptions);
impl Drop for RestoreOptions {
    fn drop(&mut self) {
        crate::set_ort_session_options(&self.0);
    }
}

#[test]
#[serial_test::serial]
fn sessions_build_with_every_combination_of_memory_options() {
    let name = "sessions_build_with_every_combination_of_memory_options";
    if crate::inference::discovery::test_ort_environment(name).is_none() {
        return;
    }
    let _restore = RestoreOptions(crate::ort_session_options());
    let directory = tempfile::tempdir().unwrap();
    let paths = WhisperEngine::tiny_model_paths(directory.path()).expect("tiny model files");

    for (memory_pattern, cpu_arena) in [(true, true), (true, false), (false, true), (false, false)] {
        crate::set_ort_session_options(&crate::OrtSessionOptions {
            memory_pattern,
            cpu_arena,
            max_threads: None,
        });
        crate::inference::options::APPLIED_MEMORY_OPTIONS.with(|applied| applied.borrow_mut().clear());
        let pool = build_session_pool(&paths.encoder, None).expect("a session must build");
        assert!(!pool.acquire().inputs().is_empty());
        let applied = crate::inference::options::APPLIED_MEMORY_OPTIONS.with(|applied| applied.take());
        assert_eq!(applied, vec![(memory_pattern, cpu_arena)]);
    }
}

#[test]
#[serial_test::serial]
fn a_session_that_owns_its_threads_takes_max_threads() {
    let name = "a_session_that_owns_its_threads_takes_max_threads";
    if crate::inference::discovery::test_ort_environment(name).is_none() {
        return;
    }
    let _restore = RestoreOptions(crate::ort_session_options());
    let budget = crate::core::config::concurrency::resolve_thread_budget(None);
    let requested: usize = if budget == 2 { 3 } else { 2 };
    crate::set_ort_session_options(&crate::OrtSessionOptions {
        max_threads: Some(i32::try_from(requested).expect("fits")),
        ..Default::default()
    });
    let directory = tempfile::tempdir().unwrap();
    let paths = WhisperEngine::tiny_model_paths(directory.path()).expect("tiny model files");
    crate::inference::discovery::SESSION_THREADS_APPLIED.with(|cell| cell.set(None));

    let pool = build_session_pool(&paths.encoder, None).expect("a session must build");

    assert!(!pool.acquire().inputs().is_empty());
    let own_threads = (!crate::inference::discovery::shared_thread_pool_active()).then_some(requested);
    assert_eq!(
        crate::inference::discovery::SESSION_THREADS_APPLIED.with(|cell| cell.get()),
        own_threads
    );
}

#[test]
fn a_whisper_load_first_sizes_the_shared_pool_from_max_threads() {
    const CHILD: &str = "XBERG_WHISPER_POOL_SIZE_CHILD";
    let name = "a_whisper_load_first_sizes_the_shared_pool_from_max_threads";
    // The pool is sized once per process, so only a fresh process can show which value sized it. ~keep
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().expect("locate the test executable"))
            .args([
                "--exact",
                &format!("transcription::engine::tests::{name}"),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .expect("run the isolated pool size test");
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
            "isolated test failed: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        return;
    }
    #[cfg(ort_dynamic_discovery)]
    if let Err(error) = crate::inference::discovery::preload_ort_runtime() {
        assert!(
            std::env::var_os("XBERG_REQUIRE_TRACT_PARITY").is_none(),
            "ONNX Runtime cannot be loaded for {name}: {error}"
        );
        eprintln!("SKIP: ONNX Runtime not available ({error}): {name}");
        return;
    }
    let budget = crate::core::config::concurrency::resolve_thread_budget(None);
    let requested: usize = if budget == 2 { 3 } else { 2 };
    crate::set_ort_session_options(&crate::OrtSessionOptions {
        max_threads: Some(i32::try_from(requested).expect("fits")),
        ..Default::default()
    });
    let directory = tempfile::tempdir().unwrap();
    let paths = WhisperEngine::tiny_model_paths(directory.path()).expect("tiny model files");

    let pool = build_session_pool(&paths.encoder, None).expect("a session must build");

    assert!(!pool.acquire().inputs().is_empty());
    assert_eq!(crate::inference::discovery::shared_thread_pool_size(), Some(requested));
}

#[test]
fn greedy_argmax_last_picks_highest() {
    let data = Array3::from_shape_vec((1, 2, 4), vec![0.1_f32, 0.9, 0.2, 0.0, 0.1, 0.2, 0.3, 0.8]).unwrap();
    let val: Value = Value::from_array(data).unwrap().into();
    let tok = greedy_argmax_last(&val).unwrap();
    assert_eq!(tok, 3, "expected argmax at index 3 (last position)");
}

#[test]
fn greedy_argmax_last_single_position() {
    let data = Array3::from_shape_vec((1, 1, 5), vec![0.0_f32, 0.0, 100.0, 0.0, 0.0]).unwrap();
    let val: Value = Value::from_array(data).unwrap().into();
    let tok = greedy_argmax_last(&val).unwrap();
    assert_eq!(tok, 2);
}

#[test]
fn greedy_argmax_last_preserves_last_tie_and_rank_errors() {
    let tied = Array3::from_shape_vec((1, 1, 4), vec![0.0_f32, 2.0, 2.0, 1.0]).unwrap();
    let logits: Value = Value::from_array(tied).unwrap().into();
    assert_eq!(greedy_argmax_last(&logits).unwrap(), 2);

    let rank_two = Array2::from_shape_vec((1, 4), vec![0.0_f32; 4]).unwrap();
    let logits: Value = Value::from_array(rank_two).unwrap().into();
    let error = greedy_argmax_last(&logits).unwrap_err();
    assert_eq!(
        error.to_string(),
        "tensor shape error: Expected logits tensor rank 3, got rank 2"
    );
}

#[test]
fn a_cached_step_keeps_only_the_self_attention_cache_outputs() {
    let names = [
        "logits",
        "present.0.decoder.key",
        "present.0.decoder.value",
        "present.0.encoder.key",
        "present.0.encoder.value",
    ];
    let outputs = names
        .iter()
        .map(|name| (name.to_string(), cache_branch_flag(true).unwrap()))
        .collect();

    let kept: Vec<String> = updated_decoder_cache(outputs, "logits")
        .into_iter()
        .map(|(name, _)| name)
        .collect();

    assert_eq!(
        kept,
        vec!["past_key_values.0.decoder.key", "past_key_values.0.decoder.value"]
    );
}

#[test]
fn an_empty_past_takes_heads_and_head_size_from_the_declared_shape() {
    let value = empty_past("past_key_values.0.decoder.key", &[-1, 12, -1, 64]).unwrap();

    let observed = value.try_extract_array::<f32>().unwrap();
    assert_eq!(observed.shape(), &[1, 12, 0, 64]);
}

#[test]
fn an_empty_past_rejects_a_symbolic_head_size() {
    let error = empty_past("past_key_values.0.decoder.key", &[-1, 12, -1, -1]).unwrap_err();

    assert_eq!(
        error.to_string(),
        "tensor shape error: Unsupported shape [-1, 12, -1, -1] for decoder input past_key_values.0.decoder.key"
    );
}

#[test]
fn special_tokens_resolve_from_tiny_vocab() {
    use crate::core::config::transcription::WhisperModel;
    use crate::transcription::model::ensure_whisper_model;

    let paths = match ensure_whisper_model(WhisperModel::Tiny, None, false, false) {
        Ok(p) => p,
        Err(_) => return,
    };

    let tokenizer = Tokenizer::from_file(&paths.tokenizer).expect("tokenizer load");
    let st = SpecialTokens::resolve(&tokenizer).expect("special token resolution");

    assert!(st.end_of_text > 0, "end_of_text token should be a valid non-zero ID");
    assert!(
        st.language_ids.contains_key("en"),
        "English language token must be present"
    );
}

/// The decoder's position-embedding table has [`WHISPER_MAX_TOKENS`] rows,
/// so the prompt must be subtracted from the budget. Regression for
/// GH#1944: an unsubtracted budget let a repetition loop feed a token at
/// position 448, slicing an empty position range and crashing Reshape.
#[test]
fn decoder_token_budget_reserves_prompt_positions() {
    assert_eq!(decoder_token_budget(4), WHISPER_MAX_TOKENS - 4);
    assert_eq!(decoder_token_budget(WHISPER_MAX_TOKENS), 0);
    assert!(decoder_token_budget(WHISPER_MAX_TOKENS + 1) == 0, "never underflows");
    assert!(4 + decoder_token_budget(4) <= WHISPER_MAX_TOKENS);
}

/// One undecodable window must not discard the others (GH#1944).
#[test]
fn a_failing_window_is_skipped_and_the_rest_are_kept() {
    let samples = vec![0.0_f32; WHISPER_CHUNK_SAMPLES * 2 + 1];
    let ms_per_sample = 1000.0 / 16_000.0;
    let mut calls = 0usize;

    let (segments, warnings, first_error, any_success) = transcribe_chunks_with_isolation(
        &samples,
        ms_per_sample,
        || false,
        |_chunk, _duration| {
            let index = calls;
            calls += 1;
            if index == 1 {
                Err(TranscriptionError::Shape("decoder rejected window 1".into()))
            } else {
                Ok(vec![(0, 30_000, format!("chunk-{index}"))])
            }
        },
    )
    .expect("never asked to stop");

    assert!(any_success, "chunks 0 and 2 succeeded");
    assert_eq!(calls, 3, "expected three 30-second windows");
    assert_eq!(warnings.len(), 1, "exactly the middle window must warn");
    assert_eq!(warnings[0].start_ms, 30_000);
    assert_eq!(warnings[0].end_ms, 60_000);
    assert!(warnings[0].message.contains("window 1"));
    assert!(first_error.is_some());
    let texts: Vec<&str> = segments.iter().map(|(_, _, text)| text.as_str()).collect();
    assert_eq!(texts, vec!["chunk-0", "chunk-2"]);
    assert_eq!(segments[1].0, 60_000, "third chunk keeps its absolute offset");
}

/// A systemic decoder failure must still surface as an error rather than an
/// empty transcript.
#[test]
fn every_window_failing_reports_the_first_error() {
    let samples = vec![0.0_f32; WHISPER_CHUNK_SAMPLES + 1];
    let ms_per_sample = 1000.0 / 16_000.0;

    let (segments, warnings, first_error, any_success) = transcribe_chunks_with_isolation(
        &samples,
        ms_per_sample,
        || false,
        |_chunk, _duration| Err(TranscriptionError::Shape("boom".into())),
    )
    .expect("never asked to stop");

    assert!(!any_success, "no window succeeded");
    assert!(segments.is_empty(), "no partial text to return");
    assert_eq!(warnings.len(), 2, "both windows must warn");
    assert!(first_error.is_some(), "the caller must be able to fail the whole call");
}

/// A cancelled or timed-out extraction must stop between windows instead of decoding the rest.
#[test]
fn a_stop_request_ends_the_window_loop_before_the_next_window() {
    let samples = vec![0.0_f32; WHISPER_CHUNK_SAMPLES * 4];
    let ms_per_sample = 1000.0 / 16_000.0;
    let calls = std::cell::Cell::new(0usize);

    let outcome = transcribe_chunks_with_isolation(
        &samples,
        ms_per_sample,
        || calls.get() >= 1,
        |_chunk, _duration| {
            calls.set(calls.get() + 1);
            Ok(vec![(0, 30_000, "text".to_string())])
        },
    );

    assert!(outcome.is_none(), "a stopped loop returns no partial transcript");
    assert_eq!(calls.get(), 1, "the loop must not decode a window after the stop");
}

fn tiny_whisper_engine(owner_pid: Option<u32>) -> Option<WhisperEngine> {
    use ort::session::Session;
    use tokenizers::Tokenizer;
    use tokenizers::models::wordlevel::WordLevel;

    fn session(owner_pid: Option<u32>) -> Option<crate::fork_safety::PidSession> {
        let session: Session = crate::fork_safety::tiny_ort_session_for_test()?;
        Some(match owner_pid {
            Some(pid) => crate::fork_safety::PidSession::with_pid(pid, session),
            None => crate::fork_safety::PidSession::new(session),
        })
    }

    let vocab = [("[UNK]".to_string(), 0u32)].into_iter().collect();
    let model = WordLevel::builder()
        .vocab(vocab)
        .unk_token("[UNK]".into())
        .build()
        .expect("word-level vocab");
    let tokenizer = Tokenizer::new(model);
    let special_tokens = SpecialTokens {
        start_of_transcript: 0,
        end_of_text: 0,
        transcribe: 0,
        no_timestamps: 0,
        timestamp_begin: 0,
        language_ids: HashMap::new(),
    };
    let mel_frontend =
        LogMelFrontend::new(WHISPER_SAMPLE_RATE, WHISPER_N_FFT, WHISPER_HOP_LENGTH, 80).expect("mel frontend");
    Some(WhisperEngine {
        encoder: crate::inference::pool::SessionPool::with_pid_sessions(vec![session(owner_pid)?]),
        decoder: Arc::new(crate::inference::pool::SessionPool::with_pid_sessions(vec![session(
            owner_pid,
        )?])),
        decoder_with_past: Arc::new(crate::inference::pool::SessionPool::with_pid_sessions(vec![session(
            owner_pid,
        )?])),
        tokenizer,
        special_tokens,
        mel_frontend,
        n_mels: 80,
    })
}

#[test]
fn dropping_a_foreign_pid_whisper_engine_leaks_all_inherited_sessions() {
    let foreign = crate::fork_safety::current_pid().wrapping_add(1);
    let Some(engine) = tiny_whisper_engine(Some(foreign)) else {
        return;
    };
    let before = crate::fork_safety::leaked_drop_count();
    drop(engine);
    assert_eq!(crate::fork_safety::leaked_drop_count(), before + 3);

    let Some(own) = tiny_whisper_engine(None) else {
        return;
    };
    let before = crate::fork_safety::leaked_drop_count();
    drop(own);
    assert_eq!(crate::fork_safety::leaked_drop_count(), before);
}

/// The pools built for a layout, each holding the file it was built from.
fn built_pools(decoder: &str, decoder_with_past: &str) -> (Vec<String>, bool) {
    let paths = WhisperModelPaths {
        encoder: "encoder.onnx".into(),
        decoder: decoder.into(),
        decoder_with_past: decoder_with_past.into(),
        tokenizer: "tokenizer.json".into(),
        config: "config.json".into(),
        n_mels: 80,
    };
    let mut built = Vec::new();
    let (_, prompt_pool, cached_pool) = load_pools(&paths, |path| {
        built.push(path.display().to_string());
        Ok(path.to_path_buf())
    })
    .expect("pools");
    assert_eq!(*prompt_pool, std::path::Path::new(decoder));
    assert_eq!(*cached_pool, std::path::Path::new(decoder_with_past));
    (built, Arc::ptr_eq(&prompt_pool, &cached_pool))
}

#[test]
fn a_merged_decoder_is_built_once_and_shared() {
    let (built, shared) = built_pools("decoder_merged.onnx", "decoder_merged.onnx");

    assert_eq!(built, ["encoder.onnx", "decoder_merged.onnx"]);
    assert!(shared);
}

#[test]
fn split_decoders_are_built_separately() {
    let (built, shared) = built_pools("decoder.onnx", "decoder_with_past.onnx");

    assert_eq!(built, ["encoder.onnx", "decoder.onnx", "decoder_with_past.onnx"]);
    assert!(!shared);
}

#[test]
fn a_window_ends_in_a_pause_near_its_boundary() {
    let pause = WHISPER_SAMPLE_RATE * 28..WHISPER_SAMPLE_RATE * 28 + WHISPER_CUT_FRAME_SAMPLES;
    let mut samples = vec![0.5_f32; WHISPER_CHUNK_SAMPLES + WHISPER_SAMPLE_RATE];
    samples[pause.clone()].fill(0.0);
    let mut windows = Vec::new();

    transcribe_chunks_with_isolation(
        &samples,
        1000.0 / WHISPER_SAMPLE_RATE as f64,
        || false,
        |chunk, duration_ms| {
            windows.push((chunk.len(), duration_ms));
            Ok(Vec::new())
        },
    )
    .expect("not stopped");

    let cut = pause.start + WHISPER_CUT_FRAME_SAMPLES / 2;
    assert_eq!(windows, vec![(cut, 28_050), (samples.len() - cut, 2_950)]);
}

#[test]
fn a_window_with_no_quieter_stretch_keeps_its_full_length() {
    assert_eq!(window_cut(&vec![0.5_f32; WHISPER_CHUNK_SAMPLES]), WHISPER_CHUNK_SAMPLES);
}
