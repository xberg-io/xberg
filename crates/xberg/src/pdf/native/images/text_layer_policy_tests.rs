//! Per-page embedded-image policy tests for pages with a usable native text layer (GH#4751).

use super::tests::{image_dict, painted_pdf};
use super::*;

fn rgb_image(width: u32, height: u32, seed: u8) -> Vec<u8> {
    (0..width * height * 3)
        .map(|index| ((index as u8).wrapping_mul(17).wrapping_add(seed)) % 251)
        .collect()
}

#[test]
fn skip_action_drops_every_image_on_the_page_without_decoding() {
    let image = image_dict(8, 4, "DeviceRGB", "");
    let pixels = rgb_image(8, 4, 3);
    let pdf = painted_pdf(b"q 80 0 0 40 0 0 cm /Im0 Do Q", "/Im0 5 0 R", &[(&image, &pixels)]);
    let mut doc = NativeDocument::open_bytes(&pdf).expect("open synthetic PDF");
    let actions = TextLayerImageActions::from([(1, TextLayerImageAction::Skip)]);

    let (images, warnings) = extract_images_with_data_and_text_layer_actions(
        &mut doc,
        false,
        None,
        None,
        &std::collections::HashMap::new(),
        &actions,
        usize::MAX,
    )
    .expect("extraction must not error");

    assert!(images.is_empty(), "skip page must produce no images or placeholders");
    assert!(warnings.is_empty(), "skipping is not a failure");
}

#[test]
fn downscale_action_resizes_oversized_images_on_the_page() {
    let image = image_dict(8, 4, "DeviceRGB", "");
    let pixels = rgb_image(8, 4, 5);
    let pdf = painted_pdf(b"q 80 0 0 40 0 0 cm /Im0 Do Q", "/Im0 5 0 R", &[(&image, &pixels)]);
    let mut doc = NativeDocument::open_bytes(&pdf).expect("open synthetic PDF");
    let actions = TextLayerImageActions::from([(1, TextLayerImageAction::Downscale(4))]);

    let (images, warnings) = extract_images_with_data_and_text_layer_actions(
        &mut doc,
        false,
        None,
        None,
        &std::collections::HashMap::new(),
        &actions,
        usize::MAX,
    )
    .expect("extraction must not error");

    assert!(warnings.is_empty(), "downscaling is not a failure: {warnings:?}");
    assert_eq!(images.len(), 1);
    assert_eq!((images[0].width, images[0].height), (Some(4), Some(2)));
    let decoded = image::load_from_memory(&images[0].data).expect("downscaled PNG must decode");
    assert_eq!((decoded.width(), decoded.height()), (4, 2));
}

#[test]
fn downscale_action_leaves_images_within_the_bound_unchanged() {
    let image = image_dict(8, 4, "DeviceRGB", "");
    let pixels = rgb_image(8, 4, 7);
    let pdf = painted_pdf(b"q 80 0 0 40 0 0 cm /Im0 Do Q", "/Im0 5 0 R", &[(&image, &pixels)]);
    let mut doc = NativeDocument::open_bytes(&pdf).expect("open synthetic PDF");
    let actions = TextLayerImageActions::from([(1, TextLayerImageAction::Downscale(32))]);

    let (images, _) = extract_images_with_data_and_text_layer_actions(
        &mut doc,
        false,
        None,
        None,
        &std::collections::HashMap::new(),
        &actions,
        usize::MAX,
    )
    .expect("extraction must not error");

    assert_eq!(images.len(), 1);
    assert_eq!((images[0].width, images[0].height), (Some(8), Some(4)));
    let decoded = image::load_from_memory(&images[0].data).expect("PNG must decode");
    assert_eq!((decoded.width(), decoded.height()), (8, 4));
}

#[test]
fn downscale_action_also_applies_to_capped_extraction_path() {
    let image = image_dict(8, 4, "DeviceRGB", "");
    let pixels = rgb_image(8, 4, 11);
    let pdf = painted_pdf(b"q 80 0 0 40 0 0 cm /Im0 Do Q", "/Im0 5 0 R", &[(&image, &pixels)]);
    let mut doc = NativeDocument::open_bytes(&pdf).expect("open synthetic PDF");
    let actions = TextLayerImageActions::from([(1, TextLayerImageAction::Downscale(4))]);

    let (images, _) = extract_images_with_data_and_text_layer_actions(
        &mut doc,
        false,
        Some(10),
        None,
        &std::collections::HashMap::new(),
        &actions,
        usize::MAX,
    )
    .expect("capped extraction must not error");

    assert_eq!(images.len(), 1);
    assert_eq!((images[0].width, images[0].height), (Some(4), Some(2)));
}

#[test]
fn downscale_action_resizes_composited_soft_mask_images() {
    let base = image_dict(8, 4, "DeviceRGB", "/SMask 6 0 R");
    let mask = image_dict(8, 4, "DeviceGray", "");
    let pixels = rgb_image(8, 4, 9);
    let alpha = (0..8 * 4).map(|index| (index * 7) as u8).collect::<Vec<_>>();
    let pdf = painted_pdf(
        b"q 80 0 0 40 0 0 cm /Im0 Do Q",
        "/Im0 5 0 R",
        &[(&base, &pixels), (&mask, &alpha)],
    );
    let mut doc = NativeDocument::open_bytes(&pdf).expect("open synthetic PDF");
    let actions = TextLayerImageActions::from([(1, TextLayerImageAction::Downscale(4))]);

    let (images, warnings) = extract_images_with_data_and_text_layer_actions(
        &mut doc,
        false,
        None,
        None,
        &std::collections::HashMap::new(),
        &actions,
        usize::MAX,
    )
    .expect("extraction must not error");

    assert!(
        warnings.is_empty(),
        "downscaling a soft-masked image is not a failure: {warnings:?}"
    );
    assert_eq!(images.len(), 1);
    assert_eq!((images[0].width, images[0].height), (Some(4), Some(2)));
    let decoded = image::load_from_memory(&images[0].data).expect("downscaled RGBA PNG must decode");
    assert_eq!(decoded.color(), image::ColorType::Rgba8);
    assert_eq!((decoded.width(), decoded.height()), (4, 2));
}

#[test]
fn skip_action_on_corrupt_handle_returns_before_decoding() {
    let image = image_dict(2, 2, "DeviceRGB", "");
    let pdf = painted_pdf(
        b"q 80 0 0 40 0 0 cm /Im0 Do Q",
        "/Im0 5 0 R",
        &[(&image, &[1, 2, 3, 4, 5])],
    );
    let actions = TextLayerImageActions::from([(1, TextLayerImageAction::Skip)]);

    let mut doc = NativeDocument::open_bytes(&pdf).expect("open synthetic PDF");
    let (images, warnings) = extract_images_with_data_and_text_layer_actions(
        &mut doc,
        false,
        None,
        None,
        &std::collections::HashMap::new(),
        &actions,
        usize::MAX,
    )
    .expect("skipping a corrupt image must not error");

    assert!(images.is_empty(), "the skipped page must yield no image");
    assert!(warnings.is_empty(), "skipping must not surface a decode warning");

    let mut unskipped = NativeDocument::open_bytes(&pdf).expect("open synthetic PDF");
    let (decoded, _) = extract_images_with_data_and_text_layer_actions(
        &mut unskipped,
        false,
        None,
        None,
        &std::collections::HashMap::new(),
        &TextLayerImageActions::new(),
        usize::MAX,
    )
    .expect("a corrupt image handle must not fail extraction");
    assert!(
        decoded.is_empty(),
        "fixture image must fail decoding without the skip action, proving the skip path avoided it"
    );
}
