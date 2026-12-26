use super::*;
use crate::object::Object;
use std::collections::HashMap;

/// Pack an MSB-first "0"/"1" bit string into bytes, zero-padding the
/// final byte (same convention as the CCITT decoder's own hand-built
/// codestream tests in `src/decoders/ccitt.rs`).
fn pack_bits(bits: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut acc = 0u8;
    let mut n = 0u8;
    for ch in bits.chars() {
        acc = (acc << 1) | (ch == '1') as u8;
        n += 1;
        if n == 8 {
            bytes.push(acc);
            acc = 0;
            n = 0;
        }
    }
    if n > 0 {
        bytes.push(acc << (8 - n));
    }
    bytes
}

/// Hand-built CCITT G4 (T.6) codestream for an 8x3 bilevel image whose
/// *raw* decoded runs are black-majority: rows 0-1 solid black, row 2
/// black with a 2-pixel-wide white notch at columns 3-4. Every run uses
/// Horizontal mode ("001" + a Modified-Huffman white-run code + a
/// black-run code from ITU-T T.4 - the same tables `decode_row_g4`
/// reads), which is reference-line-independent, so each row's bits are
/// self-contained and can be verified without tracing 2D prediction:
///   row 0/1: white-run 0 ("00110101"), black-run 8 ("000101")
///   row 2:   white-run 0, black-run 3 ("10"); white-run 2 ("0111"),
///            black-run 3
/// This mirrors the real corpus defect (govdocs 00339_005342 page 0):
/// some scanners emit a black-majority raw codestream and rely on the
/// image's /Decode [1 0] to restore the true white-majority page.
fn black_majority_g4_stream() -> Vec<u8> {
    let row_all_black = format!("001{}{}", "00110101", "000101");
    let row_notch = format!("001{}{}001{}{}", "00110101", "10", "0111", "10");
    pack_bits(&format!("{row_all_black}{row_all_black}{row_notch}"))
}

/// Build a minimal CCITTFaxDecode image XObject (8x3, K=-1) wrapping
/// `black_majority_g4_stream`, with an optional `/Decode` override.
fn ccitt_xobject(decode: Option<[i64; 2]>) -> Object {
    let mut decode_parms = HashMap::new();
    decode_parms.insert("K".to_string(), Object::Integer(-1));
    decode_parms.insert("Columns".to_string(), Object::Integer(8));
    decode_parms.insert("Rows".to_string(), Object::Integer(3));

    let mut dict = HashMap::new();
    dict.insert("Subtype".to_string(), Object::Name("Image".to_string()));
    dict.insert("Width".to_string(), Object::Integer(8));
    dict.insert("Height".to_string(), Object::Integer(3));
    dict.insert("BitsPerComponent".to_string(), Object::Integer(1));
    dict.insert("ColorSpace".to_string(), Object::Name("DeviceGray".to_string()));
    dict.insert("Filter".to_string(), Object::Name("CCITTFaxDecode".to_string()));
    dict.insert("DecodeParms".to_string(), Object::Dictionary(decode_parms));
    if let Some([lo, hi]) = decode {
        dict.insert(
            "Decode".to_string(),
            Object::Array(vec![Object::Integer(lo), Object::Integer(hi)]),
        );
    }

    Object::Stream {
        dict,
        data: bytes::Bytes::from(black_majority_g4_stream()),
    }
}

/// Decode `xobject` to a Luma8 image and count white (0xFF) vs black
/// (0x00) pixels.
fn white_black_counts(xobject: &Object) -> (u32, u32) {
    let img = extract_image_from_xobject(None, xobject, None, None).expect("decode hand-built CCITT test image");
    let luma = img
        .to_dynamic_image()
        .expect("decode CCITT test image pixels")
        .into_luma8();
    let white = luma.iter().filter(|&&v| v == 0xFF).count() as u32;
    let black = luma.iter().filter(|&&v| v == 0x00).count() as u32;
    (white, black)
}

/// Baseline: no `/Decode` override (implicit default `[0 1]`), no
/// `/BlackIs1`. The raw codestream is black-majority (22/24 px), so the
/// correctly-decoded image must stay black-majority - this un-inverted
/// case must keep working after the `/Decode` fix below.
#[test]
fn default_decode_keeps_raw_black_majority_polarity() {
    let (white, black) = white_black_counts(&ccitt_xobject(None));
    assert_eq!(white + black, 24);
    assert!(
        black > white,
        "expected black-majority (raw, no /Decode override), got white={white} black={black}"
    );
}

/// The corpus bug (govdocs 00339_005342 page 0): `/Decode [1 0]` on the
/// image XObject must invert CCITT polarity, turning this same
/// black-majority raw codestream into a white-majority image - a
/// mostly-white page with a small black mark - matching poppler.
/// Before the fix, `extract_image_from_xobject` never read `/Decode`
/// for the CCITT path, so this asserted black-majority (the bug).
#[test]
fn decode_1_0_inverts_to_white_majority() {
    let (white, black) = white_black_counts(&ccitt_xobject(Some([1, 0])));
    assert_eq!(white + black, 24);
    assert!(
        white > black,
        "expected white-majority under /Decode [1 0], got white={white} black={black}"
    );
    assert_eq!(black, 2, "exactly the 2-pixel notch should render black (the 'mark')");
}

/// `/Decode [0 1]` written out explicitly is the non-inverted default
/// and must behave identically to an absent `/Decode` entry.
#[test]
fn decode_0_1_is_a_no_op() {
    let (white, black) = white_black_counts(&ccitt_xobject(Some([0, 1])));
    assert_eq!((white, black), white_black_counts(&ccitt_xobject(None)));
}

#[test]
fn extracted_ccitt_data_contains_decoded_grayscale_samples() {
    let image =
        extract_image_from_xobject(None, &ccitt_xobject(None), None, None).expect("decode hand-built CCITT test image");

    assert_eq!(image.bits_per_component(), 8);
    assert!(image.ccitt_params().is_some(), "CCITT codec metadata must be preserved");
    match image.data() {
        ImageData::Raw { pixels, format } => {
            assert_eq!(*format, PixelFormat::Grayscale);
            assert_eq!(
                pixels.len(),
                24,
                "8 x 3 image must expose one byte per grayscale sample"
            );
            assert_eq!(pixels.iter().filter(|&&sample| sample == 0x00).count(), 22);
            assert_eq!(pixels.iter().filter(|&&sample| sample == 0xFF).count(), 2);
        }
        other => panic!("expected decoded raw grayscale samples, got {other:?}"),
    }
}
