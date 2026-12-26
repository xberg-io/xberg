//! The audio of an MPEG program stream: MPEG-1 system streams (ISO/IEC 11172-1) and MPEG-2
//! program streams (ISO/IEC 13818-1), which Symphonia has no demuxer for.
//!
//! Only the framing is read: pack headers are stepped over, packets are skipped by their length
//! field, and the payload of the first MPEG audio stream is collected for the audio decoder.

use crate::cancellation::{CancellationToken, check_stopped};
use crate::{Result, XbergError};

const START_CODE_PREFIX: [u8; 3] = [0x00, 0x00, 0x01];
const PACK_HEADER: u8 = 0xBA;
/// The lowest code that is followed by a 16-bit packet length. Lower codes above `PACK_HEADER`
/// do not exist; the codes below it belong to video elementary streams.
const FIRST_PACKET: u8 = 0xBB;
/// Private stream 1 carries the audio MPEG has no stream id for.
const PRIVATE_STREAM_1: u8 = 0xBD;
const FIRST_AUDIO_STREAM: u8 = 0xC0;
const LAST_AUDIO_STREAM: u8 = 0xDF;
const MPEG1_PACK_HEADER_LEN: usize = 12;
const MPEG2_PACK_HEADER_LEN: usize = 14;
const MPEG1_MAX_STUFFING: usize = 16;

/// Whether `data` starts with a system or video start code of an MPEG stream. A video
/// elementary stream counts, so that it is reported as having no audio instead of being scanned
/// for audio frames.
pub(crate) fn is_mpeg_stream(data: &[u8]) -> bool {
    matches!(data, [0x00, 0x00, 0x01, code, ..] if *code >= 0xB0)
}

/// The payload of the first MPEG audio stream (ids `0xC0` to `0xDF`) of `data`.
///
/// Damage is skipped over by searching for the next start code.
pub(crate) fn audio_elementary_stream(data: &[u8], cancel: Option<&CancellationToken>) -> Result<Vec<u8>> {
    let finder = memchr::memmem::Finder::new(&START_CODE_PREFIX);
    let mut audio = Vec::new();
    let mut audio_stream = None;
    let mut private_codec = None;
    let mut position = 0;

    while let Some(found) = data.get(position..).and_then(|rest| finder.find(rest)) {
        check_stopped(cancel)?;
        let start = position + found;
        let Some(&code) = data.get(start + 3) else {
            break;
        };
        position = match code {
            PACK_HEADER => start + pack_header_len(&data[start..]),
            FIRST_PACKET.. => {
                let Some(&[high, low]) = data.get(start + 4..start + 6) else {
                    break;
                };
                let length = usize::from(u16::from_be_bytes([high, low]));
                let body_start = start + 6;
                // The last packet of a truncated file is read as far as it goes.
                let end = data.len().min(body_start + length);
                let body = &data[body_start..end];
                match code {
                    FIRST_AUDIO_STREAM..=LAST_AUDIO_STREAM if *audio_stream.get_or_insert(code) == code => {
                        if let Some(payload) = pes_payload(body) {
                            audio.extend_from_slice(payload);
                        }
                    }
                    PRIVATE_STREAM_1 if private_codec.is_none() => {
                        private_codec = pes_payload(body).and_then(private_audio_codec);
                    }
                    _ => {}
                }
                end
            }
            // The code byte may itself begin the next prefix.
            _ => start + 3,
        };
    }

    if !audio.is_empty() {
        return Ok(audio);
    }
    Err(XbergError::transcription(match private_codec {
        Some(codec) => format!(
            "unsupported audio codec in MPEG program stream: {codec}; only MPEG audio (MP1, MP2, MP3) can be decoded"
        ),
        None => "no audio track found in MPEG program stream".to_string(),
    }))
}

/// The length of the pack header at the start of `pack`, or of the start code alone when the
/// header is neither version's.
fn pack_header_len(pack: &[u8]) -> usize {
    match pack.get(4) {
        Some(byte) if byte & 0xC0 == 0x40 => {
            let stuffing = pack.get(MPEG2_PACK_HEADER_LEN - 1).map_or(0, |byte| byte & 0x07);
            MPEG2_PACK_HEADER_LEN + usize::from(stuffing)
        }
        Some(byte) if byte & 0xF0 == 0x20 => MPEG1_PACK_HEADER_LEN,
        _ => 4,
    }
}

/// The payload of a PES packet whose bytes after the length field are `body`, or `None` when its
/// header is damaged.
fn pes_payload(body: &[u8]) -> Option<&[u8]> {
    // MPEG-2 headers start with the bits `10`, which no MPEG-1 header byte does.
    if body.first()? & 0xC0 == 0x80 {
        let header_data_len = usize::from(*body.get(2)?);
        return body.get(3 + header_data_len..);
    }

    let stuffing = body
        .iter()
        .take(MPEG1_MAX_STUFFING)
        .take_while(|&&byte| byte == 0xFF)
        .count();
    let mut header = &body[stuffing..];
    // STD buffer scale and size.
    if header.first()? & 0xC0 == 0x40 {
        header = header.get(2..)?;
    }
    match header.first()? {
        // A presentation timestamp, or both timestamps, or neither.
        byte if byte & 0xF0 == 0x20 => header.get(5..),
        byte if byte & 0xF0 == 0x30 => header.get(10..),
        0x0F => header.get(1..),
        _ => None,
    }
}

/// The audio codec of a private stream 1 payload, by the DVD substream id or the AC-3 sync word.
/// `None` for the other uses of the stream, such as subpictures.
fn private_audio_codec(payload: &[u8]) -> Option<&'static str> {
    match payload {
        [0x0B, 0x77, ..] | [0x80..=0x87, ..] => Some("AC-3"),
        [0x88..=0x8F | 0x98..=0x9F, ..] => Some("DTS"),
        [0xA0..=0xA7, ..] => Some("LPCM"),
        [0xB0..=0xBF, ..] => Some("TrueHD"),
        [0xC0..=0xCF, ..] => Some("E-AC-3"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MPEG1_PACK: [u8; 12] = [0, 0, 1, 0xBA, 0x21, 0, 1, 0, 1, 0xA1, 0x9B, 0x1D];
    const PTS: [u8; 5] = [0x21, 0, 1, 0, 1];

    fn packet(stream_id: u8, header: &[u8], payload: &[u8]) -> Vec<u8> {
        let length = u16::try_from(header.len() + payload.len()).expect("short test packet");
        let mut packet = vec![0, 0, 1, stream_id];
        packet.extend_from_slice(&length.to_be_bytes());
        packet.extend_from_slice(header);
        packet.extend_from_slice(payload);
        packet
    }

    fn mpeg2_pack(stuffing: u8) -> Vec<u8> {
        let mut pack = vec![0, 0, 1, 0xBA, 0x44, 0, 4, 0, 4, 1, 0x43, 0x36, 0x3B, 0xF8 | stuffing];
        pack.extend(std::iter::repeat_n(0xFF, usize::from(stuffing)));
        pack
    }

    fn audio(data: &[u8]) -> Vec<u8> {
        audio_elementary_stream(data, None).expect("audio payload")
    }

    fn error(data: &[u8]) -> String {
        audio_elementary_stream(data, None)
            .expect_err("no decodable audio")
            .to_string()
    }

    #[test]
    fn reads_every_mpeg1_packet_header_variant() {
        let std_buffer: [u8; 2] = [0x40, 0x20];
        let dts = [0x31, 0, 1, 0, 1, 0x11, 0, 1, 0, 1];
        let headers: Vec<Vec<u8>> = vec![
            vec![0x0F],
            PTS.to_vec(),
            dts.to_vec(),
            [&std_buffer[..], &[0x0F]].concat(),
            [&std_buffer[..], &PTS].concat(),
            [&[0xFF; 16][..], &std_buffer, &dts].concat(),
        ];
        for header in headers {
            let data = [MPEG1_PACK.to_vec(), packet(0xC0, &header, b"payload")].concat();
            assert_eq!(audio(&data), b"payload", "header {header:02X?}");
        }
    }

    #[test]
    fn reads_mpeg2_headers_with_pack_stuffing_and_header_data() {
        for header_data in [0_u8, 5, 255] {
            let mut header = vec![0x80, 0x80, header_data];
            header.extend(std::iter::repeat_n(0xFF, usize::from(header_data)));
            for stuffing in [0, 7] {
                let data = [mpeg2_pack(stuffing), packet(0xC0, &header, b"payload")].concat();
                assert_eq!(
                    audio(&data),
                    b"payload",
                    "header data {header_data}, stuffing {stuffing}"
                );
            }
        }
    }

    #[test]
    fn keeps_only_the_first_audio_stream_and_skips_video_by_length() {
        // A video payload holding an audio start code must not be read as audio.
        let video = packet(0xE0, &[0x0F], &packet(0xC0, &[0x0F], b"inside video"));
        let data = [
            MPEG1_PACK.to_vec(),
            video,
            packet(0xC1, &[0x0F], b"one"),
            packet(0xC0, &[0x0F], b"other"),
            packet(0xC1, &[0x0F], b"two"),
            vec![0, 0, 1, 0xB9],
        ]
        .concat();
        assert_eq!(audio(&data), b"onetwo");
    }

    #[test]
    fn resynchronises_after_damage() {
        let damaged_header = packet(0xC0, &[0x55], b"lost");
        let data = [
            MPEG1_PACK.to_vec(),
            packet(0xC0, &[0x0F], b"one"),
            b"\x13\x37 junk \x00\x00".to_vec(),
            vec![0, 0, 1, 0],
            damaged_header,
            packet(0xC0, &[0x0F], b"two"),
        ]
        .concat();
        assert_eq!(audio(&data), b"onetwo");
    }

    #[test]
    fn reads_a_truncated_last_packet_as_far_as_it_goes() {
        let mut data = [MPEG1_PACK.to_vec(), packet(0xC0, &[0x0F], b"payload")].concat();
        data.truncate(data.len() - 3);
        assert_eq!(audio(&data), b"payl");
    }

    #[test]
    fn names_the_codec_of_private_stream_audio() {
        let cases: [(&[u8], &str); 4] = [
            (&[0x80, 1, 0, 1, 0x0B, 0x77], "AC-3"),
            (&[0x0B, 0x77, 0, 0], "AC-3"),
            (&[0x88, 1, 0, 1], "DTS"),
            (&[0xA0, 1, 0, 1], "LPCM"),
        ];
        for (payload, codec) in cases {
            let data = [mpeg2_pack(0), packet(0xBD, &[0x80, 0, 0], payload)].concat();
            assert_eq!(
                error(&data),
                format!(
                    "Transcription error: unsupported audio codec in MPEG program stream: {codec}; \
                     only MPEG audio (MP1, MP2, MP3) can be decoded"
                )
            );
        }
    }

    #[test]
    fn reports_a_stream_without_audio() {
        let video_only = [MPEG1_PACK.to_vec(), packet(0xE0, &[0x0F], b"video")].concat();
        let subpicture = [mpeg2_pack(0), packet(0xBD, &[0x80, 0, 0], &[0x20, 0])].concat();
        for data in [video_only, subpicture, vec![0, 0, 1, 0xB3, 0x20, 0x02, 0, 0, 1]] {
            assert_eq!(
                error(&data),
                "Transcription error: no audio track found in MPEG program stream"
            );
        }
    }

    #[test]
    fn every_prefix_and_single_byte_change_returns() {
        let data = [
            mpeg2_pack(3),
            packet(0xC0, &[0x80, 0x80, 5, 0x21, 0, 1, 0, 1], b"payload"),
            MPEG1_PACK.to_vec(),
            packet(0xBD, &[0x0F], b"\x80\x01"),
        ]
        .concat();
        for end in 0..=data.len() {
            let _ = audio_elementary_stream(&data[..end], None);
        }
        for index in 0..data.len() {
            for value in [0x00, 0x01, 0x0F, 0x80, 0xBA, 0xC0, 0xFF] {
                let mut changed = data.clone();
                changed[index] = value;
                if let Ok(payload) = audio_elementary_stream(&changed, None) {
                    assert!(payload.len() <= changed.len(), "byte {index} set to {value:#04X}");
                }
            }
        }
    }

    #[test]
    fn stops_when_cancelled() {
        let token = CancellationToken::new();
        token.cancel();
        let data = [MPEG1_PACK.to_vec(), packet(0xC0, &[0x0F], b"payload")].concat();
        assert!(matches!(
            audio_elementary_stream(&data, Some(&token)),
            Err(XbergError::Cancelled)
        ));
    }

    #[test]
    fn recognises_program_and_video_streams_only() {
        assert!(is_mpeg_stream(&MPEG1_PACK));
        assert!(is_mpeg_stream(&[0, 0, 1, 0xB3]));
        assert!(!is_mpeg_stream(&[0, 0, 1]));
        assert!(!is_mpeg_stream(&[0, 0, 0, 1]));
        assert!(!is_mpeg_stream(&[0xFF, 0xFD, 0x80, 0x00]));
    }
}
