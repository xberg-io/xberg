//! JP2/J2K decode-path tests for the image extraction module, split out of `image.rs`
//! to keep that file under the line-count limit.

use super::*;

#[test]
fn jp2_peak_counts_encoded_input_between_old_and_new_thresholds() {
    let peak = jp2_peak_live_bytes(10, 10, 1, false, 100).expect("valid JP2 peak");
    let limits = SecurityLimits {
        max_content_size: 450,
        ..Default::default()
    };

    let error = ImageDecodeBudget::from_security_limits(&limits)
        .validate(10, 10, peak)
        .expect_err("encoded JP2 bytes must remain live alongside gray-to-RGB conversion");

    assert!(matches!(error, XbergError::Validation { .. }));
}

#[test]
fn jbig2_peaks_count_encoded_input_and_gray_to_rgb_conversion() {
    let decode_peak = jbig2_gray_peak_live_bytes(10, 10, 100).expect("valid JBIG2 decode peak");
    let conversion_peak = jbig2_rgb_peak_live_bytes(10, 10, 100).expect("valid JBIG2 RGB peak");

    // 100 encoded bytes, ten packed rows of one 32-bit word, and 100 grayscale bytes.
    assert_eq!(decode_peak, 240);
    assert_eq!(conversion_peak, 500);
    let limits = SecurityLimits {
        max_content_size: 450,
        ..Default::default()
    };
    let error = ImageDecodeBudget::from_security_limits(&limits)
        .validate(10, 10, conversion_peak)
        .expect_err("encoded JBIG2, gray pixels, and RGB pixels must be live together");
    assert!(matches!(error, XbergError::Validation { .. }));
}

#[test]
fn test_decode_jp2_to_rgb() {
    let Some(bytes) = crate::utils::read_test_fixture("images/rust-logo-512x512-blk.jp2") else {
        return;
    };
    let rgb = decode_jp2_to_rgb(&bytes).expect("Should decode JP2 to RGB");
    assert_eq!(rgb.width(), 512);
    assert_eq!(rgb.height(), 512);
}

#[test]
fn test_is_j2k() {
    assert!(!is_j2k(&[]));
    assert!(!is_j2k(&[0xFF]));
    assert!(is_j2k(&[0xFF, 0x4F, 0xFF, 0x51, 0x00]));
    assert!(!is_j2k(&[0xFF, 0x4F, 0x00, 0x51]));
}

#[test]
fn test_jbig2_magic_detection() {
    assert!(is_jbig2(&[0x97, 0x4A, 0x42, 0x32, 0x0D, 0x0A, 0x1A, 0x0A, 0x01]));
    assert!(!is_jbig2(&[0x89, 0x50, 0x4E, 0x47]));
    assert!(!is_jbig2(&[]));
    assert!(!is_jbig2(&[0x97, 0x4A]));
}

const JBIG2_PAGE: &[u8] = include_bytes!("../../../tests/fixtures/jbig2/two-lines.jb2");

#[test]
fn jbig2_metadata_is_read_with_and_without_a_pixel_decode() {
    let limits = SecurityLimits::default();
    for metadata in [
        extract_image_metadata_for_processing(JBIG2_PAGE, &limits, |_, _| true).expect("header metadata"),
        extract_image_metadata_with_security_limits(JBIG2_PAGE, &limits).expect("validated metadata"),
    ] {
        assert_eq!((metadata.width, metadata.height), (900, 300));
        assert_eq!(metadata.format, "JBIG2");
    }
}

#[test]
fn jbig2_metadata_respects_the_decode_limit() {
    let limits = SecurityLimits {
        max_content_size: 900 * 300,
        ..Default::default()
    };
    for result in [
        extract_image_metadata_for_processing(JBIG2_PAGE, &limits, |_, _| true),
        extract_image_metadata_with_security_limits(JBIG2_PAGE, &limits),
    ] {
        let error = result.expect_err("the decoded page and its encoded bytes exceed the limit");
        assert!(matches!(error, XbergError::Validation { .. }), "{error}");
    }
}

#[test]
fn a_jbig2_file_without_a_page_is_a_parsing_error() {
    let error = extract_image_metadata_for_processing(JBIG2_MAGIC, &SecurityLimits::default(), |_, _| true)
        .expect_err("a bare signature has no page");
    assert!(error.to_string().contains("JBIG2 decode failed"), "{error}");
}

/// The two-line page with other dimensions in its page information segment.
fn jbig2_page_resized_to(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = JBIG2_PAGE.to_vec();
    let page_size = [900u32.to_be_bytes(), 300u32.to_be_bytes()].concat();
    let at = memchr::memmem::find(&bytes, &page_size).expect("page information segment");
    bytes[at..at + 8].copy_from_slice(&[width.to_be_bytes(), height.to_be_bytes()].concat());
    bytes
}

fn decode_jbig2_within(bytes: &[u8], max_content_size: u64) -> Result<image::GrayImage> {
    let limits = SecurityLimits {
        max_content_size: usize::try_from(max_content_size).unwrap(),
        ..Default::default()
    };
    decode_jbig2_to_gray_with_security_limits(bytes, &limits)
}

#[test]
fn a_jbig2_region_larger_than_its_page_stays_within_the_limit() {
    let bytes = jbig2_page_resized_to(8, 8);
    let fixed = jbig2_memory::Jbig2MemoryPlan::for_first_page(&bytes).fixed_bytes(bytes.len() as u64);

    let page = decode_jbig2_within(&bytes, fixed + 100_000).expect("the region fits beside the fixed bytes");
    assert_eq!(page.dimensions(), (8, 8));

    let error =
        decode_jbig2_within(&bytes, fixed + 20_000).expect_err("the 8x8 page fits, but its 900x300 region does not");
    assert!(matches!(error, XbergError::Validation { .. }), "{error}");
    assert!(error.to_string().contains("memory limit exceeded"), "{error}");
}

#[test]
fn the_packed_and_grayscale_jbig2_pages_are_counted_together() {
    let bytes = jbig2_page_resized_to(4096, 4096);
    let gray = 4096 * 4096;
    let packed = gray / 8;
    let peak = gray + packed + bytes.len() as u64;

    let page = decode_jbig2_within(&bytes, peak).expect("both pages and the input fit exactly");
    assert_eq!(page.dimensions(), (4096, 4096));

    let error = decode_jbig2_within(&bytes, peak - 1).expect_err("one byte less than both pages and the input");
    assert!(matches!(error, XbergError::Validation { .. }), "{error}");
}

#[test]
fn a_jbig2_segment_list_is_rejected_before_it_is_parsed() {
    // Empty extension segments of 11 bytes, each of which the parser keeps as a larger record.
    let mut bytes = JBIG2_PAGE.to_vec();
    let file_header = 13;
    let segments = (100u32..10_100).flat_map(|number| {
        let mut header = number.to_be_bytes().to_vec();
        header.extend([62, 0, 1, 0, 0, 0, 0]);
        header
    });
    bytes.splice(file_header..file_header, segments);

    decode_jbig2_within(&bytes, 100 * 1024 * 1024).expect("the default limit holds the segment list");
    let error = decode_jbig2_within(&bytes, 1024 * 1024).expect_err("the segment list alone exceeds 1 MiB");
    assert!(matches!(error, XbergError::Validation { .. }), "{error}");
    assert!(error.to_string().contains("JBIG2 segments require"), "{error}");
}
