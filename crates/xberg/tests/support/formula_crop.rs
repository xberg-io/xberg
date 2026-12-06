use image::{Rgb, RgbImage};

/// Render a crude "E=mc2" into a white canvas without any font machinery:
/// the model only needs plausible dark-on-light glyph shapes to exercise the
/// full pipeline; exact recognition quality is asserted loosely.
pub(crate) fn render_test_formula() -> RgbImage {
    let mut img = RgbImage::from_pixel(220, 64, Rgb([255, 255, 255]));
    let black = Rgb([0, 0, 0]);
    // E
    for y in 16..48 {
        img.put_pixel(20, y, black);
        img.put_pixel(21, y, black);
    }
    for x in 20..40 {
        for y in [16u32, 31, 47] {
            img.put_pixel(x, y, black);
        }
    }
    // =
    for x in 52..76 {
        for y in [26u32, 27, 36, 37] {
            img.put_pixel(x, y, black);
        }
    }
    // m (two arches, simplified as three verticals + top bar)
    for y in 24..48 {
        for x in [88u32, 89, 100, 101, 112, 113] {
            img.put_pixel(x, y, black);
        }
    }
    for x in 88..114 {
        img.put_pixel(x, 24, black);
        img.put_pixel(x, 25, black);
    }
    // c
    for y in 26..46 {
        img.put_pixel(126, y, black);
        img.put_pixel(127, y, black);
    }
    for x in 126..144 {
        for y in [26u32, 27, 44, 45] {
            img.put_pixel(x, y, black);
        }
    }
    // 2 (superscript block)
    for x in 150..166 {
        for y in [12u32, 13, 22, 23, 32, 33] {
            img.put_pixel(x, y, black);
        }
    }
    for y in 13..23 {
        img.put_pixel(164, y, black);
    }
    for y in 22..33 {
        img.put_pixel(150, y, black);
    }
    img
}
