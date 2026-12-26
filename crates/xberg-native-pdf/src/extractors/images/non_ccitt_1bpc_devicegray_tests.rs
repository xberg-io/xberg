use super::*;
use crate::object::Object;
use std::collections::HashMap;

/// 8x3 raw packed-bit image: rows 0-1 all-black, row 2 black with a
/// 2-pixel-wide white notch at columns 3-4 (mirrors the CCITT
/// polarity tests' pattern for an easy visual cross-check). Under the
/// default `/Decode [0 1]`, sample bit 0 -> black, bit 1 -> white.
fn black_majority_rows() -> [u8; 3] {
    [0x00, 0x00, 0x18]
}

/// Build a minimal 1-bit `/DeviceGray` image XObject wrapping
/// `black_majority_rows`, either uncompressed or FlateDecode-filtered,
/// with an optional `/Decode` override.
fn devicegray_1bpc_xobject(flate: bool, decode: Option<[i64; 2]>) -> Object {
    let raw: Vec<u8> = black_majority_rows().to_vec();
    let (filter, data) = if flate {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;
        use std::io::Write;
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw).expect("flate-compress test bitmap");
        (Some("FlateDecode"), encoder.finish().expect("finish flate stream"))
    } else {
        (None, raw)
    };

    let mut dict = HashMap::new();
    dict.insert("Subtype".to_string(), Object::Name("Image".to_string()));
    dict.insert("Width".to_string(), Object::Integer(8));
    dict.insert("Height".to_string(), Object::Integer(3));
    dict.insert("BitsPerComponent".to_string(), Object::Integer(1));
    dict.insert("ColorSpace".to_string(), Object::Name("DeviceGray".to_string()));
    if let Some(f) = filter {
        dict.insert("Filter".to_string(), Object::Name(f.to_string()));
    }
    if let Some([lo, hi]) = decode {
        dict.insert(
            "Decode".to_string(),
            Object::Array(vec![Object::Integer(lo), Object::Integer(hi)]),
        );
    }

    Object::Stream {
        dict,
        data: bytes::Bytes::from(data),
    }
}

fn white_black_counts(xobject: &Object) -> (u32, u32) {
    let img =
        extract_image_from_xobject(None, xobject, None, None).expect("decode hand-built non-CCITT 1bpc test image");
    let luma = img
        .to_dynamic_image()
        .expect("decode non-CCITT 1bpc test image pixels")
        .into_luma8();
    let white = luma.iter().filter(|&&v| v == 0xFF).count() as u32;
    let black = luma.iter().filter(|&&v| v == 0x00).count() as u32;
    (white, black)
}

/// Before the fix this failed outright (the CCITT decompressor
/// rejects raw packed bits as malformed input), not just mis-decoded.
#[test]
fn uncompressed_1bpc_devicegray_decodes_without_ccitt() {
    let (white, black) = white_black_counts(&devicegray_1bpc_xobject(false, None));
    assert_eq!(white + black, 24);
    assert_eq!(black, 22, "22 of 24 pixels are black per the hand-built bitmap");
    assert_eq!(white, 2, "the 2-pixel notch at row 2 cols 3-4 is white");
}

#[test]
fn flate_decoded_1bpc_devicegray_decodes_without_ccitt() {
    let (white, black) = white_black_counts(&devicegray_1bpc_xobject(true, None));
    assert_eq!(white + black, 24);
    assert_eq!(black, 22);
    assert_eq!(white, 2);
}

/// `/Decode [1 0]` inverts polarity for the non-CCITT path exactly
/// like it does for CCITT (ISO 32000-1 §8.9.5.2 Table 90) — the
/// bug's fallback path always produced a fully dropped image, so
/// there was no polarity to even get wrong before this fix.
#[test]
fn decode_1_0_inverts_polarity_on_non_ccitt_path() {
    let (white, black) = white_black_counts(&devicegray_1bpc_xobject(true, Some([1, 0])));
    assert_eq!(white + black, 24);
    assert_eq!(white, 22, "polarity inverted: majority is now white");
    assert_eq!(black, 2, "the notch is now the black pixels");
}

/// `/Width` and `/Height` are document-declared; the 1-bit `/DeviceGray`
/// unpacking branch used to allocate `Vec::with_capacity(width * height)`
/// with no overflow check or size cap. `u32::MAX x u32::MAX` doesn't
/// overflow the `usize` multiplication on a 64-bit target (the product
/// is still well under `usize::MAX`), so it reached
/// `Vec::with_capacity` with a byte count exceeding `isize::MAX`.
///
/// Before the fix: this panics with "capacity overflow" (raised by
/// `Vec`'s internal allocation-size check) instead of returning a
/// recoverable `Error`. After the fix, the checked-multiply + 256 MiB
/// cap rejects the request up front and returns `Err`.
#[test]
fn huge_declared_dimensions_are_rejected_without_allocating() {
    let img = PdfImage::new(
        u32::MAX,
        u32::MAX,
        ColorSpace::DeviceGray,
        1,
        ImageData::Raw {
            pixels: Vec::new(),
            format: PixelFormat::Grayscale,
        },
    );

    let result = img.to_dynamic_image();

    assert!(
        result.is_err(),
        "huge declared /Width x /Height must be rejected, not allocated"
    );
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("overflow") || err.contains("exceeds"),
        "expected an overflow/limit error, got: {err}"
    );
}
