//! Audio decoding to the exact format Whisper expects: 16 kHz, mono, f32 PCM.
//!
//! Uses `symphonia` (behind the `transcription` feature). This module is
//! intentionally small and focused — the only job is "give me clean PCM or
//! a clear error".

use crate::Result;
use crate::XbergError;
#[cfg(feature = "transcription")]
use crate::cancellation::CancellationToken;
#[cfg(feature = "transcription")]
use crate::transcription::mpeg_ps;
#[cfg(feature = "transcription")]
use std::borrow::Cow;
#[cfg(feature = "transcription")]
use std::io::Cursor;
#[cfg(feature = "transcription")]
use std::sync::LazyLock;
#[cfg(feature = "transcription")]
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
#[cfg(feature = "transcription")]
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
#[cfg(feature = "transcription")]
use symphonia::core::codecs::registry::CodecRegistry;
#[cfg(feature = "transcription")]
use symphonia::core::common::Tier;
#[cfg(feature = "transcription")]
use symphonia::core::errors::Error as SymphoniaError;
#[cfg(feature = "transcription")]
use symphonia::core::formats::probe::Hint;
#[cfg(feature = "transcription")]
use symphonia::core::formats::well_known::FORMAT_ID_ISOMP4;
#[cfg(feature = "transcription")]
use symphonia::core::formats::{FormatOptions, FormatReader, Track, TrackType};
#[cfg(feature = "transcription")]
use symphonia::core::io::MediaSourceStream;
#[cfg(feature = "transcription")]
use symphonia::core::meta::MetadataOptions;

#[cfg(feature = "transcription")]
mod quicktime;

/// The canonical PCM format that all transcription engines receive.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone)]
pub struct PcmAudio {
    /// Interleaved (or mono) f32 PCM samples in [-1.0, 1.0].
    pub samples: Vec<f32>,
    /// Always 16000 after resampling/normalization in this decoder.
    pub sample_rate_hz: u32,
    /// Always 1 (mono) after our conversion.
    pub channels: u16,
    /// Duration of the decoded audio in milliseconds.
    pub duration_ms: u64,
}

/// Decode arbitrary audio bytes (mp3, wav, m4a, mp4, ogg, webm, mpeg, etc.) into 16 kHz mono f32 PCM.
///
/// This is a blocking CPU-heavy operation — callers should use
/// `tokio::task::spawn_blocking` when on an async runtime.
#[cfg(feature = "transcription")]
#[cfg_attr(alef, alef(skip))]
pub fn decode_audio_to_pcm(bytes: &[u8], max_bytes: Option<u64>) -> Result<PcmAudio> {
    decode_audio_to_pcm_bounded(bytes, max_bytes, None, None)
}

/// Symphonia's enabled codecs plus the Opus decoder it does not ship.
#[cfg(feature = "transcription")]
static CODECS: LazyLock<CodecRegistry> = LazyLock::new(|| {
    let mut registry = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut registry);
    // Fallback tier, so that an official Symphonia Opus decoder wins once one is enabled.
    registry.register_audio_decoder_at_tier::<symphonia_opus::OpusDecoder>(Tier::Fallback);
    registry
});

/// [`decode_audio_to_pcm`] that also stops decoding as soon as the audio is longer than
/// `max_duration_ms`, so an over-long input is never held in memory in full, or `cancel` stops.
#[cfg(feature = "transcription")]
pub(crate) fn decode_audio_to_pcm_bounded(
    bytes: &[u8],
    max_bytes: Option<u64>,
    max_duration_ms: Option<u64>,
    cancel: Option<&CancellationToken>,
) -> Result<PcmAudio> {
    if let Some(limit) = max_bytes
        && (bytes.len() as u64) > limit
    {
        return Err(XbergError::transcription(format!(
            "Audio input size {} bytes exceeds configured limit of {} bytes",
            bytes.len(),
            limit
        )));
    }

    // Symphonia has no program-stream demuxer, so its reader hands over the audio stream alone.
    let audio = if mpeg_ps::is_mpeg_stream(bytes) {
        Cow::Owned(mpeg_ps::audio_elementary_stream(bytes, cancel)?)
    } else {
        Cow::Borrowed(bytes)
    };
    let cursor = Cursor::new(audio);
    let mss = MediaSourceStream::new(Box::new(cursor), Default::default());

    let hint = Hint::new();
    let fmt_opts: FormatOptions = Default::default();
    let meta_opts: MetadataOptions = Default::default();

    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, fmt_opts, meta_opts)
        .map_err(|e| XbergError::transcription(format!("symphonia probe failed: {e}")))?;

    let playback_tracks = if format.format_info().format == FORMAT_ID_ISOMP4 {
        quicktime::playback_audio_ids(bytes)
    } else {
        None
    };
    let samples = decode_to_mono_16k(&mut *format, playback_tracks.as_deref(), max_duration_ms, cancel)?;

    let duration_ms = samples.len() as u64 * 1000 / 16_000;

    Ok(PcmAudio {
        samples,
        sample_rate_hz: 16_000,
        channels: 1,
        duration_ms,
    })
}

/// The decoder of the selected audio track, and what its packets need trimmed.
#[cfg(feature = "transcription")]
struct AudioTrack {
    id: u32,
    decoder: Box<dyn AudioDecoder>,
    /// The Opus decoder, unlike Symphonia's own, leaves packet trimming to the caller.
    is_opus: bool,
    /// Encoder delay in 48 kHz samples. None of the Ogg, Matroska or ISO-MP4 demuxers expresses
    /// it as packet trimming.
    pre_skip: u64,
}

#[cfg(feature = "transcription")]
fn open_audio_track(format: &dyn FormatReader, playback_tracks: Option<&[u32]>) -> Result<AudioTrack> {
    if let Some(ids) = playback_tracks {
        let mut first_error = None;
        for track in format
            .tracks()
            .iter()
            .filter(|track| ids.binary_search(&track.id).is_ok())
        {
            match open_decoder(format, track) {
                Ok(track) => return Ok(track),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        return Err(first_error.unwrap_or_else(|| {
            XbergError::transcription("no decodable enabled QuickTime audio track found in input")
        }));
    }

    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| XbergError::transcription("no audio track found in input"))?;
    open_decoder(format, track)
}

#[cfg(feature = "transcription")]
fn open_decoder(format: &dyn FormatReader, track: &Track) -> Result<AudioTrack> {
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| XbergError::transcription("audio track has no decodable codec parameters"))?;

    let is_opus = params.codec == CODEC_ID_OPUS;
    let params = if is_opus && format.format_info().format == FORMAT_ID_ISOMP4 {
        let mut converted = params.clone();
        if let Some(head) = converted.extra_data.as_deref_mut() {
            dops_to_opus_head(head);
        }
        Cow::Owned(converted)
    } else {
        Cow::Borrowed(params)
    };
    let opus_head = params.extra_data.as_deref().filter(|_| is_opus).unwrap_or_default();
    check_opus_head(opus_head)?;
    let pre_skip = opus_pre_skip(opus_head);

    let decoder = CODECS
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|e| XbergError::transcription(format!("unsupported audio codec: {e}")))?;

    Ok(AudioTrack {
        id: track.id,
        decoder,
        is_opus,
        pre_skip,
    })
}

/// Rejects an `OpusHead` whose stream count exceeds its channel count; no supported layout needs
/// that.
#[cfg(feature = "transcription")]
fn check_opus_head(head: &[u8]) -> Result<()> {
    if let [
        b'O',
        b'p',
        b'u',
        b's',
        b'H',
        b'e',
        b'a',
        b'd',
        _,
        channels,
        _,
        _,
        _,
        _,
        _,
        _,
        _,
        _,
        family,
        streams,
        ..,
    ] = head
        && *family != 0
        && streams > channels
    {
        return Err(XbergError::transcription(
            "unsupported audio codec: Opus header declares more streams than output channels",
        ));
    }
    Ok(())
}

/// The ISO-MP4 demuxer prefixes the magic to the `dOps` box, whose pre-skip, input sample rate and
/// output gain are big-endian, while the `OpusHead` the decoder reads is little-endian.
#[cfg(feature = "transcription")]
fn dops_to_opus_head(head: &mut [u8]) {
    for field in [10..12, 12..16, 16..18] {
        if let Some(bytes) = head.get_mut(field) {
            bytes.reverse();
        }
    }
}

#[cfg(feature = "transcription")]
fn opus_pre_skip(head: &[u8]) -> u64 {
    match head.get(10..12) {
        Some(&[low, high]) => u64::from(u16::from_le_bytes([low, high])),
        _ => 0,
    }
}

/// Mono audio collected at the source rate and resampled to 16 kHz whenever that rate changes.
#[cfg(feature = "transcription")]
#[derive(Default)]
struct MonoCollector {
    output: Vec<f32>,
    pending: Vec<f32>,
    rate: u32,
    max_duration_ms: Option<u64>,
}

#[cfg(feature = "transcription")]
impl MonoCollector {
    fn push(&mut self, interleaved: &[f32], channels: usize, rate: u32) -> Result<()> {
        if rate != self.rate {
            self.flush();
            self.rate = rate;
        }
        if let Some(max_ms) = self.max_duration_ms {
            let used = self.output.len() as u64 * u64::from(rate) / 16_000;
            let allowed = max_source_frames(max_ms, rate).saturating_sub(used);
            let frames = interleaved.len() / channels.max(1);
            if (self.pending.len() as u64).saturating_add(frames as u64) > allowed {
                return Err(XbergError::transcription(format!(
                    "Decoded audio duration exceeds transcription.max_duration_ms limit of {max_ms}"
                )));
            }
        }
        if channels == 1 {
            self.pending.extend_from_slice(interleaved);
        } else {
            self.pending.extend(down_mix_to_mono(interleaved, channels));
        }
        Ok(())
    }

    fn flush(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        if self.output.is_empty() && self.rate == 16_000 {
            self.output = pending;
        } else {
            self.output.extend(resample_linear_to_16k(&pending, self.rate));
        }
    }
}

/// Drains `format`'s audio packets through the decoder into 16 kHz mono. A packet decode error
/// discards only that packet; an end-of-stream `IoError` ends the loop rather than propagating.
#[cfg(feature = "transcription")]
fn decode_to_mono_16k(
    format: &mut dyn FormatReader,
    playback_tracks: Option<&[u32]>,
    max_duration_ms: Option<u64>,
    cancel: Option<&CancellationToken>,
) -> Result<Vec<f32>> {
    let mut track = open_audio_track(format, playback_tracks)?;
    let mut collector = MonoCollector {
        max_duration_ms,
        ..Default::default()
    };
    let mut interleaved: Vec<f32> = Vec::new();

    loop {
        crate::cancellation::check_stopped(cancel)?;

        let packet = match format.next_packet() {
            Ok(Some(pkt)) => pkt,
            Ok(None) => break,
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                break;
            }
            // A chained stream starts: its tracks and codec parameters are new.
            Err(SymphoniaError::ResetRequired) => {
                track = open_audio_track(format, playback_tracks)?;
                continue;
            }
            Err(e) => {
                return Err(XbergError::transcription(format!("error reading audio packet: {e}")));
            }
        };

        // The Opus decoder would synthesise concealment audio for an empty packet.
        if packet.track_id != track.id || (track.is_opus && packet.data.is_empty()) {
            continue;
        }

        let audio_buf = match track.decoder.decode(&packet) {
            Ok(buf) => buf,
            Err(SymphoniaError::IoError(_)) | Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => {
                return Err(XbergError::transcription(format!("audio decode error: {e}")));
            }
        };

        let frames = audio_buf.frames();
        if frames == 0 {
            continue;
        }
        let rate = audio_buf.spec().rate();
        let channels = audio_buf.spec().channels().count();

        interleaved.resize(audio_buf.samples_interleaved(), 0.0);
        audio_buf.copy_to_slice_interleaved(interleaved.as_mut_slice());

        let mut kept = 0..frames;
        if track.is_opus {
            // A decoder that already trimmed returns fewer frames than the whole packet.
            if frames as u64 >= packet.block_dur().get() {
                kept.start = frames.min(packet.trim_start.get() as usize);
                kept.end = frames.saturating_sub(packet.trim_end.get() as usize).max(kept.start);
            }
            let skip = (track.pre_skip * u64::from(rate) / 48_000).min(kept.len() as u64);
            kept.start += skip as usize;
            track.pre_skip -= skip * 48_000 / u64::from(rate.max(1));
        }

        collector.push(&interleaved[kept.start * channels..kept.end * channels], channels, rate)?;
    }

    collector.flush();
    Ok(collector.output)
}

/// The most source frames at `src_hz` whose 16 kHz resampling still reports a duration of at
/// most `max_ms` whole milliseconds.
#[cfg(feature = "transcription")]
fn max_source_frames(max_ms: u64, src_hz: u32) -> u64 {
    let max_output_samples = u128::from(max_ms) * 16 + 15;
    u64::try_from(max_output_samples * u128::from(src_hz) / 16_000).unwrap_or(u64::MAX)
}

/// Average `channels` interleaved planes down to mono.
#[cfg(feature = "transcription")]
fn down_mix_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels == 0 {
        return Vec::new();
    }
    let frames = interleaved.len() / channels;
    let mut mono = Vec::with_capacity(frames);
    let inv = 1.0_f32 / channels as f32;
    for frame in 0..frames {
        let mut sum = 0.0_f32;
        for ch in 0..channels {
            sum += interleaved[frame * channels + ch];
        }
        mono.push(sum * inv);
    }
    mono
}

/// Resample mono f32 PCM from `src_hz` to 16 000 Hz using linear interpolation.
///
/// Linear interpolation is sufficient for the Whisper pipeline at v1. If accuracy
/// issues emerge for very low-bitrate sources (e.g. 8 kHz telephone audio), the
/// caller can swap in a higher-quality resampler at the W2 inference layer.
#[cfg(feature = "transcription")]
fn resample_linear_to_16k(samples: &[f32], src_hz: u32) -> Vec<f32> {
    const TARGET_HZ: u32 = 16_000;

    if samples.is_empty() || src_hz == 0 {
        return Vec::new();
    }
    if src_hz == TARGET_HZ {
        return samples.to_vec();
    }

    let src_len = samples.len();
    let out_len = (src_len as u64 * TARGET_HZ as u64).div_ceil(src_hz as u64) as usize;

    let mut out = Vec::with_capacity(out_len);
    let ratio = src_hz as f64 / TARGET_HZ as f64;

    for i in 0..out_len {
        let src_pos = i as f64 * ratio;
        let lo = src_pos as usize;
        let hi = (lo + 1).min(src_len - 1);
        let frac = (src_pos - lo as f64) as f32;
        out.push(samples[lo] + (samples[hi] - samples[lo]) * frac);
    }

    out
}

/// A mono 16-bit PCM WAV file holding `frames` silent samples.
#[cfg(all(test, feature = "transcription"))]
pub(crate) fn silent_wav(sample_rate: u32, frames: u32) -> Vec<u8> {
    let data_len = frames * 2;
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.resize(wav.len() + data_len as usize, 0);
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "transcription")]
    #[test]
    fn test_size_limit_enforced() {
        let result = decode_audio_to_pcm(&[0u8; 20], Some(10));
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("exceed") || msg.contains("limit"), "unexpected: {msg}");
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn test_empty_bytes_returns_error() {
        let result = decode_audio_to_pcm(&[], None);
        assert!(result.is_err());
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn max_duration_is_enforced_while_decoding() {
        let wav = silent_wav(8_000, 16_000);

        let pcm = decode_audio_to_pcm_bounded(&wav, None, Some(2_000), None).expect("audio at the limit must decode");
        assert_eq!(pcm.duration_ms, 2_000);
        assert_eq!(pcm.samples.len(), 32_000);

        let err = decode_audio_to_pcm_bounded(&wav, None, Some(1_000), None)
            .expect_err("audio over the limit must be rejected")
            .to_string();
        assert!(
            err.contains("Decoded audio duration exceeds transcription.max_duration_ms limit of 1000"),
            "unexpected: {err}"
        );
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn max_source_frames_matches_the_reported_duration() {
        assert_eq!(max_source_frames(1_000, 16_000), 16_015);
        assert_eq!(max_source_frames(1_000, 8_000), 8_007);
        assert_eq!(max_source_frames(u64::MAX, 48_000), u64::MAX);
    }

    #[cfg(feature = "transcription")]
    const TONE_FIXTURES: [&str; 12] = [
        "tone-mpeg1-mp2.mpg",
        "tone-mpeg2-ac3.mpg",
        "tone-mpeg2-mp2.mpg",
        "tone-opus-5.1.ogg",
        "tone-opus-stereo.ogg",
        "tone-opus.mp4",
        "tone-opus.ogg",
        "tone-opus.webm",
        "tone-vorbis.ogg",
        "tone-vorbis.webm",
        "tone-vp8-opus.webm",
        "video-only.mpg",
    ];

    #[cfg(feature = "transcription")]
    fn fixture(name: &str) -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/audio")
            .join(name);
        std::fs::read(&path).unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()))
    }

    /// Every offset of the headers, then about a hundred more spread over the file.
    #[cfg(feature = "transcription")]
    fn damage_offsets(len: usize) -> impl Iterator<Item = usize> {
        (0..len.min(96)).chain((96..len).step_by(len / 97 + 1))
    }

    #[cfg(feature = "transcription")]
    fn assert_decodes_within_the_limit(bytes: &[u8], case: &str) {
        if let Ok(pcm) = decode_audio_to_pcm_bounded(bytes, None, Some(10_000), None) {
            assert!(pcm.samples.len() <= 160_015, "{case}: {} samples", pcm.samples.len());
        }
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn truncated_files_return_within_the_limit() {
        for name in TONE_FIXTURES {
            let bytes = fixture(name);
            for end in damage_offsets(bytes.len()) {
                assert_decodes_within_the_limit(&bytes[..end], &format!("{name} cut at {end}"));
            }
        }
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn corrupted_files_return_within_the_limit() {
        for name in TONE_FIXTURES {
            let bytes = fixture(name);
            for offset in damage_offsets(bytes.len()) {
                for value in [0x00, 0xFF, bytes[offset] ^ 0x55] {
                    let mut damaged = bytes.clone();
                    damaged[offset] = value;
                    assert_decodes_within_the_limit(&damaged, &format!("{name} byte {offset} = {value:#04X}"));
                }
            }
        }
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn damaged_flac_returns_within_the_limit() {
        let bytes = fixture("silence-100ms.flac");
        let pcm = decode_audio_to_pcm_bounded(&bytes, None, Some(100), None).expect("intact FLAC fixture must decode");
        assert_eq!(pcm.samples.len(), 1_600);

        for offset in damage_offsets(bytes.len()) {
            assert_decodes_within_the_limit(&bytes[..offset], &format!("FLAC cut at {offset}"));

            let mut corrupted = bytes.clone();
            corrupted[offset] ^= 0x55;
            assert_decodes_within_the_limit(&corrupted, &format!("FLAC corrupted at {offset}"));
        }
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn decoding_stops_when_cancelled() {
        let token = CancellationToken::new();
        token.cancel();
        for name in ["tone-opus.ogg", "tone-mpeg2-mp2.mpg"] {
            let result = decode_audio_to_pcm_bounded(&fixture(name), None, None, Some(&token));
            assert!(matches!(result, Err(XbergError::Cancelled)), "{name}: {result:?}");
        }
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn test_down_mix_to_mono_stereo() {
        let stereo = vec![1.0f32, -1.0, 0.5, 0.5];
        let mono = down_mix_to_mono(&stereo, 2);
        assert_eq!(mono.len(), 2);
        assert!((mono[0]).abs() < 1e-6);
        assert!((mono[1] - 0.5).abs() < 1e-6);
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn down_mix_averages_every_channel_of_a_surround_layout() {
        let surround = [0.6_f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5];
        let mono = down_mix_to_mono(&surround, 6);
        assert_eq!(mono.len(), 2);
        assert!((mono[0] - 0.1).abs() < 1e-6);
        assert!((mono[1] - 0.5).abs() < 1e-6);
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn a_duration_limit_covers_audio_on_both_sides_of_a_rate_change() {
        let mut collector = MonoCollector {
            max_duration_ms: Some(1_000),
            ..Default::default()
        };
        collector.push(&[0.0; 8_000], 1, 8_000).expect("one second is allowed");
        let err = collector
            .push(&[0.0; 960], 1, 48_000)
            .expect_err("20 ms more must exceed the limit")
            .to_string();
        assert_eq!(
            err,
            "Transcription error: Decoded audio duration exceeds transcription.max_duration_ms limit of 1000"
        );
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn an_inconsistent_opus_header_is_rejected() {
        let mut head = *b"OpusHead\x01\x02\x38\x01\x80\xbb\x00\x00\x00\x00\x01\x03\x00\x00\x01";
        assert_eq!(opus_pre_skip(&head), 312);
        let err = check_opus_head(&head)
            .expect_err("3 streams for 2 channels")
            .to_string();
        assert_eq!(
            err,
            "Transcription error: unsupported audio codec: Opus header declares more streams than output channels"
        );
        head[19] = 2;
        check_opus_head(&head).expect("2 streams for 2 channels");
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn the_dops_fields_of_an_mp4_opus_track_are_read_big_endian() {
        let mut head = *b"OpusHead\x00\x02\x01\x38\x00\x00\xbb\x80\x01\x00\x00";
        dops_to_opus_head(&mut head);
        assert_eq!(&head, b"OpusHead\x00\x02\x38\x01\x80\xbb\x00\x00\x00\x01\x00");
        assert_eq!(opus_pre_skip(&head), 312);
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn test_resample_linear_passthrough_when_same_rate() {
        let samples = vec![0.1f32, 0.2, 0.3];
        let out = resample_linear_to_16k(&samples, 16_000);
        assert_eq!(out, samples);
    }

    #[cfg(feature = "transcription")]
    #[test]
    fn test_resample_linear_halves_rate() {
        let samples = vec![0.0f32, 1.0];
        let out = resample_linear_to_16k(&samples, 32_000);
        assert_eq!(out.len(), 1);
    }
}
