use super::*;

/// Thin wrapper around `re_encode` that supplies default `SvgOptions` when the
/// `svg` feature is active, so callers in this test module need not repeat the
/// cfg-gated argument at every call site.
fn re_encode_default(image: &mut ExtractedImage, target: ImageOutputFormat) -> Result<bool, EncodeWarning> {
    re_encode(
        image,
        target,
        &SecurityLimits::default(),
        #[cfg(feature = "svg")]
        &SvgOptions::default(),
    )
}

#[test]
fn reencode_honors_request_security_limit() {
    let original = make_png_bytes();
    let mut image = make_image(original.clone(), "png");
    let limits = SecurityLimits {
        max_content_size: 1_024,
        ..Default::default()
    };

    let result = re_encode(
        &mut image,
        ImageOutputFormat::Jpeg { quality: 85 },
        &limits,
        #[cfg(feature = "svg")]
        &SvgOptions::default(),
    );

    assert!(matches!(result, Err(EncodeWarning::EncodeFailed { .. })));
    assert_eq!(image.data, original, "a rejected re-encode must preserve source bytes");
}

/// Create a minimal valid 4×4 PNG image as `Bytes` for use in tests.
fn make_png_bytes() -> Bytes {
    let img = image::RgbImage::new(4, 4);
    let mut buf: Vec<u8> = Vec::new();
    DynamicImage::ImageRgb8(img)
        .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .expect("test PNG encode");
    Bytes::from(buf)
}

/// Create a minimal valid 4×4 JPEG image as `Bytes` for use in tests.
fn make_jpeg_bytes() -> Bytes {
    use image::codecs::jpeg::JpegEncoder;
    let img = image::RgbImage::new(4, 4);
    let mut buf: Vec<u8> = Vec::new();
    JpegEncoder::new_with_quality(&mut buf, 85)
        .encode_image(&DynamicImage::ImageRgb8(img))
        .expect("test JPEG encode");
    Bytes::from(buf)
}

/// Create a minimal `ExtractedImage` from raw bytes and a format string.
fn make_image(data: Bytes, format: &'static str) -> ExtractedImage {
    ExtractedImage {
        data,
        format: Cow::Borrowed(format),
        ..Default::default()
    }
}

#[test]
fn native_target_no_op() {
    let original_data = make_png_bytes();
    let mut image = make_image(original_data.clone(), "png");
    let result = re_encode_default(&mut image, ImageOutputFormat::Native);
    assert!(matches!(result, Ok(false)), "Native must return Ok(false)");
    assert_eq!(image.data, original_data, "bytes must be untouched");
    assert_eq!(image.format.as_ref(), "png", "format must be untouched");
}

#[test]
fn same_format_no_op() {
    let original_data = make_png_bytes();
    let mut image = make_image(original_data.clone(), "png");
    let result = re_encode_default(&mut image, ImageOutputFormat::Png);
    assert!(matches!(result, Ok(false)), "already-PNG → Png must return Ok(false)");
    assert_eq!(image.data, original_data, "bytes must be untouched");
}

#[test]
fn png_to_jpeg() {
    let mut image = make_image(make_png_bytes(), "png");
    let result = re_encode_default(&mut image, ImageOutputFormat::Jpeg { quality: 85 });
    assert!(
        matches!(result, Ok(true)),
        "png→jpeg must return Ok(true); got {result:?}"
    );
    assert_eq!(image.format.as_ref(), "jpeg");
    let guessed = image::guess_format(&image.data).expect("should detect valid JPEG");
    assert_eq!(guessed, ImageFormat::Jpeg);
}

#[test]
fn jpeg_to_png() {
    let mut image = make_image(make_jpeg_bytes(), "jpeg");
    let result = re_encode_default(&mut image, ImageOutputFormat::Png);
    assert!(
        matches!(result, Ok(true)),
        "jpeg→png must return Ok(true); got {result:?}"
    );
    assert_eq!(image.format.as_ref(), "png");
    let guessed = image::guess_format(&image.data).expect("should detect valid PNG");
    assert_eq!(guessed, ImageFormat::Png);
}

#[test]
fn png_to_webp() {
    let mut image = make_image(make_png_bytes(), "png");
    let result = re_encode_default(&mut image, ImageOutputFormat::Webp { quality: 80 });
    assert!(
        matches!(result, Ok(true)),
        "png→webp must return Ok(true); got {result:?}"
    );
    assert_eq!(image.format.as_ref(), "webp");
    let guessed = image::guess_format(&image.data).expect("should detect valid WebP");
    assert_eq!(guessed, ImageFormat::WebP);
}

/// Without `svg` feature: SVG is untranslatable → `Err(Undecodable)`.
/// With `svg` feature: SVG → PNG rasterizes successfully → `Ok(true)`.
#[test]
fn svg_to_png_behaviour() {
    let svg_bytes = Bytes::from_static(b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>");
    let original_data = svg_bytes.clone();
    let mut image = make_image(svg_bytes, "svg");
    let result = re_encode_default(&mut image, ImageOutputFormat::Png);
    #[cfg(not(feature = "svg"))]
    assert!(
        matches!(result, Err(EncodeWarning::Undecodable { ref source_format }) if source_format == "svg"),
        "svg (no svg feature) must return Err(Undecodable); got {result:?}",
    );
    #[cfg(not(feature = "svg"))]
    {
        assert_eq!(image.data, original_data);
        assert_eq!(image.format.as_ref(), "svg");
    }
    #[cfg(feature = "svg")]
    assert!(
        matches!(result, Ok(true)),
        "svg→png (svg feature) must return Ok(true); got {result:?}",
    );
    #[cfg(feature = "svg")]
    {
        assert_eq!(image.format.as_ref(), "png");
        let _ = original_data;
    }
}

#[test]
fn corrupt_png_decode_fails() {
    let corrupt = Bytes::from_static(b"\x89PNG\r\n\x1a\ncorrupt garbage bytes here");
    let original_data = corrupt.clone();
    let mut image = make_image(corrupt, "png");
    let result = re_encode_default(&mut image, ImageOutputFormat::Jpeg { quality: 85 });
    assert!(
        matches!(result, Err(EncodeWarning::DecodeFailed { ref source_format, .. }) if source_format == "png"),
        "corrupt PNG must return Err(DecodeFailed); got {result:?}",
    );
    assert_eq!(image.data, original_data, "bytes must be untouched on decode failure");
}

#[test]
fn should_reject_oversized_declared_dimensions_before_reencoding() {
    let oversized = crate::extraction::image_decode::bmp_with_declared_dimensions(6_000, 6_000);
    let mut image = make_image(Bytes::from(oversized), "bmp");

    let result = re_encode_default(&mut image, ImageOutputFormat::Png);

    assert!(
        matches!(result, Err(EncodeWarning::DecodeFailed { ref message, .. }) if message.contains("security_limits.max_content_size")),
        "oversized image must fail at the decoded-image budget; got {result:?}"
    );
}

#[test]
fn unknown_format_auto_detects() {
    let png_bytes = make_png_bytes();
    let mut image = make_image(png_bytes, "unknown");
    let result = re_encode_default(&mut image, ImageOutputFormat::Jpeg { quality: 85 });
    assert!(
        matches!(result, Ok(true)),
        "unknown-format valid PNG→jpeg must return Ok(true); got {result:?}"
    );
    assert_eq!(image.format.as_ref(), "jpeg");
}

#[test]
fn quality_out_of_range_clamps() {
    let mut image = make_image(make_png_bytes(), "png");
    let result = re_encode_default(&mut image, ImageOutputFormat::Jpeg { quality: 200 });
    assert!(
        matches!(result, Ok(true)),
        "quality 200 should clamp and encode; got {result:?}"
    );
    assert_eq!(image.format.as_ref(), "jpeg");
}

#[cfg(feature = "svg")]
#[test]
fn svg_sanitize_pass_on_native_target() {
    let svg_bytes = Bytes::from_static(b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>");
    let mut image = make_image(svg_bytes, "svg");
    let opts = SvgOptions {
        sanitize: true,
        render_dpi: 96.0,
    };
    let result = re_encode(&mut image, ImageOutputFormat::Native, &SecurityLimits::default(), &opts);
    assert!(
        matches!(result, Ok(true)),
        "SVG sanitize on Native must return Ok(true); got {result:?}"
    );
    assert_eq!(image.format.as_ref(), "svg", "format must remain 'svg'");
    std::str::from_utf8(&image.data).expect("sanitized SVG must be valid UTF-8");
}

#[cfg(feature = "svg")]
#[test]
fn svg_no_sanitize_native_is_noop() {
    let svg_bytes = Bytes::from_static(b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>");
    let original_data = svg_bytes.clone();
    let mut image = make_image(svg_bytes, "svg");
    let opts = SvgOptions {
        sanitize: false,
        render_dpi: 96.0,
    };
    let result = re_encode(&mut image, ImageOutputFormat::Native, &SecurityLimits::default(), &opts);
    assert!(
        matches!(result, Ok(false)),
        "SVG no-sanitize on Native must return Ok(false); got {result:?}"
    );
    assert_eq!(image.data, original_data);
}

#[cfg(feature = "svg")]
#[test]
fn svg_to_svg_sanitize_roundtrip() {
    let svg_bytes = Bytes::from_static(b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>");
    let mut image = make_image(svg_bytes, "svg");
    let result = re_encode(
        &mut image,
        ImageOutputFormat::Svg,
        &SecurityLimits::default(),
        &SvgOptions::default(),
    );
    assert!(
        matches!(result, Ok(true)),
        "svg→svg must return Ok(true); got {result:?}"
    );
    assert_eq!(image.format.as_ref(), "svg");
    std::str::from_utf8(&image.data).expect("output must be valid UTF-8");
}

#[cfg(feature = "svg")]
#[test]
fn raster_to_svg_returns_unsupported_direction() {
    let mut image = make_image(make_png_bytes(), "png");
    let result = re_encode(
        &mut image,
        ImageOutputFormat::Svg,
        &SecurityLimits::default(),
        &SvgOptions::default(),
    );
    assert!(
        matches!(result, Err(EncodeWarning::UnsupportedDirection { ref from_format, to_format: "svg" }) if from_format == "png"),
        "png→svg must return Err(UnsupportedDirection); got {result:?}",
    );
    let guessed = image::guess_format(&image.data).expect("data must still be valid PNG");
    assert_eq!(guessed, ImageFormat::Png);
}

#[cfg(feature = "svg")]
#[test]
fn svg_to_jpeg_rasterizes() {
    let svg_bytes = Bytes::from_static(b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>");
    let mut image = make_image(svg_bytes, "svg");
    let result = re_encode(
        &mut image,
        ImageOutputFormat::Jpeg { quality: 85 },
        &SecurityLimits::default(),
        &SvgOptions::default(),
    );
    assert!(
        matches!(result, Ok(true)),
        "svg→jpeg must return Ok(true); got {result:?}"
    );
    assert_eq!(image.format.as_ref(), "jpeg");
    let guessed = image::guess_format(&image.data).expect("output must be valid JPEG");
    assert_eq!(guessed, ImageFormat::Jpeg);
}

/// HEIF output comes from heifer's pure-Rust encoder, so every build writes HEIF; its container
/// is read back for the primary image size.
#[cfg(feature = "heic")]
#[test]
fn png_to_heif_round_trip() {
    let mut image = make_image(make_png_bytes(), "png");
    let result = re_encode_default(&mut image, ImageOutputFormat::Heif { quality: 80 });
    assert!(
        matches!(result, Ok(true)),
        "png→heif must return Ok(true); got {result:?}"
    );
    assert_eq!(image.format.as_ref(), "heif");
    let info = heifer::read_info(&image.data).expect("output should be valid HEIF");
    assert_eq!((info.width, info.height), (4, 4));
}

/// A HEIF written by heifer decodes back through the re-encode path to the same size, with
/// every sample close to the source: a quality-100 HEVC round trip of a flat image.
#[cfg(feature = "heic")]
#[test]
fn heif_output_decodes_back_through_heifer() {
    let source = image::RgbaImage::from_pixel(64, 48, image::Rgba([200, 120, 40, 255]));
    let encoded = encode_heif(&DynamicImage::ImageRgba8(source.clone()), 100).expect("encode HEIF");
    let decoded = decode_heic(&encoded, "heif", &SecurityLimits::default()).expect("decode HEIF");
    let decoded = decoded.to_rgba8();
    assert_eq!(decoded.dimensions(), (64, 48));
    let worst = decoded
        .as_raw()
        .iter()
        .zip(source.as_raw())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(
        worst <= 3,
        "largest sample difference after a quality-100 round trip: {worst}"
    );
}

/// HEIC and AVIF sources decode through heifer.
#[cfg(feature = "heic")]
#[test]
fn heic_and_avif_sources_route_to_heifer() {
    let limits = SecurityLimits::default();
    for (name, format) in [("images/test.heic", "heic"), ("images/test.avif", "avif")] {
        let Some(bytes) = crate::utils::read_test_fixture(name) else {
            continue;
        };
        let decoded = decode_heic(&bytes, format, &limits)
            .expect("decode the fixture")
            .to_rgba8();
        let expected =
            heifer::decode_srgb_rgba8(&bytes, &heifer::Options::default()).expect("heifer decodes the fixture");
        assert_eq!(decoded.as_raw(), &expected.data, "{name} must be heifer's pixels");
    }
}

#[cfg(feature = "heic")]
#[test]
fn heif_same_format_no_op() {
    let mut image = make_image(Bytes::from_static(b"placeholder"), "heif");
    let result = re_encode_default(&mut image, ImageOutputFormat::Heif { quality: 80 });
    assert!(matches!(result, Ok(false)), "heif→heif must return Ok(false)");
}

#[cfg(feature = "heic")]
#[test]
fn heic_format_string_matches() {
    let mut image = make_image(Bytes::from_static(b"placeholder"), "heic");
    let result = re_encode_default(&mut image, ImageOutputFormat::Heif { quality: 80 });
    assert!(matches!(result, Ok(false)), "heic→Heif must return Ok(false)");
}

#[cfg(feature = "heic")]
#[test]
fn should_reject_oversized_heic_dimensions_before_reencoding_decode() {
    let error = validate_heic_decode_budget(6_000, 6_000, "heic", 0, &SecurityLimits::default())
        .expect_err("oversized HEIC must fail at the decoded-image budget");

    assert!(
        matches!(error, EncodeWarning::DecodeFailed { ref message, .. } if message.contains("security_limits.max_content_size")),
        "unexpected error: {error}"
    );
}

/// JPEG flattens an alpha image before encoding, so the peak estimate includes that copy.
#[test]
fn jpeg_reencode_peak_includes_the_flatten_copy_for_alpha_images() {
    let alpha = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 0, 0])));
    let opaque = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2, 2, image::Rgb([0, 0, 0])));
    // Fixed overhead plus the alpha image's 16 live bytes and 4 * 3 encode bytes, the peak
    // without the flatten copy: opaque fits, and alpha fits only if the flatten copy is ignored.
    let without_flatten = ENCODE_FIXED_OVERHEAD_BYTES + 2 * 2 * (4 + 3);
    let limits = SecurityLimits {
        max_content_size: usize::try_from(without_flatten).unwrap(),
        ..Default::default()
    };

    validate_reencode_peak(&opaque, ImageOutputFormat::Jpeg { quality: 85 }, 0, &limits)
        .expect("opaque RGB JPEG needs only the encode buffer");
    let error = validate_reencode_peak(&alpha, ImageOutputFormat::Jpeg { quality: 85 }, 0, &limits)
        .expect_err("alpha JPEG must also charge the flatten copy");
    assert!(matches!(error, EncodeWarning::EncodeFailed { .. }));
}

/// A flat color layer whose shape lives only in the alpha channel must survive JPEG, which has none.
#[test]
fn jpeg_reencode_composites_alpha_onto_a_contrasting_background() {
    for (ink, background) in [(0u8, 255u8), (255, 0)] {
        let shaped = image::RgbaImage::from_fn(16, 8, |x, _| image::Rgba([ink, ink, ink, if x < 8 { 255 } else { 0 }]));
        let mut png = Vec::new();
        shaped
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .expect("encode PNG");
        let mut image = make_image(Bytes::from(png), "png");

        re_encode_default(&mut image, ImageOutputFormat::Jpeg { quality: 95 }).expect("re-encode to JPEG");

        let decoded = image::load_from_memory(&image.data).expect("decode JPEG").into_luma8();
        assert!(decoded.get_pixel(2, 4)[0].abs_diff(ink) < 8);
        assert!(decoded.get_pixel(13, 4)[0].abs_diff(background) < 8);
    }
}

#[cfg(feature = "svg")]
#[test]
fn should_refuse_svg_that_is_compressed_or_nested_past_the_limit() {
    let nested = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\">{}{}</svg>",
        "<g>".repeat(200),
        "</g>".repeat(200)
    );
    let cases = [
        (nested.into_bytes(), "SVG elements are nested too deeply"),
        (vec![0x1f, 0x8b, 0x08, 0x00], "compressed SVG input is not supported"),
    ];
    for (data, expected) in cases {
        for target in [ImageOutputFormat::Svg, ImageOutputFormat::Png] {
            let mut image = make_image(Bytes::from(data.clone()), "svg");
            let result = re_encode_default(&mut image, target);
            assert!(
                matches!(result, Err(EncodeWarning::DecodeFailed { ref message, .. }) if message == expected),
                "expected {expected:?}; got {result:?}"
            );
            assert_eq!(image.data.as_ref(), data.as_slice());
        }
    }
}

/// A JPEG stored 4 by 2 whose EXIF orientation (6) says to turn it a quarter clockwise.
fn make_turned_jpeg_bytes() -> Bytes {
    let mut jpeg: Vec<u8> = Vec::new();
    DynamicImage::ImageRgb8(image::RgbImage::new(4, 2))
        .write_to(&mut Cursor::new(&mut jpeg), ImageFormat::Jpeg)
        .expect("test JPEG encode");
    let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0".to_vec();
    exif.extend_from_slice(b"\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0");
    let length = u16::try_from(exif.len() + 2).expect("a short segment").to_be_bytes();
    let segment = [&[0xFF, 0xE1][..], &length, &exif].concat();
    jpeg.splice(2..2, segment);
    Bytes::from(jpeg)
}

#[test]
fn a_re_encoded_image_is_turned_as_its_exif_orientation_says() {
    let mut image = make_image(make_turned_jpeg_bytes(), "jpeg");
    image.width = Some(4);
    image.height = Some(2);

    re_encode_default(&mut image, ImageOutputFormat::Png).expect("re-encode");

    let encoded = image::load_from_memory(&image.data).expect("PNG");
    assert_eq!((encoded.width(), encoded.height()), (2, 4));
    assert_eq!((image.width, image.height), (Some(2), Some(4)));
}

#[test]
fn re_encoding_keeps_a_recorded_size_that_is_not_the_pixel_size() {
    let mut image = make_image(make_turned_jpeg_bytes(), "jpeg");
    image.width = Some(40);
    image.height = Some(20);

    re_encode_default(&mut image, ImageOutputFormat::Png).expect("re-encode");

    assert_eq!((image.width, image.height), (Some(40), Some(20)));
}
