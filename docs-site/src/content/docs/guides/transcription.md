---
title: "Audio and Video Transcription"
---

Turn audio and video into searchable, model-ready transcripts. Whisper-based speech-to-text with multi-language support, automatic sample-rate and channel handling, chunking for files over 30 seconds, and configurable model sizes from tiny (10 MB) to large. Select the language explicitly via `TranscriptionConfig.language`; the engine forces the given (or default English) language and does not auto-detect it. Each result also carries audio metadata read from the source file.

See the [TranscriptionConfig reference](/reference/configuration/#transcriptionconfig) for all configuration options.

## Setup

Enable the `transcription` Cargo feature and set a `TranscriptionConfig` block in your `ExtractionConfig` to extract transcripts from audio and video files.

The generated Rust FLAC proof uses the E2E crate's explicit `transcription` feature on its
`xberg` dependency. It decodes a synthetic FLAC file and verifies that the configured 50 ms
duration limit stops extraction before model loading, with network access disabled.

## Supported MIME types

| MIME type          | Extensions                       | Container                                                           |
| ------------------ | -------------------------------- | ------------------------------------------------------------------- |
| `audio/mpeg`       | `.mp3`, `.mpga`                  | MP3                                                                 |
| `audio/mp4`        | `.m4a`                           | M4A / AAC in MP4                                                    |
| `audio/wav`        | `.wav`                           | WAV / RIFF                                                          |
| `audio/flac`       | `.flac`                          | Native FLAC                                                         |
| `audio/ogg`        | `.ogg`, `.oga`, `.opus`          | Ogg with Vorbis or Opus                                             |
| `audio/webm`       | `.webm`                          | WebM with Vorbis or Opus                                            |
| `video/x-matroska` | `.mkv`                           | Matroska (audio track only)                                         |
| `video/mp4`        | `.mp4`, `.mpg4`, `.mp4v`, `.m4v` | MP4 video (audio track only)                                        |
| `video/quicktime`  | `.mov`                           | Standard QuickTime with the QuickTime file brand (audio track only) |
| `video/mpeg`       | `.mpeg`, `.mpg`, `.mpe`          | MPEG-1 or MPEG-2 program stream with MPEG audio (audio track only)  |
| `video/webm`       | `.webm`                          | WebM video (audio track only)                                       |

`audio/x-flac` is accepted as an alias of `audio/flac`. `audio/opus` and `application/ogg` are accepted as aliases of `audio/ogg`. In an MPEG program stream
only MPEG audio (MP1, MP2, MP3) is decoded: AC-3, DTS and LPCM audio, common on DVDs, is reported as
an unsupported codec. The video-only streams `.m1v` and `.m2v` are not supported.

QuickTime transcription prefers an audio track marked both enabled and in the movie. If no audio
track carries both flags, the ISO media demuxer selects the audio track. The native decoder
handles supported audio such as PCM and AAC. A video-only file or an unsupported audio
codec cannot produce a transcript. The QuickTime regressions cover a single PCM track, enabled AAC
selection in both orders of a two-track file, and the duration limit before model loading.

## Model sizes

| Variant   | Cache footprint | RAM at inference | Mel bins |
| --------- | --------------- | ---------------- | -------- |
| `Tiny`    | Smallest        | Lowest memory    | 80       |
| `Base`    | Small           | Low memory       | 80       |
| `Small`   | Medium          | Medium memory    | 80       |
| `Medium`  | Large           | High memory      | 80       |
| `LargeV3` | Largest         | Highest memory   | 128      |

Models are downloaded from HuggingFace Hub on first use — `Tiny`, `Base`, and
`Small` from `onnx-community/whisper-{size}`, and `Medium` and `LargeV3` from
`Xenova/whisper-{size}` — and cached under `{XBERG_CACHE_DIR}/whisper/{size}/` when
`XBERG_CACHE_DIR` is set, or under the platform cache directory such as
`~/.cache/xberg/whisper/{size}/` on Linux.

## Configuration knobs

| Field                        | Type              | Default   | Description                                                                                                                                                                       |
| ---------------------------- | ----------------- | --------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `enabled`                    | `bool`            | `true`    | The extractor activates only when the `transcription` block is present and `enabled` is true.                                                                                     |
| `model`                      | `WhisperModel`    | `Tiny`    | Size variant to use.                                                                                                                                                              |
| `language`                   | `Option<String>`  | `None`    | ISO-639-1 code (e.g. `"en"`, `"de"`). The current engine falls back to English when unset; set this explicitly for deterministic output.                                          |
| `timestamps`                 | `bool`            | `false`   | When `true`, the decoder prompt omits the `notimestamps` token and each transcript segment carries start/end offsets.                                                             |
| `max_bytes`                  | `Option<u64>`     | `512 MiB` | Reject input larger than this many bytes before decoding.                                                                                                                         |
| `max_duration_ms`            | `Option<u64>`     | `30 min`  | Reject audio longer than this many milliseconds; decoding stops as soon as the limit is passed.                                                                                   |
| `transcription_timeout_secs` | `u64`             | `600`     | Wall-clock limit in seconds for decode, model resolution and inference, enforced on the async path. `0` disables it.                                                              |
| `model_cache_dir`            | `Option<PathBuf>` | `None`    | Override the default cache location.                                                                                                                                              |
| `allow_network`              | `bool`            | `true`    | Set to `false` to disable automatic downloads; returns `ModelMissing` if the model is not already cached.                                                                         |
| `verify_hash`                | `bool`            | `false`   | Check every model file against its pinned SHA-256 before loading it; a mismatch fails the transcription. With network access a mismatching cached file is downloaded again first. |

## First-run download

On the first call with `allow_network = true`, the extractor downloads the
required ONNX files and tokenizer from HuggingFace Hub. The download is
serialised per process via a cross-process advisory file lock so concurrent
first-time callers do not race. Subsequent calls use the local cache.

Set `allow_network = false` and pre-populate the cache directory if you need
air-gapped deployments. When the model is absent and `allow_network = false`,
extraction returns a `XbergError::Transcription` with the message
`"network access disabled and model not cached"`.

## Usage

Add the feature to `Cargo.toml`:

```toml
xberg = { version = "2", features = ["transcription"] }
```

```rust
use xberg::core::config::transcription::{TranscriptionConfig, WhisperModel};
use xberg::{extract, ExtractInput, ExtractionConfig};

let config = ExtractionConfig {
    transcription: Some(TranscriptionConfig {
        enabled: true,
        model: WhisperModel::Tiny,
        language: Some("en".to_string()),
        ..Default::default()
    }),
    ..Default::default()
};

let bytes = std::fs::read("recording.wav")?;
let output = extract(
    ExtractInput::from_bytes(bytes, "audio/wav", Some("recording.wav".to_string())),
    &config,
).await?;
println!("{}", output.results[0].content); // transcript
```

## Output metadata

Each result carries the transcript as its content plus metadata read from the
source file:

- Common metadata: `title`, `authors` (from the artist tag), `created_at` (from
  the release year), and `language` (the file's own ISO-639 language tag when
  present — distinct from the `TranscriptionConfig.language` used for inference).
- Audio format metadata (`FormatMetadata::Audio`): `duration_ms`, `codec`,
  `container`, `sample_rate_hz`, `channels`, and `bitrate`. Duration, sample
  rate, and channels fall back to the decoded PCM stream when the source file
  carries no matching tag.

## Notes

- Audio longer than 30 seconds is split into chunks of at most 30 seconds, ended in a pause near the limit where there
  is one; each chunk is transcribed independently and the results are joined with a space.
- The extractor always resamples to 16 kHz mono before inference; source sample
  rate and channel layout are handled automatically.
- Engine instances are cached per process keyed by model paths, so the ONNX
  sessions are loaded once and reused across calls.
- Async inference calls are bounded by a semaphore sized to
  `resolve_thread_budget`, matching the same limit used by the embedding and
  reranking pipelines.
