use super::*;

const SEQUENCE: &[u8] = include_bytes!("../../../../tests/fixtures/heif_sequence/color.avcs");
/// The same page as a monochrome (4:0:0) picture.
const GRAYSCALE: &[u8] = include_bytes!("../../../../tests/fixtures/heif_sequence/grayscale.avcs");

fn picture() -> AvcPicture<'static> {
    primary_picture(SEQUENCE)
        .expect("read the container")
        .expect("the primary image is AVC")
}

fn matrix(matrix: u16, transfer: u16, full_range: bool) -> Result<YcbcrMatrix> {
    ycbcr_matrix(Some(Coding {
        transfer,
        matrix,
        full_range,
    }))
}

/// A 4x4 frame of one colour, given in 8-bit samples.
fn frame(sample: [u8; 3], bit_depth: u8, chroma_format: ChromaFormat) -> Frame {
    let chroma = if chroma_format == ChromaFormat::Yuv420 { 4 } else { 8 };
    let plane = |value: u8, samples: usize| match bit_depth {
        8 => vec![value; samples],
        _ => (u16::from(value) << (bit_depth - 8)).to_le_bytes().repeat(samples),
    };
    Frame {
        width: 4,
        height: 4,
        y: plane(sample[0], 16),
        u: plane(sample[1], chroma),
        v: plane(sample[2], chroma),
        pic_order_cnt: 0,
        chroma_format,
        bit_depth,
    }
}

#[test]
fn avc_sequences_decode_to_their_page() {
    for bytes in [GRAYSCALE, SEQUENCE] {
        assert_eq!(&bytes[8..12], b"avcs");
        let png = super::super::decode_heic_to_png(bytes, &SecurityLimits::default()).expect("decode the sequence");
        let page = image::load_from_memory(&png).expect("PNG output").to_rgba8();
        assert_eq!(page.dimensions(), (900, 300));
        let has_ink = |top: u32, bottom: u32| (top..bottom).any(|y| (0..900).any(|x| page.get_pixel(x, y).0[0] < 64));
        assert!(has_ink(60, 110), "the first line is missing");
        assert!(has_ink(140, 190), "the second line is missing");
        assert!(!has_ink(0, 50) && !has_ink(220, 300), "the margins must be blank");
    }
}

/// The page is encoded at a high quality, so the decode must stay close to its source drawing.
#[test]
fn an_avc_picture_matches_its_source_page() {
    let source = image::load_from_memory(include_bytes!("../../../../tests/fixtures/heif_sequence/page.png"))
        .expect("source page")
        .to_rgba8();
    let decoded = picture().decode_rgba8(&SecurityLimits::default()).expect("decode");
    assert_eq!(decoded.dimensions(), source.dimensions());
    let squared: f64 = decoded
        .iter()
        .zip(source.iter())
        .map(|(&a, &b)| f64::from(a.abs_diff(b)).powi(2))
        .sum();
    let psnr = 10.0 * (255.0 * 255.0 / (squared / decoded.len() as f64)).log10();
    assert!(psnr > 35.0, "PSNR {psnr:.1} dB");
}

#[test]
fn an_image_without_an_avc_item_is_left_to_heifer() {
    let hevc = include_bytes!("../../../../tests/fixtures/heif_sequence/grayscale.heifs");
    assert!(primary_picture(hevc).expect("read the container").is_none());
    assert!(primary_picture(b"not a container").expect("no error").is_none());
}

#[test]
fn the_coded_size_is_read_from_the_bitstream_and_budgeted() {
    let picture = picture();
    let config = parse_avcc_config(picture.config().expect("avcC property")).expect("avcC");
    let info = parse_sps_info(&config.sps_nals[0]).expect("SPS");
    // 900x300 in whole macroblocks. ~keep
    assert_eq!((info.coded_width, info.coded_height), (912, 304));

    let budget = |max_content_size| SecurityLimits {
        max_content_size,
        ..Default::default()
    };
    let encoded_bytes = picture
        .encoded_charge(picture.config().expect("avcC property").len())
        .expect("encoded charge") as usize;
    let pixel_bytes = 912 * 304 * 4 * AVC_DECODE_BUFFER_COUNT as usize;
    let total_bytes = encoded_bytes + pixel_bytes;
    picture.decode_rgba8(&budget(total_bytes)).expect("the picture fits");
    for limit in [encoded_bytes.max(pixel_bytes), total_bytes - 1] {
        let error = picture
            .decode_rgba8(&budget(limit))
            .expect_err("the combined live buffers exceed the budget");
        assert!(matches!(error, XbergError::Validation { .. }), "{error:?}");
    }
}

#[test]
fn damaged_files_return_an_error_or_a_picture() {
    let limits = SecurityLimits::default();
    let decode = |bytes: &[u8]| {
        if let Ok(Some(picture)) = primary_picture(bytes) {
            let _ = picture.decode_rgba8(&limits);
        }
    };
    for cut in (0..SEQUENCE.len()).step_by(997) {
        decode(&SEQUENCE[..cut]);
    }
    let boxes = SEQUENCE.windows(4).position(|tag| tag == b"meta").expect("meta box");
    for position in (boxes..boxes + 420).step_by(3) {
        let mut damaged = SEQUENCE.to_vec();
        damaged[position] ^= 0xff;
        decode(&damaged);
    }
}

#[test]
fn truncated_picture_data_is_a_parsing_error() {
    let error = next_avcc_unit(&[0, 0, 0, 5, 0x65], 4).expect_err("four bytes are missing");
    assert!(matches!(error, XbergError::Parsing { .. }), "{error:?}");
    let (unit, remaining) = next_avcc_unit(&[0, 2, 0x65, 9, 0, 0], 2).expect("first unit");
    assert_eq!(unit, &[0, 2, 0x65, 9]);
    assert_eq!(remaining, &[0, 0]);
    assert!(next_avcc_unit(remaining, 2).expect("empty unit").1.is_empty());
}

#[test]
fn transforms_apply_in_order_and_give_the_displayed_size() {
    let mut picture = picture();
    let upright = picture.decode_rgba8(&SecurityLimits::default()).expect("decode");
    picture.transforms = vec![
        Transform::Crop {
            x: 10,
            y: 20,
            width: 200,
            height: 100,
        },
        Transform::Rotate(1),
        Transform::FlipHorizontal,
    ];
    let turned = picture.decode_rgba8(&SecurityLimits::default()).expect("decode");
    assert_eq!(turned.dimensions(), (100, 200));
    // A quarter turn anti-clockwise, then a left-right mirror. ~keep
    for (x, y) in [(0, 0), (60, 170), (99, 199)] {
        assert_eq!(turned.get_pixel(x, y), upright.get_pixel(10 + 199 - y, 20 + 99 - x));
    }
}

#[test]
fn a_clean_aperture_is_centred_and_never_empty() {
    assert_eq!(clean_aperture_span(100, (50, 1), (0, 1)).expect("span"), (25, 50));
    assert_eq!(clean_aperture_span(100, (50, 1), (-25, 1)).expect("span"), (0, 50));
    assert!(clean_aperture_span(100, (50, 0), (0, 1)).is_err());
    assert!(clean_aperture_span(100, (0, 1), (0, 1)).is_err());
    assert!(clean_aperture_span(100, (50, 1), (1000, 1)).is_err());
}

#[test]
fn samples_convert_with_the_declared_matrix_and_range() {
    let convert = |sample, matrix| {
        let formats = [ChromaFormat::Yuv420, ChromaFormat::Yuv422];
        let [first, rest @ ..] = [(8, formats[0]), (8, formats[1]), (10, formats[0]), (10, formats[1])]
            .map(|(depth, format)| frame_to_rgba(&frame(sample, depth, format), (3, 3), matrix).expect("convert"));
        assert!(
            rest.iter().all(|image| *image == first),
            "depth and subsampling must not change the colour"
        );
        first.get_pixel(2, 2).0
    };
    let bt601 = matrix(6, 13, true).expect("BT.601");
    assert_eq!(ycbcr_matrix(None).expect("default"), bt601);
    assert_eq!(convert([76, 85, 255], bt601), [254, 0, 0, 255]);
    let bt709 = matrix(1, 1, false).expect("BT.709");
    assert_eq!(convert([235, 128, 128], bt709), [255, 255, 255, 255]);
    assert_eq!(convert([16, 128, 128], bt709), [0, 0, 0, 255]);
    assert_eq!(convert([63, 102, 240], bt709), [255, 1, 0, 255]);
    assert!(matrix(9, 16, false).is_err(), "PQ needs tone mapping");
    let small = frame([0; 3], 8, ChromaFormat::Yuv420);
    assert!(frame_to_rgba(&small, (5, 4), bt601).is_err());
}

#[test]
fn an_unspecified_matrix_preserves_avc_range_and_transfer() {
    let picture = picture();
    let config = parse_avcc_config(picture.config().expect("avcC property")).expect("AVC configuration");
    let mut info = parse_sps_info(&config.sps_nals[0]).expect("sequence parameters");
    info.matrix = UNSPECIFIED as u8;
    info.transfer = 1;
    info.full_range = false;
    let coding = Some(bitstream_coding(&info));
    let conversion = ycbcr_matrix(coding).expect("default matrix with limited range");
    assert_eq!(conversion, matrix(6, 1, false).expect("limited BT.601"));
    let image = frame_to_rgba(&frame([16, 128, 128], 8, ChromaFormat::Yuv420), (3, 3), conversion).expect("convert");
    assert_eq!(image.get_pixel(1, 1).0, [0, 0, 0, 255]);

    for transfer in [16, 18] {
        info.transfer = transfer;
        assert!(ycbcr_matrix(Some(bitstream_coding(&info))).is_err());
    }
}

#[test]
fn an_avc_primary_item_retains_exactly_one_completed_picture() {
    let mut retained = None;
    retain_primary_frame(&mut retained, None).expect("no completed picture while reading slices");
    assert!(retained.is_none());
    let first = frame([16, 128, 128], 8, ChromaFormat::Yuv420);
    retain_primary_frame(&mut retained, Some(first)).expect("one completed picture");
    retain_primary_frame(&mut retained, None).expect("no additional completed picture");
    let second = frame([235, 128, 128], 8, ChromaFormat::Yuv420);
    assert!(retain_primary_frame(&mut retained, Some(second)).is_err());
    let retained = retained.expect("the first picture");
    assert_eq!(retained.sample(&retained.y, 0), 16);
}

#[test]
fn avc_metadata_stays_available_when_the_payload_exceeds_the_decode_budget() {
    for source in [GRAYSCALE, SEQUENCE] {
        let descriptor = primary_picture(source).expect("read metadata").expect("AVC");
        assert_eq!(descriptor.displayed_size(), (900, 300));
        assert_eq!(
            super::super::heifer_image_size(source).expect("public size path"),
            (900, 300)
        );
        let limits = SecurityLimits {
            max_content_size: source.len(),
            ..Default::default()
        };
        let config_len = descriptor.config().expect("AVC configuration").len();
        let charge = descriptor.encoded_charge(config_len).expect("encoded charge");
        let error = descriptor
            .payload(charge, &limits)
            .expect_err("encoded material budget");
        assert!(matches!(error, XbergError::Validation { .. }), "{error:?}");
        assert!(
            !descriptor
                .payload(charge, &SecurityLimits::default())
                .expect("payload")
                .is_empty()
        );
    }
}

#[test]
fn avc_color_candidates_must_agree_without_a_container_description() {
    let picture = picture();
    let config = parse_avcc_config(picture.config().expect("avcC property")).expect("avcC");
    let mut info = parse_sps_info(&config.sps_nals[0]).expect("SPS");
    info.transfer = 1;
    info.matrix = 6;
    info.full_range = false;
    let mut coding = None;
    retain_consistent_bitstream_coding(&mut coding, &info).expect("initial colour description");
    retain_consistent_bitstream_coding(&mut coding, &info).expect("identical colour description");

    for (matrix, transfer, full_range) in [(1, 1, false), (6, 13, false), (6, 1, true)] {
        let mut alternative = info;
        alternative.matrix = matrix;
        alternative.transfer = transfer;
        alternative.full_range = full_range;
        let error = retain_consistent_bitstream_coding(&mut coding, &alternative)
            .expect_err("conflicting descriptions do not identify the active colour");
        assert!(matches!(error, XbergError::Parsing { .. }), "{error:?}");
    }
    assert_eq!(coding, Some(bitstream_coding(&info)));
}
