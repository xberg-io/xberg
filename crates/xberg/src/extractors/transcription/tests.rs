use super::*;
use crate::core::config::ExtractionConfig;
use crate::core::config::transcription::{TranscriptionConfig, WhisperModel};

#[test]
fn test_transcription_extractor_metadata() {
    let ext = TranscriptionExtractor;
    assert_eq!(ext.name(), "transcription");
    assert_eq!(
        ext.supported_mime_types(),
        [
            "audio/mpeg",
            "audio/mp4",
            "audio/wav",
            "audio/flac",
            "audio/ogg",
            "audio/webm",
            "video/mp4",
            "video/quicktime",
            "video/x-matroska",
            "video/mpeg",
        ]
    );
}

#[test]
fn detects_and_decodes_flac_silence() {
    // ffmpeg -f lavfi -i anullsrc=r=16000:cl=mono -t 0.1 -c:a flac -sample_fmt s16 \
    //   -map_metadata -1 -metadata_header_padding 0 silence-100ms.flac
    let bytes = include_bytes!("../../../tests/fixtures/audio/silence-100ms.flac");
    assert_eq!(crate::detect_mime_type_from_bytes(bytes).unwrap(), "audio/flac");
    assert_eq!(
        crate::detect_mime_type("silence.flac".to_owned(), false).unwrap(),
        "audio/flac"
    );
    assert_eq!(crate::canonical_mime_type("audio/x-flac"), Some("audio/flac"));
    assert_eq!(crate::get_extensions_for_mime("audio/flac").unwrap(), ["flac"]);

    let pcm = crate::transcription::decode::decode_audio_to_pcm(bytes, None).unwrap();
    assert_eq!(pcm.sample_rate_hz, 16_000);
    assert_eq!(pcm.channels, 1);
    assert_eq!(pcm.duration_ms, 100);
    assert_eq!(pcm.samples.len(), 1_600);
    assert!(pcm.samples.iter().all(|&sample| sample == 0.0));
}

#[test]
fn detects_and_decodes_matroska_silence() {
    // ffmpeg -f lavfi -i anullsrc=r=16000:cl=mono -t 0.1 -c:a pcm_s16le \
    //   -map_metadata -1 -fflags +bitexact -f matroska silence-100ms.mkv
    let bytes = include_bytes!("../../../tests/fixtures/audio/silence-100ms.mkv");
    assert_eq!(crate::detect_mime_type_from_bytes(bytes).unwrap(), "video/x-matroska");

    let pcm = crate::transcription::decode::decode_audio_to_pcm(bytes, None).unwrap();
    assert_eq!(pcm.sample_rate_hz, 16_000);
    assert_eq!(pcm.channels, 1);
    assert_eq!(pcm.duration_ms, 100);
    assert_eq!(pcm.samples.len(), 1_600);
    assert!(pcm.samples.iter().all(|&sample| sample == 0.0));
}

#[test]
fn detects_and_decodes_quicktime_silence() {
    // ffmpeg -f lavfi -i anullsrc=r=16000:cl=mono -t 0.1 -c:a pcm_s16le \
    //   -map_metadata -1 -fflags +bitexact -f mov silence-100ms.mov
    let bytes = include_bytes!("../../../tests/fixtures/audio/silence-100ms.mov");
    assert_eq!(crate::detect_mime_type_from_bytes(bytes).unwrap(), "video/quicktime");

    let pcm = crate::transcription::decode::decode_audio_to_pcm(bytes, None).unwrap();
    assert_eq!(pcm.sample_rate_hz, 16_000);
    assert_eq!(pcm.channels, 1);
    assert_eq!(pcm.duration_ms, 100);
    assert_eq!(pcm.samples.len(), 1_600);
    assert!(pcm.samples.iter().all(|&sample| sample == 0.0));
}

#[test]
fn test_transcription_config_defaults_roundtrip() {
    let cfg = TranscriptionConfig {
        model: WhisperModel::Base,
        ..Default::default()
    };
    let json = serde_json::to_string(&cfg).unwrap();
    let back: TranscriptionConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(back.model, WhisperModel::Base);
}

fn config_with_transcription(tcfg: TranscriptionConfig) -> ExtractionConfig {
    ExtractionConfig {
        transcription: Some(tcfg),
        ..Default::default()
    }
}

#[test]
fn test_sync_no_config_returns_error() {
    let ext = TranscriptionExtractor;
    let cfg = ExtractionConfig::default();
    let result = ext.extract_sync(&[], "audio/mpeg", &cfg);
    assert!(result.is_err(), "expected error when no transcription config");
    let msg = result.unwrap_err().to_string();
    assert!(msg.contains("config") || msg.contains("disabled"), "unexpected: {msg}");
}

#[test]
fn test_sync_disabled_config_returns_error() {
    let ext = TranscriptionExtractor;
    let tcfg = TranscriptionConfig {
        enabled: false,
        ..Default::default()
    };
    let cfg = config_with_transcription(tcfg);
    let result = ext.extract_sync(&[], "audio/mpeg", &cfg);
    assert!(result.is_err(), "expected error when transcription disabled");
}

#[test]
fn test_sync_size_limit_enforced() {
    let ext = TranscriptionExtractor;
    let tcfg = TranscriptionConfig {
        max_bytes: Some(10),
        ..Default::default()
    };
    let cfg = config_with_transcription(tcfg);
    let oversized = vec![0u8; 11];
    let result = ext.extract_sync(&oversized, "audio/mpeg", &cfg);
    assert!(result.is_err(), "expected error when input exceeds max_bytes");
    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("exceed") || msg.contains("limit") || msg.contains("size"),
        "unexpected: {msg}"
    );
}

#[test]
fn test_sync_duration_limit_enforced() {
    let wav_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/audio/silence-1s.wav");
    let bytes = std::fs::read(&wav_path).unwrap_or_else(|e| panic!("missing audio fixture {wav_path:?}: {e}"));

    let ext = TranscriptionExtractor;
    let tcfg = TranscriptionConfig {
        max_duration_ms: Some(0),
        ..Default::default()
    };
    let cfg = config_with_transcription(tcfg);
    let result = ext.extract_sync(&bytes, "audio/wav", &cfg);
    assert!(result.is_err(), "expected error when decoded duration exceeds limit");
    let msg = result.unwrap_err().to_string();
    assert!(msg.contains("duration") || msg.contains("limit"), "unexpected: {msg}");
}

#[tokio::test]
async fn test_async_no_config_returns_error() {
    let ext = TranscriptionExtractor;
    let cfg = ExtractionConfig::default();
    let result = ext.extract_content(&[], "audio/mpeg", &cfg).await;
    assert!(result.is_err(), "expected error when no transcription config (async)");
    let msg = result.unwrap_err().to_string();
    assert!(msg.contains("config") || msg.contains("disabled"), "unexpected: {msg}");
}

#[tokio::test]
async fn test_async_size_limit_enforced() {
    let ext = TranscriptionExtractor;
    let tcfg = TranscriptionConfig {
        max_bytes: Some(10),
        ..Default::default()
    };
    let cfg = config_with_transcription(tcfg);
    let oversized = vec![0u8; 11];
    let result = ext.extract_content(&oversized, "audio/mpeg", &cfg).await;
    assert!(result.is_err(), "expected error when input exceeds max_bytes (async)");
    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("exceed") || msg.contains("limit") || msg.contains("size"),
        "unexpected: {msg}"
    );
}

#[cfg(not(target_arch = "wasm32"))]
fn silence_wav_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/audio/silence-1s.wav")
}

#[cfg(not(target_arch = "wasm32"))]
#[tokio::test]
async fn extract_path_enforces_max_bytes_from_the_file_length() {
    let cfg = config_with_transcription(TranscriptionConfig {
        max_bytes: Some(10),
        ..Default::default()
    });
    let err = TranscriptionExtractor
        .extract_path(&silence_wav_path(), "audio/wav", &cfg)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("exceeds transcription.max_bytes"),
        "unexpected: {err}"
    );

    let missing = TranscriptionExtractor
        .extract_path(&silence_wav_path().with_file_name("missing.wav"), "audio/wav", &cfg)
        .await;
    assert!(matches!(missing, Err(XbergError::Io(_))));
}

/// A 1 s clip is rejected by a limit one millisecond short of its length and reaches model
/// resolution at its exact length, so bytes and path input decode to the same duration.
#[cfg(not(target_arch = "wasm32"))]
#[tokio::test]
async fn extract_path_decodes_the_same_audio_as_extract_content() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("silence.wav");
    let bytes = crate::transcription::decode::silent_wav(16_000, 16_000);
    std::fs::write(&path, &bytes).expect("write the clip");

    for (max_duration_ms, expected) in [
        (999, "exceeds transcription.max_duration_ms limit of 999"),
        (1_000, "whisper model resolution failed"),
    ] {
        let cfg = config_with_transcription(TranscriptionConfig {
            max_duration_ms: Some(max_duration_ms),
            model_cache_dir: Some(dir.path().join("models")),
            allow_network: false,
            ..Default::default()
        });
        let from_bytes = TranscriptionExtractor
            .extract_content(&bytes, "audio/wav", &cfg)
            .await
            .unwrap_err()
            .to_string();
        let from_path = TranscriptionExtractor
            .extract_path(&path, "audio/wav", &cfg)
            .await
            .unwrap_err()
            .to_string();
        assert!(from_bytes.contains(expected), "unexpected: {from_bytes}");
        assert_eq!(from_bytes, from_path);
    }
}

/// Regression test for #278: the transcription time limit had zero readers —
/// every sibling field (`max_bytes`, `max_duration_ms`, `model_cache_dir`,
/// `allow_network`, `verify_hash`) was enforced, but a transcription run had no
/// wall-clock bound at all. `apply_timeout` is the mechanism `extract_content` now
/// wraps the decode/model-resolution/inference pipeline in.
#[tokio::test]
async fn apply_timeout_returns_error_when_future_exceeds_the_limit() {
    let result: Result<()> = apply_timeout(Some(std::time::Duration::from_millis(10)), async {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        Ok(())
    })
    .await;
    assert!(result.is_err(), "expected timeout error, got {result:?}");
    let msg = result.unwrap_err().to_string();
    assert!(msg.contains("transcription_timeout_secs"), "unexpected message: {msg}");
}

#[tokio::test]
async fn apply_timeout_passes_through_ok_when_future_finishes_in_time() {
    let result: Result<i32> = apply_timeout(Some(std::time::Duration::from_millis(5_000)), async { Ok(42) }).await;
    assert_eq!(result.unwrap(), 42);
}

#[tokio::test]
async fn apply_timeout_passes_through_err_when_future_finishes_in_time() {
    let result: Result<i32> = apply_timeout(Some(std::time::Duration::from_millis(5_000)), async {
        Err(XbergError::transcription("inner failure"))
    })
    .await;
    let msg = result.unwrap_err().to_string();
    assert!(msg.contains("inner failure"), "unexpected message: {msg}");
}

#[tokio::test]
async fn apply_timeout_with_none_never_times_out() {
    let result: Result<i32> = apply_timeout(None, async {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        Ok(7)
    })
    .await;
    assert_eq!(result.unwrap(), 7);
}

/// `extract_content` must apply `transcription.transcription_timeout_secs` around the pipeline. The only
/// blocking thread is held, so the decode stage cannot start and the limit is what ends
/// the call, without an audio fixture or a model.
#[test]
fn extract_content_enforces_the_transcription_timeout() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let blocker = runtime.spawn_blocking(move || held.recv());

    let cfg = config_with_transcription(TranscriptionConfig {
        transcription_timeout_secs: 1,
        ..Default::default()
    });
    let result = runtime.block_on(TranscriptionExtractor.extract_content(b"audio", "audio/wav", &cfg));

    drop(release);
    drop(blocker);
    let msg = result.expect_err("the limit should expire").to_string();
    assert!(
        msg.contains("transcription_timeout_secs limit of 1 s"),
        "unexpected message: {msg}"
    );
}

fn make_pcm(duration_ms: u64) -> PcmAudio {
    PcmAudio {
        samples: vec![],
        sample_rate_hz: 16_000,
        channels: 1,
        duration_ms,
    }
}

#[test]
fn test_build_audio_document_populates_common_metadata() {
    let tags = AudioTags {
        title: Some("My Song".to_string()),
        artist: Some("Test Artist".to_string()),
        year: Some("2023".to_string()),
        language: Some("eng".to_string()),
        ..Default::default()
    };
    let pcm = make_pcm(90_000);
    let doc = build_audio_document(tags, &pcm, "audio/mpeg");

    assert_eq!(doc.metadata.title.as_deref(), Some("My Song"));
    assert_eq!(doc.metadata.authors.as_deref(), Some(&["Test Artist".to_string()][..]));
    assert_eq!(doc.metadata.created_at, None, "a bare year names no day");
    assert_eq!(
        doc.metadata.additional.get("source_date"),
        Some(&serde_json::json!("2023"))
    );
    assert_eq!(doc.metadata.language.as_deref(), Some("eng"));
    assert_eq!(doc.mime_type, "audio/mpeg");
}

#[test]
fn should_report_the_tag_date_as_rfc3339_or_keep_its_text() {
    let cases = [
        ("2023-05-04", Some("2023-05-04T00:00:00Z"), None),
        ("2023-05", None, Some("2023-05")),
        ("unknown", None, Some("unknown")),
    ];
    for (year, created_at, source_date) in cases {
        let tags = AudioTags {
            year: Some(year.to_string()),
            ..Default::default()
        };
        let doc = build_audio_document(tags, &make_pcm(0), "audio/mpeg");
        assert_eq!(doc.metadata.created_at.as_deref(), created_at, "{year}");
        assert_eq!(
            doc.metadata
                .additional
                .get("source_date")
                .and_then(serde_json::Value::as_str),
            source_date,
            "{year}"
        );
    }
}

#[test]
fn test_build_audio_document_populates_audio_format_metadata() {
    use crate::types::metadata::FormatMetadata;

    let tags = AudioTags {
        duration_ms: Some(30_000),
        sample_rate_hz: Some(44_100),
        channels: Some(2),
        bitrate: Some(320),
        container: Some("mp3".to_string()),
        ..Default::default()
    };
    let pcm = make_pcm(30_000);
    let doc = build_audio_document(tags, &pcm, "audio/mpeg");

    let Some(FormatMetadata::Audio(ref audio)) = doc.metadata.format else {
        panic!("expected FormatMetadata::Audio, got {:?}", doc.metadata.format);
    };
    assert_eq!(audio.duration_ms, Some(30_000));
    assert_eq!(audio.sample_rate_hz, Some(44_100));
    assert_eq!(audio.channels, Some(2));
    assert_eq!(audio.bitrate, Some(320));
    assert_eq!(audio.container.as_deref(), Some("mp3"));
}

#[test]
fn test_build_audio_document_falls_back_to_pcm_properties() {
    use crate::types::metadata::FormatMetadata;

    let tags = AudioTags::default();
    let pcm = make_pcm(60_000);
    let doc = build_audio_document(tags, &pcm, "audio/wav");

    let Some(FormatMetadata::Audio(ref audio)) = doc.metadata.format else {
        panic!("expected FormatMetadata::Audio");
    };
    assert_eq!(
        audio.duration_ms,
        Some(60_000),
        "duration should fall back to PCM value"
    );
    assert_eq!(
        audio.sample_rate_hz,
        Some(16_000),
        "sample_rate should fall back to PCM value"
    );
    assert_eq!(audio.channels, Some(1), "channels should fall back to PCM value");
}

#[test]
fn test_build_audio_document_empty_tags_no_common_metadata() {
    let tags = AudioTags::default();
    let pcm = make_pcm(0);
    let doc = build_audio_document(tags, &pcm, "audio/flac");

    assert!(doc.metadata.title.is_none(), "title should be absent for untagged file");
    assert!(
        doc.metadata.authors.is_none(),
        "authors should be absent for untagged file"
    );
    assert!(
        doc.metadata.created_at.is_none(),
        "created_at should be absent for untagged file"
    );
    assert!(
        doc.metadata.language.is_none(),
        "language should be absent for untagged file"
    );
}

#[tokio::test]
async fn an_unknown_language_is_rejected_before_the_audio_is_decoded() {
    let cfg = config_with_transcription(TranscriptionConfig {
        language: Some("deu".to_string()),
        ..Default::default()
    });

    let error = TranscriptionExtractor
        .extract_content(b"not audio", "audio/wav", &cfg)
        .await
        .expect_err("an unsupported language");

    assert!(matches!(error, XbergError::Validation { .. }), "{error}");
    assert!(error.to_string().contains("transcription.language"), "{error}");
}

#[test]
fn inference_stops_once_the_transcription_deadline_has_passed() {
    let now = web_time::Instant::now();

    assert!(stop_requested(None, Some(now)));
    assert!(!stop_requested(
        None,
        now.checked_add(std::time::Duration::from_secs(600))
    ));
    assert!(!stop_requested(None, None));

    let token = crate::cancellation::CancellationToken::new();
    token.cancel();
    assert!(stop_requested(Some(&token), None));
}

#[tokio::test]
async fn inference_is_told_to_stop_at_the_transcription_deadline() {
    let limit = Some(std::time::Duration::from_secs(1));
    let infer = |stop: &dyn Fn() -> bool| Ok((!stop()).then_some(7_u8));

    let now = web_time::Instant::now();
    let in_time = infer_within_limit(limit, now, None, infer).await;
    assert_eq!(in_time.expect("within the limit"), 7);

    let started = now
        .checked_sub(std::time::Duration::from_secs(2))
        .expect("a clock at least two seconds old");
    let error = infer_within_limit(limit, started, None, infer)
        .await
        .expect_err("past the limit");
    assert_eq!(
        error.to_string(),
        timeout_error(std::time::Duration::from_secs(1)).to_string()
    );
}

#[test]
fn whisper_resolution_preserves_download_error_sources() {
    use crate::models::download::ModelDownloadError;
    use std::error::Error;

    let download = ModelDownloadError::Io {
        context: "synthetic cache read".to_string(),
        source: std::io::Error::other("synthetic failure"),
    };
    let error = whisper_resolution_error(download.into());
    assert_eq!(
        error.to_string(),
        "Transcription error: whisper model resolution failed: hf-hub download failed: synthetic cache read: synthetic failure"
    );
    let resolution = error.source().expect("resolution source");
    let download = resolution.source().expect("typed download source");
    assert!(download.downcast_ref::<ModelDownloadError>().is_some());
    let io = download.source().expect("I/O source");
    assert_eq!(
        io.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::Other
    );
}
