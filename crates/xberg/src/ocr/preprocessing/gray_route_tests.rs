use super::*;

fn contrast_config(invert_colors: bool) -> ImagePreprocessingConfig {
    ImagePreprocessingConfig {
        binarization_method: "none".to_owned(),
        contrast_enhance: true,
        deskew: false,
        denoise: false,
        normalize_shaded_rows: false,
        invert_colors,
        ..Default::default()
    }
}

/// Gray text-like strokes over a gradient, 160x120.
fn gray_page(dark_background: bool) -> Vec<u8> {
    let mut rgb = Vec::new();
    for y in 0..120u32 {
        for x in 0..160u32 {
            let ink = (x / 6 + y / 5) % 4 == 0 && (x % 6) < 3;
            let base = 150 + (x / 4) as u8;
            let value = if ink { 40 + (y % 7) as u8 } else { base };
            let value = if dark_background { 255 - value } else { value };
            rgb.extend([value; 3]);
        }
    }
    rgb
}

#[test]
fn gray_route_is_pixel_identical_to_the_colour_path_for_gray_input() {
    for (dark, invert) in [(false, false), (true, false), (false, true)] {
        let rgb = gray_page(dark);
        assert!(rgb_is_gray(&rgb));
        let config = contrast_config(invert);
        let coloured = preprocess_pix(Pix::from_raw_rgb(&rgb, 160, 120).unwrap(), &config).expect("colour path");
        let mut owned = rgb.clone();
        let gray = preprocess_gray_contrast(&mut owned, 160, 120, &config).expect("gray route");
        assert!(owned.is_empty(), "the RGB is freed");
        assert_eq!(
            gray.grayscale_bytes().unwrap(),
            coloured.grayscale_bytes().unwrap(),
            "dark={dark} invert={invert}"
        );
    }
}

fn pixels(pix: &Pix) -> (i32, i32, i32, Vec<u8>) {
    let bytes = if pix.depth() == 1 {
        pix.binary_bytes().unwrap()
    } else {
        pix.grayscale_bytes().unwrap()
    };
    (pix.width(), pix.height(), pix.depth(), bytes)
}

/// Coloured strokes over a tinted gradient, 160x120.
fn colour_page() -> Vec<u8> {
    let mut rgb = Vec::new();
    for y in 0..120u32 {
        for x in 0..160u32 {
            let ink = (x / 6 + y / 5) % 4 == 0 && (x % 6) < 3;
            let base = 150 + (x / 4) as u8;
            rgb.extend(if ink {
                [30 + (y % 7) as u8, 60, 140 - (x % 9) as u8]
            } else {
                [base, base.saturating_add(20), base.saturating_sub(35)]
            });
        }
    }
    rgb
}

#[test]
fn preprocess_rgb_equals_preprocess_pix_of_the_colour_raster_for_every_policy() {
    let rgb = colour_page();
    assert!(!rgb_is_gray(&rgb));
    let policies = [
        ImagePreprocessingConfig::default(),
        ImagePreprocessingConfig {
            binarization_method: "adaptive".to_owned(),
            deskew: false,
            ..Default::default()
        },
        ImagePreprocessingConfig {
            binarization_method: "sauvola".to_owned(),
            contrast_enhance: true,
            denoise: true,
            ..Default::default()
        },
        ImagePreprocessingConfig {
            normalize_shaded_rows: true,
            invert_colors: true,
            ..Default::default()
        },
        ImagePreprocessingConfig {
            contrast_enhance: false,
            ..contrast_config(false)
        },
        contrast_config(false),
    ];
    for config in &policies {
        let expected = preprocess_pix(Pix::from_raw_rgb(&rgb, 160, 120).unwrap(), config).expect("32 bpp path");
        let actual = preprocess_rgb(&rgb, 160, 120, config).expect("rgb path");
        assert_eq!(pixels(&actual), pixels(&expected), "{config:?}");
        assert_eq!(actual.get_resolution().unwrap(), expected.get_resolution().unwrap());
    }
}

#[test]
fn preprocess_rgb_rejects_an_invalid_policy_like_preprocess_pix() {
    let config = ImagePreprocessingConfig {
        binarization_method: "unknown".to_owned(),
        ..Default::default()
    };
    let rgb = colour_page();
    let expected = preprocess_pix(Pix::from_raw_rgb(&rgb, 160, 120).unwrap(), &config).unwrap_err();
    let actual = preprocess_rgb(&rgb, 160, 120, &config).unwrap_err();
    assert_eq!(actual.to_string(), expected.to_string());
}

#[test]
fn a_tinted_raster_is_not_gray_and_keeps_the_colour_path() {
    let mut rgb = gray_page(false);
    rgb[1] = rgb[1].wrapping_add(1);
    assert!(!rgb_is_gray(&rgb));
}

#[test]
fn a_raster_differing_from_gray_only_in_blue_is_not_gray() {
    let mut rgb = gray_page(false);
    assert!(rgb_is_gray(&rgb));
    let last = rgb.len() - 1;
    rgb[last] = rgb[last].wrapping_add(1);
    assert_eq!(rgb[last - 2], rgb[last - 1]);
    assert!(!rgb_is_gray(&rgb));
}

#[test]
fn a_failed_step_keeps_the_best_raster_already_built() {
    let rgb = gray_page(false);
    let plane: Vec<u8> = rgb.as_chunks::<3>().0.iter().map(|pixel| pixel[0]).collect();
    let build = || Pix::from_grayscale_bytes(&plane, 160, 120).unwrap();
    let failing = || -> xberg_tesseract::Result<Pix> { Err(xberg_tesseract::TesseractError::NullPointerError) };
    let kept = enhance_gray_steps(build(), false, |_| failing(), |_| failing());
    assert_eq!(
        kept.grayscale_bytes().unwrap(),
        plane,
        "both steps failed: the gray Pix survives"
    );
    let normalized = build().background_normalize().unwrap().grayscale_bytes().unwrap();
    let after_sharpen_failure = enhance_gray_steps(build(), false, Pix::background_normalize, |_| failing());
    assert_eq!(after_sharpen_failure.grayscale_bytes().unwrap(), normalized);
    assert_ne!(normalized, plane, "the fixture must exercise normalization");
}

#[test]
fn faint_scan_abstention_preserves_the_ordinary_otsu_raster() {
    let options = ImagePreprocessingConfig {
        deskew: false,
        ..Default::default()
    };
    for background in [0_u8, 255] {
        let mut rgb = vec![background; 200 * 100 * 3];
        for pixel in rgb[..200 * 3].as_chunks_mut::<3>().0 {
            pixel.fill(255 - background);
        }
        let baseline = preprocess_rgb(&rgb, 200, 100, &options).expect("baseline");
        let (actual, failed) =
            preprocess_rgb_with_faint_strokes(&rgb, 200, 100, &options, 150).expect("optional preprocessing");
        assert!(!failed);
        assert_eq!(
            actual.binary_bytes().expect("actual"),
            baseline.binary_bytes().expect("baseline")
        );
        assert_eq!(
            actual.get_resolution().expect("actual"),
            baseline.get_resolution().expect("baseline")
        );
    }
}
