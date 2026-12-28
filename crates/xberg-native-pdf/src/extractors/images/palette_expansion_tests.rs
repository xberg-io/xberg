use super::*;

fn jpx_xobject(color_space: Option<crate::object::Object>) -> crate::object::Object {
    use crate::object::Object;
    const PALETTE_CMYK_JP2: &[u8] = include_bytes!("../../../tests/fixtures/jpx/gh1885_palette_cmyk.jp2");
    let mut dict = std::collections::HashMap::new();
    dict.insert("Subtype".to_string(), Object::Name("Image".to_string()));
    dict.insert("Width".to_string(), Object::Integer(120));
    dict.insert("Height".to_string(), Object::Integer(40));
    // ISO 32000-1 Table 89: a JPXDecode image's /BitsPerComponent is ignored, so this stale
    // depth must not reach the extracted image. (GH#1901)
    dict.insert("BitsPerComponent".to_string(), Object::Integer(4));
    dict.insert("Filter".to_string(), Object::Name("JPXDecode".to_string()));
    if let Some(cs) = color_space {
        dict.insert("ColorSpace".to_string(), cs);
    }
    Object::Stream {
        dict,
        data: bytes::Bytes::from_static(PALETTE_CMYK_JP2),
    }
}

/// A lossy palette JPEG 2000 image that names no `/Indexed` decodes through the codestream's
/// own palette, clamped, to the same samples as the same palette given as an `/Indexed` lookup
/// in its base space. The samples stay in the palette's device space: a CMYK palette reports
/// CMYK, whether the dictionary declared `/DeviceCMYK` or named no space. (GH#1903)
#[test]
fn a_codestream_palette_without_indexed_keeps_the_palette_device_space() {
    use crate::object::Object;
    // The fixture's `pclr` entry `i` is CMYK `(0, 0, 0, 255 - i)`.
    let palette = (0..=255u8).rev().flat_map(|k| [0, 0, 0, k]).collect();
    let indexed = Object::Array(vec![
        Object::Name("Indexed".to_string()),
        Object::Name("DeviceCMYK".to_string()),
        Object::Integer(255),
        Object::String(palette),
    ]);
    let oracle = decode_indexed_image_in_base_space(None, &jpx_xobject(Some(indexed)), None, None)
        .expect("the /Indexed image")
        .expect("an /Indexed image has base-space samples");
    assert_eq!(oracle.components, 4, "the oracle is a CMYK lookup");
    for declared in [None, Some(Object::Name("DeviceCMYK".to_string()))] {
        let label = format!("{declared:?}");
        let image = extract_image_from_xobject(None, &jpx_xobject(declared), None, None)
            .unwrap_or_else(|e| panic!("{label}: the codestream palette must resolve: {e:?}"));
        let ImageData::Raw { pixels, format } = image.data() else {
            panic!("{label}: raw pixels expected");
        };
        assert_eq!(*format, PixelFormat::CMYK, "{label}");
        assert_eq!(
            *pixels, oracle.samples,
            "{label}: the samples must match the /Indexed lookup"
        );
        assert_eq!(*image.color_space(), ColorSpace::DeviceCMYK, "{label}");
        assert_eq!(image.bits_per_component(), 8, "{label}");
    }

    // A declared space the palette does not fit stays authoritative. ~keep
    let err = extract_image_from_xobject(
        None,
        &jpx_xobject(Some(Object::Name("DeviceRGB".to_string()))),
        None,
        None,
    )
    .expect_err("a four-column palette does not fit /DeviceRGB");
    assert!(
        format!("{err:?}").contains("codestream palette has 4 components, but /ColorSpace has 3"),
        "unexpected failure: {err:?}"
    );
}

/// An expanded `/Indexed` image reports the 8 bits per component its RGB samples have, not the
/// dictionary's packed index depth. (GH#1901)
#[test]
fn an_expanded_indexed_image_reports_8_bits_per_component() {
    use crate::object::Object;
    let mut dict = std::collections::HashMap::new();
    dict.insert("Subtype".to_string(), Object::Name("Image".to_string()));
    dict.insert("Width".to_string(), Object::Integer(2));
    dict.insert("Height".to_string(), Object::Integer(1));
    dict.insert("BitsPerComponent".to_string(), Object::Integer(4));
    dict.insert(
        "ColorSpace".to_string(),
        Object::Array(vec![
            Object::Name("Indexed".to_string()),
            Object::Name("DeviceRGB".to_string()),
            Object::Integer(1),
            Object::String(vec![255, 0, 0, 0, 0, 255]),
        ]),
    );
    let xobject = Object::Stream {
        dict,
        data: bytes::Bytes::from_static(&[0x01]),
    };
    let image = extract_image_from_xobject(None, &xobject, None, None).expect("a 4-bit indexed image");
    let ImageData::Raw { pixels, format } = image.data() else {
        panic!("raw pixels expected");
    };
    assert_eq!(
        (*format, pixels.as_slice()),
        (PixelFormat::RGB, &[255, 0, 0, 0, 0, 255][..])
    );
    assert_eq!(image.bits_per_component(), 8);
}

fn grey_jpx_xobject(
    codestream: &'static [u8],
    width: i64,
    height: i64,
    color_space: crate::object::Object,
) -> crate::object::Object {
    use crate::object::Object;
    let mut dict = std::collections::HashMap::new();
    dict.insert("Subtype".to_string(), Object::Name("Image".to_string()));
    dict.insert("Width".to_string(), Object::Integer(width));
    dict.insert("Height".to_string(), Object::Integer(height));
    dict.insert("ColorSpace".to_string(), color_space);
    dict.insert("Filter".to_string(), Object::Name("JPXDecode".to_string()));
    Object::Stream {
        dict,
        data: bytes::Bytes::from_static(codestream),
    }
}

/// Palette indices are not a quantity a lower resolution level may average, so an `/Indexed`
/// JPEG 2000 image decodes at the codestream's own size whatever the painted footprint.
#[test]
fn an_indexed_jpx_image_ignores_a_reduced_target() {
    use crate::object::Object;
    const SAMPLE_JP2: &[u8] = include_bytes!("../../../tests/fixtures/jpx/sample_gray.jp2");
    let palette = (0..=255u8).flat_map(|i| [i, i, i]).collect();
    let indexed = Object::Array(vec![
        Object::Name("Indexed".to_string()),
        Object::Name("DeviceRGB".to_string()),
        Object::Integer(255),
        Object::String(palette),
    ]);
    let xobject = grey_jpx_xobject(SAMPLE_JP2, 816, 1056, indexed);
    let image = extract_image_from_xobject_at(None, &xobject, None, None, Some((200, 260)))
        .expect("an /Indexed JPEG 2000 image");
    assert_eq!((image.width(), image.height()), (816, 1056));
}

/// A JPEG 2000 image with no palette reports the 8 bits per component its decoded samples have,
/// not a stale `/BitsPerComponent`, which ISO 32000-1 Table 89 says is ignored. (GH#1901)
#[test]
fn a_jpeg2000_image_reports_8_bits_per_component() {
    use crate::object::Object;
    const INDICES_GREY_JP2: &[u8] = include_bytes!("../../../tests/fixtures/jpx/gh1885_indices_grey.jp2");
    let mut dict = std::collections::HashMap::new();
    dict.insert("Subtype".to_string(), Object::Name("Image".to_string()));
    dict.insert("Width".to_string(), Object::Integer(120));
    dict.insert("Height".to_string(), Object::Integer(40));
    dict.insert("BitsPerComponent".to_string(), Object::Integer(4));
    dict.insert("ColorSpace".to_string(), Object::Name("DeviceGray".to_string()));
    dict.insert("Filter".to_string(), Object::Name("JPXDecode".to_string()));
    let xobject = Object::Stream {
        dict,
        data: bytes::Bytes::from_static(INDICES_GREY_JP2),
    };
    let image = extract_image_from_xobject(None, &xobject, None, None).expect("a greyscale JPEG 2000 image");
    let ImageData::Raw { pixels, format } = image.data() else {
        panic!("raw pixels expected");
    };
    assert_eq!((*format, pixels.len()), (PixelFormat::Grayscale, 120 * 40));
    assert_eq!(image.bits_per_component(), 8);
    assert!(
        image.samples_are_raw(),
        "the decoded samples are the image's own samples, so a colour-key /Mask still applies"
    );
}
