use super::*;

fn tilted_text_page(degrees: f32) -> Vec<u8> {
    let (width, height) = (800usize, 600usize);
    let slope = degrees.to_radians().tan();
    let mut rgb = vec![255u8; width * height * 3];
    for y in 0..height {
        for x in 0..width {
            let line_y = y as f32 - x as f32 * slope;
            let in_line = line_y >= 0.0 && (line_y as usize) % 40 < 10;
            if in_line && x % 30 < 22 {
                let at = (y * width + x) * 3;
                rgb[at..at + 3].fill(0);
            }
        }
    }
    rgb
}

fn skew_after_default_preprocessing(degrees: f32) -> f32 {
    let rgb = tilted_text_page(degrees);
    let processed = preprocess_pix(
        Pix::from_raw_rgb(&rgb, 800, 600).unwrap(),
        &ImagePreprocessingConfig::default(),
    )
    .unwrap();
    processed.find_skew().expect("synthetic page has a measurable skew").0
}

/// Sub-half-degree skew is left alone rather than resampled: a false tiny angle on a page with
/// mixed text directions must not alter glyphs (GH#5148). ~keep
#[test]
fn should_leave_a_sub_half_degree_skew_unrotated() {
    let rgb = tilted_text_page(0.3);
    let pix = || Pix::from_raw_rgb(&rgb, 800, 600).unwrap();
    let kept = preprocess_pix(
        pix(),
        &ImagePreprocessingConfig {
            deskew: false,
            ..Default::default()
        },
    )
    .unwrap();
    let default = preprocess_pix(pix(), &ImagePreprocessingConfig::default()).unwrap();
    assert_eq!(
        default.binary_bytes().unwrap(),
        kept.binary_bytes().unwrap(),
        "a 0.3 degree tilt must not be resampled by deskew"
    );
}

#[test]
fn should_rotate_a_slightly_tilted_page_upright_by_deskew() {
    let upright = skew_after_default_preprocessing(0.0);
    assert!(
        upright.abs() < 0.2,
        "the synthetic page must read as upright, got {upright}"
    );
    let skew = skew_after_default_preprocessing(0.7);
    assert!(skew.abs() < 0.2, "a 0.7 degree tilt must be corrected, got {skew}");
}

#[test]
fn should_rotate_a_visibly_tilted_page_upright_with_deskew() {
    let skew = skew_after_default_preprocessing(3.0);
    assert!(skew.abs() < 1.0, "a 3 degree tilt must be corrected, got {skew}");
}
