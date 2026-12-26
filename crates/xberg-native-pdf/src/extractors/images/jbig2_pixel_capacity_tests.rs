use super::{checked_jbig2_pixel_capacity, decode_jbig2_image};

#[test]
fn should_accept_an_ordinary_scanned_page_size() {
    // A typical 300 DPI US Letter scan: well under the 256 MiB cap. ~keep
    let capacity = checked_jbig2_pixel_capacity(2550, 3300).expect("an ordinary page size must not be rejected");

    assert_eq!(capacity, 2550 * 3300);
}

#[test]
fn should_reject_dimensions_whose_pixel_count_exceeds_the_guard_cap() {
    // 20_000 x 20_000 = 400_000_000 pixel bytes, over the 256 MiB (268_435_456
    // byte) cap; the tiny declared codestream size this stands in for is
    // exactly the shape a hostile JBIG2 XObject uses. ~keep
    let result = checked_jbig2_pixel_capacity(20_000, 20_000);

    assert!(result.is_err(), "oversized JBIG2 image must be rejected, not decoded");
}

#[test]
fn should_reject_a_codestream_page_larger_than_its_tiny_dictionary() {
    let mut page_info = Vec::new();
    page_info.extend_from_slice(&20_000u32.to_be_bytes());
    page_info.extend_from_slice(&16_000u32.to_be_bytes());
    page_info.extend_from_slice(&[0u8; 8]);
    page_info.push(0);
    page_info.extend_from_slice(&[0u8; 2]);
    let mut codestream = Vec::new();
    codestream.extend_from_slice(&1u32.to_be_bytes());
    codestream.push(48);
    codestream.push(0);
    codestream.push(1);
    codestream.extend_from_slice(&(page_info.len() as u32).to_be_bytes());
    codestream.extend_from_slice(&page_info);

    let dict = std::collections::HashMap::new();
    let xobject = crate::object::Object::Stream {
        dict: dict.clone(),
        data: bytes::Bytes::from(codestream),
    };

    let result = decode_jbig2_image(&xobject, None, &dict, None, 8, 8);

    // The page-information bound must reject the page before any pixel is decoded; the
    // collector's own overflow error would mean the whole 320 Mpixel page was walked first.
    let message = match result {
        Err(error) => error.to_string(),
        Ok(_) => panic!("320 Mpixel codestream page decoded against an 8x8 dictionary"),
    };
    assert!(
        message.contains("width=20000, height=16000"),
        "rejected by something other than the page-size bound: {message}"
    );
}

#[test]
fn should_reject_dimensions_whose_product_overflows_usize() {
    let result = checked_jbig2_pixel_capacity(u32::MAX, u32::MAX);

    assert!(
        result.is_err(),
        "overflowing width * height must be rejected, not panic"
    );
}
