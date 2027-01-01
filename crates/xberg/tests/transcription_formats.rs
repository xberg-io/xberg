//! Decoding of the container and codec combinations, on one-second 440 Hz tones.
//!
//! Run with:
//!
//! ```text
//! cargo test -p xberg --features transcription --test transcription_formats
//! ```

#![cfg(feature = "transcription")]

use xberg::XbergError;
use xberg::core::mime::detect_mime_type_from_bytes;
use xberg::transcription::decode::{PcmAudio, decode_audio_to_pcm};

fn fixture(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/audio")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()))
}

/// The share of the signal's energy at `frequency_hz`, by the Goertzel algorithm: about 1 for a
/// pure tone at that frequency, about 0 for silence, noise or another frequency.
fn tone_share(samples: &[f32], frequency_hz: f64) -> f64 {
    let coefficient = 2.0 * (std::f64::consts::TAU * frequency_hz / 16_000.0).cos();
    let (mut previous, mut before_previous, mut energy) = (0.0_f64, 0.0_f64, 0.0_f64);
    for &sample in samples {
        let sample = f64::from(sample);
        energy += sample * sample;
        (previous, before_previous) = (sample + coefficient * previous - before_previous, previous);
    }
    if energy == 0.0 {
        return 0.0;
    }
    let power = previous * previous + before_previous * before_previous - coefficient * previous * before_previous;
    2.0 * power / (samples.len() as f64 * energy)
}

fn decode(name: &str, bytes: &[u8]) -> PcmAudio {
    let pcm = decode_audio_to_pcm(bytes, None).unwrap_or_else(|error| panic!("{name}: {error}"));
    assert_eq!(pcm.sample_rate_hz, 16_000, "{name}");
    assert_eq!(pcm.channels, 1, "{name}");
    pcm
}

fn decode_tone(name: &str) -> PcmAudio {
    let pcm = decode(name, &fixture(name));
    assert!(
        (940..=1_060).contains(&pcm.duration_ms),
        "{name}: duration {} ms",
        pcm.duration_ms
    );
    let share = tone_share(&pcm.samples, 440.0);
    assert!(share > 0.8, "{name}: only {share} of the energy is at 440 Hz");
    pcm
}

#[test]
fn decodes_opus_in_ogg_with_pre_skip_and_end_trimming() {
    // 48000 samples at 48 kHz once the 312 pre-skip and the padding of the last page are cut.
    assert_eq!(decode_tone("tone-opus.ogg").samples.len(), 16_000);
}

#[test]
fn decodes_opus_in_webm_with_pre_skip() {
    // 51 packets of 960 samples less the 312 pre-skip; Matroska end padding is not reported.
    assert_eq!(decode_tone("tone-opus.webm").samples.len(), 16_216);
}

/// ISO-MP4 stores the pre-skip big-endian, unlike the other containers.
#[test]
fn decodes_opus_in_mp4_with_pre_skip() {
    // 51 packets of 960 samples less the 312 pre-skip; ISO-MP4 end padding is not reported.
    assert_eq!(decode_tone("tone-opus.mp4").samples.len(), 16_216);
}

/// The 5.1 file is mapping family 1: four Opus streams, two of them coupled.
#[test]
fn down_mixes_stereo_and_surround_opus() {
    for name in ["tone-opus-stereo.ogg", "tone-opus-5.1.ogg"] {
        assert_eq!(decode_tone(name).samples.len(), 16_000, "{name}");
    }
}

#[test]
fn decodes_the_opus_audio_of_a_webm_video() {
    decode_tone("tone-vp8-opus.webm");
}

#[test]
fn decodes_vorbis_in_ogg() {
    decode_tone("tone-vorbis.ogg");
}

/// Concatenated Ogg files are one chained stream, each link with its own headers and pre-skip.
#[test]
fn decodes_every_link_of_a_chained_ogg_stream() {
    for first in ["tone-opus.ogg", "tone-vorbis.ogg"] {
        let mut chained = fixture(first);
        chained.extend(fixture("tone-opus.ogg"));
        let pcm = decode(first, &chained);

        // The second link is the Opus tone, exactly 16000 samples long.
        let (head, tail) = pcm.samples.split_at(pcm.samples.len().saturating_sub(16_000));
        for (link, samples) in [("first", head), ("second", tail)] {
            let share = tone_share(samples, 440.0);
            assert!(
                share > 0.8,
                "{first}, {link} link: only {share} of the energy is at 440 Hz"
            );
        }
        if first == "tone-opus.ogg" {
            assert_eq!(pcm.samples.len(), 32_000);
        }
    }
}

#[test]
fn decodes_vorbis_in_webm() {
    decode_tone("tone-vorbis.webm");
}

#[test]
fn decodes_mp2_in_an_mpeg1_system_stream() {
    decode_tone("tone-mpeg1-mp2.mpg");
}

#[test]
fn decodes_mp2_in_an_mpeg2_program_stream() {
    decode_tone("tone-mpeg2-mp2.mpg");
}

fn transcription_error(name: &str) -> String {
    match decode_audio_to_pcm(&fixture(name), None) {
        Err(XbergError::Transcription { message, .. }) => message,
        other => panic!("{name}: expected a transcription error, got {other:?}"),
    }
}

#[test]
fn names_the_codec_of_ac3_audio_in_a_program_stream() {
    assert_eq!(
        transcription_error("tone-mpeg2-ac3.mpg"),
        "unsupported audio codec in MPEG program stream: AC-3; only MPEG audio (MP1, MP2, MP3) can be decoded"
    );
}

#[test]
fn reports_a_program_stream_without_audio() {
    assert_eq!(
        transcription_error("video-only.mpg"),
        "no audio track found in MPEG program stream"
    );
}

#[test]
fn decodes_the_default_aac_track_in_a_dual_track_quicktime_file() {
    // Two synthetic tracks: default AAC at 440 Hz, nondefault PCM at 997 Hz. ~keep
    let name = "dual-track-aac-pcm.mov";
    let bytes = fixture(name);
    assert_eq!(detect_mime_type_from_bytes(&bytes).unwrap(), "video/quicktime");
    let pcm = decode_tone(name);
    assert!(tone_share(&pcm.samples, 997.0) < 0.02);
}

#[test]
fn selects_enabled_quicktime_aac_after_the_first_pcm_track() {
    // Same synthetic signals as the forward-order file; the 997 Hz PCM track
    // is first but disabled, and only the second (440 Hz AAC) track is enabled
    // for movie playback. Frequency distinguishes track selection from ordering.
    let name = "dual-track-pcm-aac.mov";
    let bytes = fixture(name);
    assert_eq!(detect_mime_type_from_bytes(&bytes).unwrap(), "video/quicktime");
    let pcm = decode_tone(name);
    assert!(tone_share(&pcm.samples, 997.0) < 0.02);
}

#[test]
fn does_not_transcribe_disabled_pcm_when_enabled_quicktime_audio_is_unsupported() {
    // The disabled PCM track is decodable. The enabled IMA4 audio track has
    // a valid QuickTime sound handler but an unsupported sample entry.
    let bytes = fixture("dual-track-pcm-ima4.mov");
    assert_eq!(detect_mime_type_from_bytes(&bytes).unwrap(), "video/quicktime");
    let error = decode_audio_to_pcm(&bytes, None).expect_err("the disabled alternate must not be used");
    assert!(matches!(
        error,
        XbergError::Transcription { message, .. }
            if message == "audio track has no decodable codec parameters"
    ));
}

#[test]
fn rejects_partial_quicktime_and_enforces_its_input_byte_limit() {
    let bytes = fixture("silence-100ms.mov");
    let limit = bytes.len() as u64;
    let pcm = decode_audio_to_pcm(&bytes, Some(limit)).expect("the fixture fits the exact input byte limit");
    assert_eq!(pcm.duration_ms, 100);
    let error = decode_audio_to_pcm(&bytes, Some(limit - 1)).expect_err("one byte over the input limit");
    assert!(matches!(error, XbergError::Transcription { message, .. } if message.contains("Audio input size")));

    let header_only = &bytes[..20];
    assert!(matches!(
        decode_audio_to_pcm(header_only, None),
        Err(XbergError::Transcription { .. })
    ));
}

#[tokio::test]
async fn quicktime_extraction_routes_bytes_and_local_file_to_the_duration_limit() {
    use xberg::core::config::transcription::TranscriptionConfig;
    use xberg::{ExtractInput, ExtractionConfig, extract};

    let bytes = fixture("silence-100ms.mov");
    let mime = detect_mime_type_from_bytes(&bytes).expect("the QuickTime brand is recognized");
    assert_eq!(mime, "video/quicktime");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio/silence-100ms.mov");
    let config = ExtractionConfig {
        use_cache: false,
        transcription: Some(TranscriptionConfig {
            enabled: true,
            allow_network: false,
            max_duration_ms: Some(50),
            ..Default::default()
        }),
        ..Default::default()
    };

    for input in [
        ExtractInput::from_bytes(bytes, mime, None),
        ExtractInput::from_uri(path.to_string_lossy()),
    ] {
        let error = extract(input, &config)
            .await
            .expect_err("the 100 ms input exceeds 50 ms");
        assert!(matches!(error, XbergError::Transcription { message, .. } if
                message == "Decoded audio duration exceeds transcription.max_duration_ms limit of 50"));
    }
}

#[test]
fn detects_every_fixture_from_its_bytes() {
    for (name, mime_type) in [
        ("tone-vorbis.ogg", "audio/ogg"),
        ("tone-opus.ogg", "audio/ogg"),
        ("tone-vorbis.webm", "audio/webm"),
        ("tone-opus.webm", "audio/webm"),
        ("tone-vp8-opus.webm", "audio/webm"),
        ("tone-mpeg1-mp2.mpg", "video/mpeg"),
        ("tone-mpeg2-mp2.mpg", "video/mpeg"),
        ("tone-mpeg2-ac3.mpg", "video/mpeg"),
        ("video-only.mpg", "video/mpeg"),
    ] {
        assert_eq!(
            detect_mime_type_from_bytes(&fixture(name)).expect(name),
            mime_type,
            "{name}"
        );
    }
}

#[test]
fn reads_the_audio_properties_of_ogg_files() {
    for (name, container, channels) in [("tone-vorbis.ogg", "vorbis", 2), ("tone-opus.ogg", "opus", 2)] {
        let tags = xberg::transcription::tags::read_audio_tags(&fixture(name));
        assert_eq!(tags.container.as_deref(), Some(container), "{name}");
        assert_eq!(tags.sample_rate_hz, Some(48_000), "{name}");
        assert_eq!(tags.channels, Some(channels), "{name}");
        let duration_ms = tags.duration_ms.expect("duration");
        assert!((940..=1_060).contains(&duration_ms), "{name}: {duration_ms} ms");
    }
}

#[test]
fn reads_the_title_artist_and_date_of_ogg_files() {
    for name in ["tagged-vorbis.ogg", "tagged-opus.ogg"] {
        let tags = xberg::transcription::tags::read_audio_tags(&fixture(name));
        assert_eq!(tags.title.as_deref(), Some("Tone Title"), "{name}");
        assert_eq!(tags.artist.as_deref(), Some("Tone Artist"), "{name}");
        assert_eq!(tags.year.as_deref(), Some("2023-05-01"), "{name}");
    }
}
