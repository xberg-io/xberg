use super::*;

const SEQUENCE: &[u8] = include_bytes!("../../../../tests/fixtures/heif_sequence/color.avcs");
/// The same page as a monochrome (4:0:0) picture.
const GRAYSCALE: &[u8] = include_bytes!("../../../../tests/fixtures/heif_sequence/grayscale.avcs");

/// One 64x64 picture in two slices, by x264: the sequence and picture parameter sets, and the slices.
/// White, without a colour description, so the samples are limited range.
const TWO_SLICES: [&str; 4] = [
    "6764000aacd94426c044000003000400000300c83c489658",
    "68ebe3cb22c0",
    "658884002bfffef6737c0a6b4733952e0576f696372d3cf3c1",
    "6512221000affef6737c0a6b4733952e0576f696372d3cf3c1",
];
/// Sequence parameters that name PQ, but no matrix.
const PQ_WITHOUT_MATRIX: &str = "6764000aacd94426c05a84880120000003002000000641e244b2c0";

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex"))
        .collect()
}

/// An `avcC` property with four-byte lengths.
fn avcc(sps: &str, pps: &str) -> Vec<u8> {
    let (sps, pps) = (unhex(sps), unhex(pps));
    let mut config = vec![1, sps[1], sps[2], sps[3], 0xff, 0xe1, 0, sps.len() as u8];
    config.extend(sps);
    config.extend([1, 0, pps.len() as u8]);
    config.extend(pps);
    config
}

fn item(units: &[&str]) -> Vec<u8> {
    let units = units.iter().map(|unit| unhex(unit));
    units
        .flat_map(|unit| [(unit.len() as u32).to_be_bytes().to_vec(), unit].concat())
        .collect()
}

fn decode_item(units: &[&str]) -> Result<Frame> {
    let config = avcc(TWO_SLICES[0], TWO_SLICES[1]);
    let config = parse_avcc_config(&config).expect("avcC");
    let sps = sequence_parameters(&config)?;
    decode_picture(&config, &sps, &item(units), 0, &SecurityLimits::default())
}

fn sps(unit: &str) -> SpsInfo {
    let config = avcc(unit, TWO_SLICES[1]);
    sequence_parameters(&parse_avcc_config(&config).expect("avcC")).expect("SPS")
}

fn picture() -> AvcPicture<'static> {
    primary_picture(SEQUENCE)
        .expect("read the container")
        .expect("the primary image is AVC")
}

fn matrix(matrix: u16, transfer: u16, full_range: bool) -> Result<YcbcrMatrix> {
    ycbcr_matrix(Coding {
        transfer,
        matrix,
        full_range,
    })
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

fn budget(max_content_size: u64) -> SecurityLimits {
    SecurityLimits {
        max_content_size: max_content_size as usize,
        ..Default::default()
    }
}

#[test]
fn the_budget_covers_the_coded_size_and_the_encoded_data() {
    let picture = picture();
    let config = parse_avcc_config(picture.config().expect("avcC property")).expect("avcC");
    let info = sequence_parameters(&config).expect("SPS");
    // 900x300 in whole macroblocks. ~keep
    assert_eq!((info.coded_width, info.coded_height), (912, 304));

    let config_len = picture.config().expect("avcC property").len();
    let encoded = picture.encoded_charge(config_len).expect("encoded charge");
    assert!(encoded > SEQUENCE.len() as u64);
    let mut wider = primary_picture(SEQUENCE).expect("read the container").expect("AVC");
    let unused = Property::Unknown(FourCC(*b"test"), vec![0; 1000]);
    wider.file.properties.push(unused);
    assert_eq!(
        wider.encoded_charge(config_len).expect("encoded charge"),
        encoded + 1000 + std::mem::size_of::<Property>() as u64,
        "a property that no item uses is held too"
    );

    let bytes = 57 * 19 * (384 + 2 * 4 * 256) + encoded;
    assert_eq!(conversion_live_bytes(&info, encoded), Some(bytes));
    validate_conversion_budget(&info, encoded, &budget(bytes)).expect("conversion fits exactly");
    let error = picture
        .decode_rgba8(&budget(bytes - 1))
        .expect_err("conversion exceeds the budget");
    assert!(matches!(error, XbergError::Validation { .. }), "{error:?}");

    let deep = SpsInfo {
        bit_depth_luma: 10,
        chroma_format: 2,
        ..info
    };
    let deep_bytes = 57 * 19 * (1024 + 2 * 4 * 256);
    assert_eq!(conversion_live_bytes(&deep, 0), Some(deep_bytes));
    let huge = SpsInfo {
        coded_width: u32::MAX,
        coded_height: u32::MAX,
        ..info
    };
    assert_eq!(conversion_live_bytes(&huge, 0), None);
}

#[test]
fn the_decoder_receives_only_storage_left_after_callers_buffers() {
    use rust_h264::decoder::PictureStorageLimitExceeded;

    let picture = picture();
    let config_bytes = picture.config().expect("avcC property");
    let outside = picture.encoded_charge(config_bytes.len()).expect("caller charge");
    let config = parse_avcc_config(config_bytes).expect("avcC");
    let sps = sequence_parameters(&config).expect("SPS");
    let payload = picture.payload(outside, &SecurityLimits::default()).expect("AVC item");

    let decode = |total| decode_picture(&config, &sps, &payload, outside, &budget(total));
    let mut total = outside;
    for _ in 0..32 {
        match decode(total) {
            Ok(frame) => {
                assert_eq!((frame.width, frame.height), picture.size);
                let error = decode(total - 1).expect_err("one byte short at the actual decoder boundary");
                let XbergError::Validation {
                    source: Some(source), ..
                } = error
                else {
                    panic!("expected a typed decoder storage refusal");
                };
                let storage = source
                    .downcast_ref::<PictureStorageLimitExceeded>()
                    .expect("decoder storage limit");
                assert_eq!(storage.required.map(|bytes| bytes as u64 + outside), Some(total));
                assert_eq!(storage.limit as u64 + outside, total - 1);
                return;
            }
            Err(XbergError::Validation {
                source: Some(source), ..
            }) => {
                let storage = source
                    .downcast_ref::<PictureStorageLimitExceeded>()
                    .expect("decoder storage limit");
                let required = storage.required.expect("ordinary picture has a finite charge") as u64;
                assert_eq!(storage.limit as u64 + outside, total);
                assert!(required + outside > total);
                total = required + outside;
            }
            Err(error) => panic!("expected a decoder storage refusal: {error}"),
        }
    }
    panic!("expected ordinary AVC storage checkpoints to converge");
}

#[test]
fn ordinary_avc_sequences_obey_the_macroblock_work_limit() {
    let limits = SecurityLimits {
        max_iterations: 0,
        ..Default::default()
    };
    for source in [GRAYSCALE, SEQUENCE] {
        let picture = primary_picture(source).expect("read the container").expect("AVC");
        let full = picture
            .decode_rgba8(&SecurityLimits::default())
            .expect("ordinary AVC decode");
        assert_eq!(full.dimensions(), (900, 300));
        let error = picture
            .decode_rgba8(&limits)
            .expect_err("zero admitted macroblock visits");
        let XbergError::Security {
            source: Some(source), ..
        } = error
        else {
            panic!("expected a typed decoder work refusal");
        };
        assert!(matches!(
            source.downcast_ref::<SecurityError>(),
            Some(SecurityError::TooManyIterations { count, max: 0 }) if *count > 0
        ));
    }
}

#[test]
fn an_item_holds_exactly_one_picture() {
    let [_, _, first, second] = TWO_SLICES;
    let frame = decode_item(&[first, second]).expect("two slices of one picture");
    assert_eq!((frame.width, frame.height), (64, 64));
    assert!(frame.y.iter().all(|&luma| luma == 235), "both slices must be decoded");

    for units in [
        &[first, second, first, second][..],
        &[first, first],
        &[second, first, second, first],
    ] {
        let error = decode_item(units).expect_err("two pictures").to_string();
        assert!(error.contains("more than one picture"), "{error}");
    }
    for units in [&[][..], &[second], &[TWO_SLICES[1]]] {
        let error = decode_item(units).expect_err("no picture").to_string();
        assert!(error.contains("no picture"), "{error}");
    }
    let mut slices = vec![second; MAX_SLICES + 1];
    slices[0] = first;
    let error = decode_item(&slices).expect_err("too many slices").to_string();
    assert!(error.contains("too many slices"), "{error}");
    // The same continuations fit a small picture but exceed the preflight ceiling on a large one. ~keep
    let slices = item(&slices[..MAX_SLICES]);
    validate_single_picture(&slices, 4, 16).expect("64x64");
    let error = validate_single_picture(&slices, 4, 194 * 194)
        .expect_err("3104x3104")
        .to_string();
    assert!(error.contains("too many slices"), "{error}");
    validate_single_picture(&item(&[first]), 4, u64::MAX).expect("one slice has no continuation work");
    let error = decode_item(&[PQ_WITHOUT_MATRIX, first, second])
        .expect_err("other parameters")
        .to_string();
    assert!(error.contains("parameter sets differ"), "{error}");
}

#[test]
fn the_bitstream_keeps_its_range_and_transfer_without_a_matrix() {
    let plain = sps(TWO_SLICES[0]);
    let coding = resolve_coding(None, &plain);
    assert_eq!(
        ycbcr_matrix(coding).expect("BT.601"),
        matrix(6, 1, false).expect("BT.601")
    );
    let full = SpsInfo {
        full_range: true,
        ..plain
    };
    assert!(ycbcr_matrix(resolve_coding(None, &full)).expect("BT.601").full_range);

    let pq = sps(PQ_WITHOUT_MATRIX);
    assert_eq!((pq.transfer, pq.matrix, pq.full_range), (16, 2, false));
    let error = ycbcr_matrix(resolve_coding(None, &pq)).expect_err("PQ").to_string();
    assert!(error.contains("HDR"), "{error}");
}

#[test]
fn the_container_overrides_the_bitstream_where_it_is_specified() {
    let pq = SpsInfo {
        matrix: 9,
        ..sps(PQ_WITHOUT_MATRIX)
    };
    let container = |transfer, matrix| {
        Some(Coding {
            transfer,
            matrix,
            full_range: false,
        })
    };
    let coding = |transfer, matrix| Coding {
        transfer,
        matrix,
        full_range: false,
    };
    assert_eq!(resolve_coding(container(13, 1), &pq), coding(13, 1));
    assert_eq!(resolve_coding(container(2, 1), &pq), coding(16, 1));
    assert_eq!(resolve_coding(container(13, 2), &pq), coding(13, 9));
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
fn clean_aperture_clips_both_edges_and_rejects_an_axis_with_no_overlap() {
    assert_eq!(
        clean_aperture_span(100, (50, 1), (-40, 1)).expect("left overlap"),
        (0, 35)
    );
    assert_eq!(
        clean_aperture_span(100, (50, 1), (40, 1)).expect("right overlap"),
        (65, 35)
    );
    for offset in [-80, -75, 75, 80] {
        assert!(clean_aperture_span(100, (50, 1), (offset, 1)).is_err(), "{offset}");
    }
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
    assert_eq!(matrix(UNSPECIFIED, UNSPECIFIED, true).expect("default"), bt601);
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

/// The decoder rounds the chroma planes of an odd-sized monochrome picture down.
#[test]
fn an_odd_sized_monochrome_picture_converts() {
    let bt601 = matrix(6, 1, true).expect("BT.601");
    for (width, height) in [(5u32, 3u32), (3, 1), (1, 1)] {
        let chroma = vec![128; ((width / 2) * (height / 2)) as usize];
        let odd = Frame {
            width,
            height,
            y: vec![200; (width * height) as usize],
            u: chroma.clone(),
            v: chroma,
            ..frame([0; 3], 8, ChromaFormat::Yuv420)
        };
        let image = frame_to_rgba(&odd, (width, height), bt601).expect("convert");
        assert!(image.pixels().all(|pixel| pixel.0 == [200, 200, 200, 255]));
    }
}
