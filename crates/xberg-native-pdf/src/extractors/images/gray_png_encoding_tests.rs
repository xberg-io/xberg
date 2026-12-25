use super::*;

/// PNG IHDR colour type: 0 is grayscale, 2 is truecolor RGB.
fn png_color_type(png: &[u8]) -> u8 {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    png[25]
}

fn assert_encodes_gray_as_l8(color_space: ColorSpace, label: &str) {
    let pixels = vec![0u8, 64, 128, 255];
    let img = PdfImage::new(
        2,
        2,
        color_space,
        8,
        ImageData::Raw {
            pixels: pixels.clone(),
            format: PixelFormat::Grayscale,
        },
    );
    let png = img.to_png_bytes().expect("encode PNG");
    assert_eq!(png_color_type(&png), 0, "{label} encodes gray samples directly as L8");
    let decoded = image::load_from_memory(&png).expect("valid PNG").to_luma8();
    assert_eq!(decoded.as_raw(), &pixels, "{label} gray samples unchanged");
    let rgb = image::load_from_memory(&png).expect("valid PNG").to_rgb8();
    let expected: Vec<u8> = pixels.iter().flat_map(|&g| [g, g, g]).collect();
    assert_eq!(
        rgb.as_raw(),
        &expected,
        "{label} decoded RGB is byte-identical to the previous RGB8 PNG"
    );
}

#[test]
fn gray_iccbased_encodes_as_l8() {
    assert_encodes_gray_as_l8(ColorSpace::ICCBased(1), "Gray ICCBased");
}

#[test]
fn untinted_separation_encodes_as_l8() {
    assert_encodes_gray_as_l8(ColorSpace::Separation, "Separation");
}

#[test]
fn untinted_devicen_encodes_as_l8() {
    assert_encodes_gray_as_l8(ColorSpace::DeviceN, "DeviceN");
}

#[test]
fn device_gray_still_encodes_as_l8() {
    assert_encodes_gray_as_l8(ColorSpace::DeviceGray, "DeviceGray");
}

/// An 8 x 8 image whose dictionary /ColorSpace is `color_space`, painted through `function`
/// (object 6), extracted as a `PdfImage`.
fn tinted_image(color_space: &str, function: &[u8], samples: &[u8]) -> PdfImage {
    let stream = |dict: &str, data: &[u8]| {
        let mut body = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        body
    };
    let objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 8 8] /Contents 4 0 R \
              /Resources << /XObject << /Im0 5 0 R >> >> >>"
            .to_vec(),
        stream("", b"q 8 0 0 8 0 0 cm /Im0 Do Q"),
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width 8 /Height 8 /BitsPerComponent 8 \
                     /ColorSpace {color_space}"
            ),
            samples,
        ),
        function.to_vec(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    let doc = crate::document::PdfDocument::from_bytes(pdf).expect("open synthetic PDF");
    let mut images = doc.extract_images(0).expect("extract images");
    assert_eq!(images.len(), 1, "one extracted image");
    images.remove(0)
}

fn sample_row() -> Vec<u8> {
    let mut row = Vec::with_capacity(64);
    for _ in 0..8 {
        row.extend_from_slice(&[0u8, 64, 128, 192, 255, 16, 240, 100]);
    }
    row
}

const GRAY_INVERT: &[u8] = b"<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>";
const GRAY_INVERT_TYPE4: &[u8] =
    b"<< /FunctionType 4 /Domain [0 1] /Range [0 1] /Length 16 >>\nstream\n{ 1 exch sub }\nendstream";
const WHITE_TO_BLUE: &[u8] = b"<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [0 0 1] /N 1 >>";

#[test]
fn neutral_separation_encodes_l8_with_transformed_tints() {
    let image = tinted_image("[/Separation /Black /DeviceGray 6 0 R]", GRAY_INVERT, &sample_row());
    assert!(image.paints_through_tints());
    let dynamic = image.to_dynamic_image().expect("decode");
    assert!(
        matches!(dynamic, image::DynamicImage::ImageLuma8(_)),
        "neutral tint transform keeps one gray channel"
    );
    let expected: Vec<u8> = sample_row().iter().map(|&sample| 255 - sample).collect();
    assert_eq!(dynamic.to_luma8().as_raw().as_slice(), expected.as_slice());
    let png = image.to_png_bytes().expect("encode PNG");
    assert_eq!(png_color_type(&png), 0, "neutral Separation PNG is L8");
    let decoded = image::load_from_memory(&png).expect("valid PNG").to_luma8();
    assert_eq!(decoded.as_raw().as_slice(), expected.as_slice());
}

#[test]
fn non_neutral_separation_stays_rgb8_with_tint_colours() {
    let image = tinted_image("[/Separation /Blue /DeviceRGB 6 0 R]", WHITE_TO_BLUE, &sample_row());
    let dynamic = image.to_dynamic_image().expect("decode");
    assert!(
        matches!(dynamic, image::DynamicImage::ImageRgb8(_)),
        "non-neutral tint transform keeps RGB"
    );
    let expected: Vec<u8> = sample_row()
        .iter()
        .flat_map(|&sample| [255 - sample, 255 - sample, 255])
        .collect();
    assert_eq!(dynamic.into_rgb8().as_raw().as_slice(), expected.as_slice());
    let png = image.to_png_bytes().expect("encode PNG");
    assert_eq!(png_color_type(&png), 2, "non-neutral Separation PNG stays RGB8");
    let decoded = image::load_from_memory(&png).expect("valid PNG").to_rgb8();
    assert_eq!(
        decoded.as_raw().as_slice(),
        expected.as_slice(),
        "blue tint channel preserved"
    );
}

#[test]
fn neutral_devicen_encodes_l8_with_transformed_tints() {
    let image = tinted_image("[/DeviceN [/Spot] /DeviceGray 6 0 R]", GRAY_INVERT_TYPE4, &sample_row());
    assert!(image.paints_through_tints());
    let dynamic = image.to_dynamic_image().expect("decode");
    assert!(matches!(dynamic, image::DynamicImage::ImageLuma8(_)));
    let expected: Vec<u8> = sample_row().iter().map(|&sample| 255 - sample).collect();
    let png = image.to_png_bytes().expect("encode PNG");
    assert_eq!(png_color_type(&png), 0, "neutral DeviceN PNG is L8");
    let decoded = image::load_from_memory(&png).expect("valid PNG").to_luma8();
    assert_eq!(decoded.as_raw().as_slice(), expected.as_slice());
}

#[test]
fn grayscale_jpeg_encodes_as_l8() {
    let pixels: Vec<u8> = (0..64u32).map(|i| ((i * 4) % 256) as u8).collect();
    let gray = image::GrayImage::from_raw(8, 8, pixels).expect("gray raster");
    let mut jpeg = Vec::new();
    gray.write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
        .expect("encode JPEG");
    let img = PdfImage::new(8, 8, ColorSpace::DeviceGray, 8, ImageData::Jpeg(jpeg));
    let dynamic = img.to_dynamic_image().expect("decode");
    assert!(matches!(dynamic, image::DynamicImage::ImageLuma8(_)));
    let expected = dynamic.to_luma8();
    let png = img.to_png_bytes().expect("encode PNG");
    assert_eq!(png_color_type(&png), 0, "grayscale JPEG PNG is L8");
    let decoded = image::load_from_memory(&png).expect("valid PNG").to_luma8();
    assert_eq!(decoded.as_raw(), expected.as_raw());
}
