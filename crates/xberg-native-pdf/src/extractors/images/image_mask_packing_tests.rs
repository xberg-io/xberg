use super::pack_image_mask_rows;

const INK: u8 = 0;
const BACKGROUND: u8 = 255;

#[test]
fn should_clear_the_bit_for_ink_and_set_it_for_background() {
    let pixels = [
        INK, BACKGROUND, INK, BACKGROUND, BACKGROUND, BACKGROUND, BACKGROUND, BACKGROUND,
    ];

    let packed = pack_image_mask_rows(&pixels, 8, 1).expect("decode within the guard cap must not error");

    // MSB-first: bit 7 is x=0. Ink clears, background sets => 0b0101_1111. ~keep
    assert_eq!(packed, vec![0b0101_1111]);
}

#[test]
fn should_start_each_row_on_its_own_byte_boundary() {
    // 9 px wide => 2 bytes per row. Row 1 must start at byte 2, not bit 9, or every
    // row after the first is shifted and the mask renders as diagonal noise.
    // Row 0 all ink, row 1 all background. ~keep
    let pixels = [[INK; 9], [BACKGROUND; 9]].concat();

    let packed = pack_image_mask_rows(&pixels, 9, 2).expect("decode within the guard cap must not error");

    assert_eq!(packed.len(), 4, "2 rows x 2 bytes");
    assert_eq!(packed[0], 0b0000_0000, "row 0 px 0-7: ink");
    // The 7 trailing bits of each row are padding. The stencil consumer iterates
    // `0..width` and never reads them, so their value is don't-care; they are left
    // at the zero-initialised value rather than being written. ~keep
    assert_eq!(packed[1], 0b0000_0000, "row 0 px 8 ink + 7 untouched pad bits");
    assert_eq!(packed[2], 0b1111_1111, "row 1 px 0-7: background");
    assert_eq!(packed[3], 0b1000_0000, "row 1 px 8 background + 7 pad bits");
}

#[test]
fn should_treat_a_short_decode_as_background_rather_than_ink() {
    // A truncated decode must never paint: an unpainted region is recoverable,
    // spurious ink over the page is not. ~keep
    let pixels = [INK, INK];

    let packed = pack_image_mask_rows(&pixels, 8, 1).expect("decode within the guard cap must not error");

    assert_eq!(packed, vec![0b0011_1111], "only the 2 decoded pixels are ink");
}

#[test]
fn should_treat_mid_gray_at_the_threshold_as_background() {
    // The predicate is `>= 128`; 127 is ink, 128 is background. ~keep
    let pixels = [127, 128, 127, 128, 128, 128, 128, 128];

    let packed = pack_image_mask_rows(&pixels, 8, 1).expect("decode within the guard cap must not error");

    assert_eq!(packed, vec![0b0101_1111]);
}

#[test]
fn should_produce_a_fully_set_buffer_when_every_pixel_is_background() {
    // The blank-page shape: nothing paints, which is exactly what a dropped mask
    // used to look like. Distinguishing this from ink is the whole point. ~keep
    let packed = pack_image_mask_rows(&[BACKGROUND; 16], 16, 1).expect("decode within the guard cap must not error");

    assert_eq!(packed, vec![0xFF, 0xFF]);
}

#[test]
fn should_produce_a_fully_cleared_buffer_when_every_pixel_is_ink() {
    let packed = pack_image_mask_rows(&[INK; 16], 16, 1).expect("decode within the guard cap must not error");

    assert_eq!(packed, vec![0x00, 0x00]);
}

#[test]
fn should_reject_dimensions_whose_packed_size_exceeds_the_guard_cap() {
    // 100_000 x 100_000 packs to ~1.16 GiB, comfortably over the 256 MiB
    // cap, and the source pixel slice is empty — proving the guard
    // triggers before any pixel is read, not merely after a slow scan. ~keep
    let result = pack_image_mask_rows(&[], 100_000, 100_000);

    assert!(result.is_err(), "oversized ImageMask must be rejected, not decoded");
}

#[test]
fn should_reject_dimensions_whose_row_byte_product_overflows_usize() {
    let result = pack_image_mask_rows(&[], u32::MAX, u32::MAX);

    assert!(
        result.is_err(),
        "overflowing row_bytes * height must be rejected, not panic"
    );
}
