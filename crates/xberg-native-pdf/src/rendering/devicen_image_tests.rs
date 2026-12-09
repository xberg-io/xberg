//! A `/DeviceN` image paints each tuple of tints through its tint transform (ISO 32000-1 §8.6.6.5),
//! and an `/Indexed` image over a `/Separation` or `/DeviceN` base paints each palette entry through
//! the base's (§8.6.6.3). (GH#3975)

use super::separation_image_tests::{
    BLUE_RAMP, K_RAMP, document_of, is_ink, is_paper, left_and_right, page_with_image,
};
use crate::document::PdfDocument;
use crate::extractors::devicen_tints::{DeviceNSamples, DeviceNTints, devicen_tints};

/// Four inks, Black first, over DeviceCMYK: the transform moves Black to the K channel.
const K_FIRST_OVER_CMYK: &str = "[/DeviceN [/Black /Cyan /Magenta /Yellow] /DeviceCMYK 6 0 R]";
const CMYK_NAMES_OVER_CMYK: &str = "[/DeviceN [/Cyan /Magenta /Yellow /Black] /DeviceCMYK 6 0 R]";
const ONE_INK_OVER_RGB: &str = "[/DeviceN [/Blue] /DeviceRGB 6 0 R]";
/// Two spot inks over DeviceRGB: `(a, b)` paints `(1 - a, 1 - b, 1)`.
const TWO_INKS_OVER_RGB: &str = "[/DeviceN [/Orange /Violet] /DeviceRGB 6 0 R]";
const TWO_INK_PROGRAM: &str = "{ 1 exch sub exch 1 exch sub exch 1 }";
/// Three spot inks over DeviceRGB: `(a, b, c)` paints `(1 - a, 1 - b, 1 - c)`.
const THREE_INKS_OVER_RGB: &str = "[/DeviceN [/Red /Green /Blue] /DeviceRGB 6 0 R]";
const THREE_INK_PROGRAM: &str = "{ 1 exch sub 3 1 roll 1 exch sub 3 1 roll 1 exch sub 3 1 roll }";
/// Lossless 32 x 16 codestreams: tint 0 on the left half, and on the right a full first ink.
const ONE_INK_J2K: &[u8] = include_bytes!("../../tests/fixtures/jpx/gh3975_one_ink.j2k");
const THREE_INKS_J2K: &[u8] = include_bytes!("../../tests/fixtures/jpx/gh3975_three_inks.j2k");

/// A Type 4 tint transform of `inputs` inputs and `outputs` outputs running `program`.
fn type4(inputs: usize, outputs: usize, program: &str) -> Vec<u8> {
    let unit = |count: usize| vec!["0 1"; count].join(" ");
    let mut function = format!(
        "<< /FunctionType 4 /Domain [{}] /Range [{}] /Length {} >>\nstream\n",
        unit(inputs),
        unit(outputs),
        program.len()
    )
    .into_bytes();
    function.extend_from_slice(program.as_bytes());
    function.extend_from_slice(b"\nendstream");
    function
}

/// An 8 x 8 image at 8 bits per component painting the tuple `left` on its left half and `right` on
/// its right. Image extraction skips images under 8 x 8.
fn tuple_page(color_space: &str, extra: &str, left: &[u8], right: &[u8], function: &[u8]) -> PdfDocument {
    let row: Vec<u8> = (0..8).flat_map(|x| if x < 4 { left } else { right }).copied().collect();
    page_with_image(
        &format!("/Width 8 /Height 8 /BitsPerComponent 8 /ColorSpace {color_space} {extra}"),
        &row.repeat(8),
        function,
    )
}

/// The RGB of the page's decoded image at its left and right edges, through `to_dynamic_image` and
/// through `to_png_bytes`, which must agree.
fn decoded_left_and_right(doc: &PdfDocument) -> ([u8; 3], [u8; 3]) {
    let images = doc.extract_images(0).expect("extract images");
    assert_eq!(images.len(), 1);
    let rgb = images[0].to_dynamic_image().expect("decode image").to_rgb8();
    let png = image::load_from_memory(&images[0].to_png_bytes().expect("encode PNG"))
        .expect("decode PNG")
        .to_rgb8();
    assert!(rgb == png, "to_png_bytes paints what to_dynamic_image does");
    (rgb.get_pixel(0, 0).0, rgb.get_pixel(rgb.width() - 1, 0).0)
}

#[test]
fn a_devicen_image_with_black_first_paints_black_not_cyan() {
    let doc = tuple_page(
        K_FIRST_OVER_CMYK,
        "",
        &[0; 4],
        &[255, 0, 0, 0],
        &type4(4, 4, "{ 4 -1 roll }"),
    );
    for (left, right) in [left_and_right(&doc), decoded_left_and_right(&doc)] {
        assert!(is_paper(left), "no ink is paper, got {left:?}");
        assert!(is_ink(right), "full Black ink is black, got {right:?}");
    }
}

#[test]
fn a_one_ink_devicen_image_paints_its_alternate_colour() {
    let doc = tuple_page(ONE_INK_OVER_RGB, "", &[0], &[255], BLUE_RAMP);
    for (left, right) in [left_and_right(&doc), decoded_left_and_right(&doc)] {
        assert_eq!(left, [255, 255, 255]);
        assert_eq!(right, [0, 0, 255]);
    }
}

#[test]
fn a_two_ink_devicen_image_paints_each_tuple_through_its_tint_transform() {
    let doc = tuple_page(TWO_INKS_OVER_RGB, "", &[0, 0], &[255, 0], &type4(2, 3, TWO_INK_PROGRAM));
    for (left, right) in [left_and_right(&doc), decoded_left_and_right(&doc)] {
        assert_eq!(left, [255, 255, 255]);
        assert_eq!(right, [0, 255, 255]);
    }
}

#[test]
fn a_decode_array_maps_devicen_samples_before_the_tint_transform() {
    let doc = tuple_page(
        TWO_INKS_OVER_RGB,
        "/Decode [1 0 0 1]",
        &[0, 0],
        &[255, 0],
        &type4(2, 3, TWO_INK_PROGRAM),
    );
    for (left, right) in [left_and_right(&doc), decoded_left_and_right(&doc)] {
        assert_eq!(left, [0, 255, 255], "sample 0 decodes to a full first ink");
        assert_eq!(right, [255, 255, 255], "sample 255 decodes to no first ink");
    }
}

#[test]
fn a_packed_two_ink_devicen_image_paints_each_tuple() {
    // 4 bits per component: one byte per pixel, 0x00 on the left and 0xF0 (first ink full) on the right.
    let row = [[0x00u8; 4], [0xF0; 4]].concat();
    let doc = page_with_image(
        &format!("/Width 8 /Height 8 /BitsPerComponent 4 /ColorSpace {TWO_INKS_OVER_RGB}"),
        &row.repeat(8),
        &type4(2, 3, TWO_INK_PROGRAM),
    );
    for (left, right) in [left_and_right(&doc), decoded_left_and_right(&doc)] {
        assert_eq!(left, [255, 255, 255]);
        assert_eq!(right, [0, 255, 255]);
    }
}

#[test]
fn a_devicen_image_of_the_process_inks_paints_as_device_cmyk() {
    let samples = ([0u8; 4], [0u8, 0, 0, 255]);
    let devicen = tuple_page(CMYK_NAMES_OVER_CMYK, "", &samples.0, &samples.1, &type4(4, 4, "{ }"));
    let cmyk = tuple_page("/DeviceCMYK", "", &samples.0, &samples.1, &type4(4, 4, "{ }"));
    assert_eq!(left_and_right(&devicen), left_and_right(&cmyk));
    assert_eq!(decoded_left_and_right(&devicen), decoded_left_and_right(&cmyk));
    let (left, right) = left_and_right(&cmyk);
    assert!(is_paper(left) && is_ink(right), "control: {left:?} {right:?}");
}

#[test]
fn an_indexed_image_over_a_separation_paints_index_zero_as_paper() {
    let doc = tuple_page(
        "[/Indexed [/Separation /Black /DeviceCMYK 6 0 R] 1 <00FF>]",
        "",
        &[0],
        &[1],
        K_RAMP,
    );
    for (left, right) in [left_and_right(&doc), decoded_left_and_right(&doc)] {
        assert!(is_paper(left), "palette tint 0 is no ink, got {left:?}");
        assert!(is_ink(right), "palette tint 1 is full black ink, got {right:?}");
    }
}

#[test]
fn an_indexed_image_over_devicen_paints_each_entry_through_the_tint_transform() {
    let doc = tuple_page(
        &format!("[/Indexed {} 1 <0000FF00>]", TWO_INKS_OVER_RGB),
        "",
        &[0],
        &[1],
        &type4(2, 3, TWO_INK_PROGRAM),
    );
    for (left, right) in [left_and_right(&doc), decoded_left_and_right(&doc)] {
        assert_eq!(left, [255, 255, 255]);
        assert_eq!(right, [0, 255, 255]);
    }
}

/// The DeviceN colour space and stored samples of the page's image, object 5.
fn image_space_and_samples(doc: &PdfDocument) -> (crate::object::Object, Vec<u8>) {
    let image = doc
        .load_object(crate::object::ObjectRef::new(5, 0))
        .expect("load image");
    let space = image
        .as_dict()
        .and_then(|dict| dict.get("ColorSpace"))
        .cloned()
        .expect("colour space");
    (space, image.decode_stream_data().expect("image samples"))
}

fn tints_of(doc: &PdfDocument, inks: usize, width: u32, height: u32) -> Option<std::sync::Arc<DeviceNTints>> {
    let (space, data) = image_space_and_samples(doc);
    let samples = DeviceNSamples {
        width,
        height,
        inks,
        bits_per_component: 8,
        decode: None,
        data: Some(&data),
    };
    devicen_tints(doc, &space, &samples, crate::color::RenderingIntent::default()).ok()
}

#[test]
fn only_an_identity_transform_over_the_process_inks_keeps_the_cmyk_reading() {
    let identity = tuple_page(CMYK_NAMES_OVER_CMYK, "", &[0; 4], &[0, 0, 0, 255], &type4(4, 4, "{ }"));
    assert!(tints_of(&identity, 4, 8, 8).is_none());
    let swapped = tuple_page(
        CMYK_NAMES_OVER_CMYK,
        "",
        &[0; 4],
        &[0, 0, 0, 255],
        &type4(4, 4, "{ 4 -1 roll }"),
    );
    assert!(tints_of(&swapped, 4, 8, 8).is_some());
}

#[test]
fn an_image_of_every_two_ink_tuple_keeps_a_bounded_number_of_colours() {
    let samples: Vec<u8> = (0..=255u8)
        .flat_map(|a| (0..=255u8).flat_map(move |b| [a, b]))
        .collect();
    let doc = page_with_image(
        &format!("/Width 256 /Height 256 /BitsPerComponent 8 /ColorSpace {TWO_INKS_OVER_RGB}"),
        &samples,
        &type4(2, 3, TWO_INK_PROGRAM),
    );
    let tints = tints_of(&doc, 2, 256, 256).expect("two-ink tints");
    assert!(tints.is_lattice(), "65536 tuples are past the exact budget");
    assert!(
        tints.colour_count() <= DeviceNTints::MAX_COLOURS,
        "{} colours",
        tints.colour_count()
    );
    let painted = tints.map_samples(256, 256, &samples).expect("map samples").to_rgb8();
    for (index, pixel) in painted.pixels().enumerate() {
        let (a, b) = (samples[index * 2], samples[index * 2 + 1]);
        let expected = [255 - a, 255 - b, 255];
        let close = pixel.0.iter().zip(expected).all(|(&got, want)| got.abs_diff(want) <= 1);
        assert!(
            close,
            "tuple ({a}, {b}) painted {:?}, expected about {expected:?}",
            pixel.0
        );
    }
}

/// A 32 x 16 JPX image in `color_space`, drawn on the 20 x 10 pt page, so the render downscales it.
fn jpx_page(color_space: &str, codestream: &[u8], function: &[u8]) -> PdfDocument {
    page_with_image(
        &format!("/Width 32 /Height 16 /BitsPerComponent 8 /ColorSpace {color_space} /Filter /JPXDecode"),
        codestream,
        function,
    )
}

#[test]
fn a_downscaled_one_ink_jpx_devicen_image_paints_its_alternate_colour() {
    let doc = jpx_page(ONE_INK_OVER_RGB, ONE_INK_J2K, BLUE_RAMP);
    let (left, right) = left_and_right(&doc);
    assert_eq!(left, [255, 255, 255], "tint 0 is no ink");
    assert_eq!(right, [0, 0, 255], "tint 1 is the blue ink");
}

#[test]
fn a_three_ink_jpx_devicen_image_encodes_the_painted_colours_as_png() {
    let doc = jpx_page(THREE_INKS_OVER_RGB, THREE_INKS_J2K, &type4(3, 3, THREE_INK_PROGRAM));
    for (left, right) in [left_and_right(&doc), decoded_left_and_right(&doc)] {
        assert_eq!(left, [255, 255, 255], "no ink is paper");
        assert_eq!(right, [0, 255, 255], "a full first ink takes out red");
    }
}

#[test]
fn a_type4_tint_transform_is_compiled_once_per_image() {
    let samples: Vec<u8> = (0..64u8).flat_map(|index| [index * 4, 255 - index * 4]).collect();
    let doc = page_with_image(
        &format!("/Width 8 /Height 8 /BitsPerComponent 8 /ColorSpace {TWO_INKS_OVER_RGB}"),
        &samples,
        &type4(2, 3, TWO_INK_PROGRAM),
    );
    let before = crate::functions::compile_count();
    let tints = tints_of(&doc, 2, 8, 8).expect("two-ink tints");
    let compiled = crate::functions::compile_count() - before;
    assert!(compiled <= 1, "64 tuples compiled the program {compiled} times");
    let painted = tints.map_samples(8, 8, &samples).expect("map samples").to_rgb8();
    assert_eq!(painted.get_pixel(1, 0).0, [251, 4, 255]);
}

#[test]
fn an_indexed_palette_maps_at_most_256_entries_of_an_oversized_lookup() {
    let lookup = [vec![0x00, 0xFF], vec![0x80; 4998]].concat();
    let hex: String = lookup.iter().map(|byte| format!("{byte:02X}")).collect();
    let doc = tuple_page(
        &format!("[/Indexed [/Separation /Black /DeviceGray 6 0 R] 300 <{hex}>]"),
        "",
        &[0],
        &[1],
        b"<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>",
    );
    let before = crate::extractors::separation_tints::evaluation_count();
    let (left, right) = decoded_left_and_right(&doc);
    let evaluated = crate::extractors::separation_tints::evaluation_count() - before;
    assert_eq!((left, right), ([255; 3], [0; 3]));
    assert!(evaluated <= 256, "a 5000-entry lookup evaluated {evaluated} entries");
}

#[test]
fn images_sharing_a_space_past_the_exact_budget_all_paint_through_one_lattice() {
    let doc = tuple_page(TWO_INKS_OVER_RGB, "", &[0, 0], &[255, 0], &type4(2, 3, TWO_INK_PROGRAM));
    doc.devicen_colour_cache.lock().expect("cache").leave_evaluations(0);
    let before = crate::extractors::separation_tints::evaluation_count();
    for image in 0..20 {
        let tints = tints_of(&doc, 2, 8, 8).unwrap_or_else(|| panic!("image {image} was left untinted"));
        assert!(tints.is_lattice());
    }
    let evaluations = crate::extractors::separation_tints::evaluation_count() - before;
    assert!(
        evaluations <= 4096,
        "20 images evaluated {evaluations} colours, not one lattice"
    );
}

#[test]
fn a_document_past_its_lattice_budget_keeps_the_samples_reading_and_warns() {
    let doc = tuple_page(TWO_INKS_OVER_RGB, "", &[0, 0], &[255, 0], &type4(2, 3, TWO_INK_PROGRAM));
    let mut cache = doc.devicen_colour_cache.lock().expect("cache");
    cache.leave_evaluations(0);
    cache.leave_lattice_evaluations(0);
    drop(cache);
    assert!(tints_of(&doc, 2, 8, 8).is_none());
    assert!(
        doc.extract_images(0).unwrap_or_default().is_empty(),
        "its tints are not handed on"
    );
    assert!(
        doc.structured_warnings()
            .iter()
            .any(|warning| warning.category == crate::extractors::warnings::WarningCategory::TintTransformBudget),
        "{:?}",
        doc.structured_warnings()
    );
}

/// A 16 x 8 JPEG of `components` channels painting `left` on its left half and `right` on its
/// right. A CMYK JPEG goes through jpeg-encoder's Adobe APP14 inversion, so it is handed the
/// complement of the tints it must store.
fn half_and_half_tuple_jpeg(left: &[u8], right: &[u8], height: u16) -> Vec<u8> {
    let components = left.len();
    let row: Vec<u8> = (0..16)
        .flat_map(|x| if x < 8 { left } else { right })
        .copied()
        .collect();
    let mut samples = row.repeat(usize::from(height));
    let color_type = match components {
        1 => jpeg_encoder::ColorType::Luma,
        3 => jpeg_encoder::ColorType::Rgb,
        _ => {
            samples.iter_mut().for_each(|sample| *sample = 255 - *sample);
            jpeg_encoder::ColorType::Cmyk
        }
    };
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 100)
        .encode(&samples, 16, height, color_type)
        .expect("encode JPEG");
    jpeg
}

fn dct_page(color_space: &str, jpeg: &[u8], function: &[u8]) -> PdfDocument {
    page_with_image(
        &format!("/Width 16 /Height 8 /BitsPerComponent 8 /ColorSpace {color_space} /Filter /DCTDecode"),
        jpeg,
        function,
    )
}

fn near(got: [u8; 3], want: [u8; 3]) -> bool {
    got.iter().zip(want).all(|(&got, want)| got.abs_diff(want) <= 12)
}

#[test]
fn a_four_ink_dct_devicen_image_undoes_the_adobe_inversion_and_paints_black() {
    let jpeg = half_and_half_tuple_jpeg(&[0; 4], &[255, 0, 0, 0], 8);
    let doc = dct_page(K_FIRST_OVER_CMYK, &jpeg, &type4(4, 4, "{ 4 -1 roll }"));
    for (left, right) in [left_and_right(&doc), decoded_left_and_right(&doc)] {
        assert!(is_paper(left), "no ink is paper, got {left:?}");
        assert!(is_ink(right), "full Black ink is black, got {right:?}");
    }
}

#[test]
fn a_three_ink_dct_devicen_image_paints_each_tuple() {
    let jpeg = half_and_half_tuple_jpeg(&[0; 3], &[255, 0, 0], 8);
    let doc = dct_page(THREE_INKS_OVER_RGB, &jpeg, &type4(3, 3, THREE_INK_PROGRAM));
    for (left, right) in [left_and_right(&doc), decoded_left_and_right(&doc)] {
        assert!(near(left, [255, 255, 255]), "no ink is paper, got {left:?}");
        assert!(
            near(right, [0, 255, 255]),
            "a full first ink takes out red, got {right:?}"
        );
    }
}

#[test]
fn a_one_ink_dct_devicen_image_paints_its_alternate_colour() {
    let jpeg = half_and_half_tuple_jpeg(&[0], &[255], 8);
    let doc = dct_page(ONE_INK_OVER_RGB, &jpeg, BLUE_RAMP);
    for (left, right) in [left_and_right(&doc), decoded_left_and_right(&doc)] {
        assert!(near(left, [255, 255, 255]), "tint 0 is no ink, got {left:?}");
        assert!(near(right, [0, 0, 255]), "tint 1 is the blue ink, got {right:?}");
    }
}

#[test]
fn a_dct_devicen_frame_that_disagrees_with_the_dictionary_is_not_handed_on_as_tints() {
    use crate::extractors::warnings::WarningCategory;
    let jpeg = half_and_half_tuple_jpeg(&[0], &[255], 16);
    let doc = dct_page(ONE_INK_OVER_RGB, &jpeg, BLUE_RAMP);
    let names_the_page_and_cause = |doc: &PdfDocument| {
        doc.take_structured_warnings().iter().any(|warning| {
            warning.category == WarningCategory::TintTransformUnapplied
                && warning.page == Some(0)
                && warning.message.contains("page 1")
                && warning.message.contains("JPEG frame")
        })
    };
    assert!(
        doc.extract_images(0).unwrap_or_default().is_empty(),
        "a 16 x 16 frame is not the 16 x 8 image"
    );
    assert!(names_the_page_and_cause(&doc), "extraction names the page and cause");
    let handles = doc.page_image_handles(0).expect("image handles");
    assert_eq!(handles.len(), 1);
    assert!(handles[0].paints_through_tints());
    assert!(handles[0].decode().is_err());
    assert!(
        names_the_page_and_cause(&doc),
        "a handle's decode names the page and cause"
    );
}

/// A Type 3 function over `count` copies of `function`, a reference or an inline dictionary.
fn stitching_over(function: &str, count: usize) -> Vec<u8> {
    let bounds: Vec<String> = (1..count).map(|k| format!("{}", k as f32 / count as f32)).collect();
    format!(
        "<< /FunctionType 3 /Domain [0 1] /Functions [{}] /Bounds [{}] /Encode [{}] >>",
        vec![function; count].join(" "),
        bounds.join(" "),
        vec!["0 1"; count].join(" ")
    )
    .into_bytes()
}

/// Prepare the first of `objects`, numbered from 3 after a catalog and an empty page tree.
fn prepare_first(objects: &[Vec<u8>]) -> Option<crate::rendering::resolution::color::PreparedTintFunction> {
    let mut all = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [] /Count 0 >>".to_vec(),
    ];
    all.extend_from_slice(objects);
    let doc = document_of(&all);
    crate::rendering::resolution::color::PreparedTintFunction::prepare(
        &doc,
        &crate::object::Object::Reference(crate::object::ObjectRef { id: 3, generation: 0 }),
    )
}

#[test]
fn a_type3_fan_out_decodes_each_shared_sampled_function_once() {
    let before = crate::rendering::resolution::color::sampled_decodes();
    let function = prepare_first(&[
        stitching_over("4 0 R", 20),
        stitching_over("5 0 R", 20),
        stitching_over("6 0 R", 20),
        K_RAMP.to_vec(),
    ])
    .expect("a shared sampled function prepares");
    let decodes = crate::rendering::resolution::color::sampled_decodes() - before;
    assert_eq!(decodes, 1, "8000 references to one table decoded it {decodes} times");
    assert_eq!(function.evaluate(&[1.0]).map(|values| values.len()), Some(4));
}

#[test]
fn a_type3_function_of_too_many_distinct_parts_does_not_prepare() {
    let inline = "<< /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >>";
    assert!(prepare_first(&[stitching_over(inline, 8)]).is_some());
    assert!(prepare_first(&[stitching_over(inline, 100)]).is_none());
}

#[test]
fn an_indexed_palette_whose_tint_table_does_not_evaluate_reads_as_the_resolver_gray() {
    let four_bit_table = b"<< /FunctionType 0 /Domain [0 1] /Range [0 1] /Size [2] /BitsPerSample 4 /Length 1 >>\n\
          stream\n\xf0\nendstream";
    let doc = tuple_page(
        "[/Indexed [/Separation /Black /DeviceGray 6 0 R] 1 <00FF>]",
        "",
        &[0],
        &[1],
        four_bit_table,
    );
    for (left, right) in [left_and_right(&doc), decoded_left_and_right(&doc)] {
        assert!(is_paper(left), "palette tint 0 is no ink, got {left:?}");
        assert!(is_ink(right), "palette tint 1 is full ink, got {right:?}");
    }
}

#[test]
fn an_eight_ink_image_on_the_lattice_interpolates_a_linear_transform() {
    let names: Vec<String> = (0..8).map(|ink| format!("/Ink{ink}")).collect();
    let space = format!("[/DeviceN [{}] /DeviceRGB 6 0 R]", names.join(" "));
    let program = "{ 1 exch sub 8 1 roll pop pop pop pop pop pop 1 exch sub 1 }";
    let left = [0u8; 8];
    let right = [64u8, 0, 0, 0, 0, 0, 0, 192];
    let doc = tuple_page(&space, "", &left, &right, &type4(8, 3, program));
    doc.devicen_colour_cache.lock().expect("cache").leave_evaluations(0);
    let tints = tints_of(&doc, 8, 8, 8).expect("eight-ink tints");
    assert!(tints.is_lattice());
    let (_, data) = image_space_and_samples(&doc);
    let image = tints.map_samples(8, 8, &data).expect("map samples").to_rgb8();
    assert_eq!(image.get_pixel(0, 0).0, [255, 255, 255]);
    let [r, g, b] = image.get_pixel(7, 0).0;
    assert!(
        r.abs_diff(63) <= 1 && g.abs_diff(191) <= 1 && b == 255,
        "(64/255, 192/255) paints (1 - 192/255, 1 - 64/255, 1), got {:?}",
        [r, g, b]
    );
}

#[test]
fn images_cycling_through_more_spaces_than_the_memo_holds_all_paint_through_their_lattices() {
    use crate::object::{Object, ObjectRef};
    let doc = tuple_page(TWO_INKS_OVER_RGB, "", &[0, 0], &[255, 0], &type4(2, 3, TWO_INK_PROGRAM));
    doc.devicen_colour_cache.lock().expect("cache").leave_evaluations(0);
    let (_, data) = image_space_and_samples(&doc);
    let samples = DeviceNSamples {
        width: 8,
        height: 8,
        inks: 2,
        bits_per_component: 8,
        decode: None,
        data: Some(&data),
    };
    for image in 0..90 {
        let space = Object::Array(vec![
            Object::Name("DeviceN".to_string()),
            Object::Array(vec![
                Object::Name(format!("Orange{}", image % 9)),
                Object::Name("Violet".to_string()),
            ]),
            Object::Name("DeviceRGB".to_string()),
            Object::Reference(ObjectRef { id: 6, generation: 0 }),
        ]);
        let tints = devicen_tints(&doc, &space, &samples, crate::color::RenderingIntent::default());
        assert!(tints.is_ok(), "image {image} in space {} was left untinted", image % 9);
    }
}
