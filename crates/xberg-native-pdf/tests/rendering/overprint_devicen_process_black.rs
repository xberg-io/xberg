use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::rendering::{ImageFormat, RenderOptions, render_page};

/// A one-page PDF whose `/CsN` is a DeviceN over the four process colorants with an identity
/// PostScript tint transform, the space print workflows use for rich black body text (#3522).
/// `/Im1` is a 2x2 opaque red DeviceRGB image, `/Im2` an 8x8 stencil mask that paints every
/// sample, and `/Sh1` a flat red DeviceRGB axial shading.
fn page(content: &str) -> Vec<u8> {
    let resources = "/ColorSpace << /CsN [/DeviceN [/Cyan /Magenta /Yellow /Black] /DeviceCMYK 5 0 R] \
        /CsK [/DeviceN [/Black] /DeviceCMYK << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0 0 1] /N 1 >>] >> \
        /ExtGState << /OP1 << /Type /ExtGState /OP true /op true /OPM 1 >> >> \
        /XObject << /Im1 6 0 R /Im2 7 0 R >> \
        /Shading << /Sh1 << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] /Extend [true true] \
            /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [1 0 0] /N 1 >> >> >> \
        /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> >>";
    let identity = "{}";
    let red = "FF0000FF0000FF0000FF0000";
    let stencil = "0000000000000000";
    let mut buf: Vec<u8> = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    let bodies = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << {resources} >> /Contents 4 0 R >>"),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!(
            "<< /FunctionType 4 /Domain [0 1 0 1 0 1 0 1] /Range [0 1 0 1 0 1 0 1] /Length {} >>\nstream\n{identity}\nendstream",
            identity.len()
        ),
        format!(
            "<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 \
             /Filter /ASCIIHexDecode /Length {} >>\nstream\n{red}>\nendstream",
            red.len() + 1
        ),
        format!(
            "<< /Type /XObject /Subtype /Image /Width 8 /Height 8 /ImageMask true /BitsPerComponent 1 \
             /Filter /ASCIIHexDecode /Length {} >>\nstream\n{stencil}>\nendstream",
            stencil.len() + 1
        ),
    ];
    for (index, body) in bodies.iter().enumerate() {
        offsets.push(buf.len());
        buf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = buf.len();
    buf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes());
    for offset in offsets {
        buf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    buf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            bodies.len() + 1
        )
        .as_bytes(),
    );
    buf
}

fn count_pixels(content: &str, keep: impl Fn(&[u8]) -> bool) -> usize {
    let doc = PdfDocument::from_bytes(page(content)).expect("parse");
    let mut options = RenderOptions::with_dpi(72);
    options.format = ImageFormat::RawRgba8;
    let image = render_page(&doc, 0, &options).expect("render");
    image.data.as_chunks::<4>().0.iter().filter(|px| keep(&px[..3])).count()
}

fn dark_pixels(content: &str) -> usize {
    count_pixels(content, |rgb| rgb.iter().all(|&v| v < 96))
}

#[test]
fn an_overprinted_process_devicen_black_text_paints_its_glyphs() {
    let text = "BT /F1 40 Tf 8 35 Td (HIH) Tj ET";
    let color = "/CsN cs .75 .68 .67 .9 scn";
    let plain = dark_pixels(&format!("{color} {text}"));
    let overprinted = dark_pixels(&format!("/OP1 gs {color} {text}"));
    assert!(plain > 200, "the control text must render: {plain} dark pixels");
    assert!(overprinted * 10 >= plain * 9, "{overprinted} of {plain} dark pixels");
}

#[test]
fn an_rgb_image_under_overprint_keeps_its_pixels_after_a_process_devicen_fill() {
    let red = |rgb: &[u8]| rgb[0] > 200 && rgb[1] < 56 && rgb[2] < 56;
    let image = "q 100 0 0 100 0 0 cm /Im1 Do Q";
    let plain = count_pixels(image, red);
    let overprinted = count_pixels(&format!("/OP1 gs /CsN cs .75 .68 .67 .9 scn {image}"), red);
    assert_eq!(plain, 100 * 100, "the control image must cover the page");
    assert_eq!(overprinted, plain);
}

#[test]
fn an_overprinted_stencil_mask_keeps_the_cyan_backdrop_its_black_devicen_does_not_name() {
    // Half Black over full Cyan: overprinted, the stencil keeps the Cyan plate and adds its Black,
    // a darkened cyan like a DeviceCMYK fill of Cyan with half Black. Full Cyan alone is too light
    // and the plain grey mask too red. A stencil mask paints with the current colour (§8.9.6.2). ~keep
    let cyan_and_black = |rgb: &[u8]| rgb[0] < 32 && rgb[1] < 130 && rgb[2] > 64 && rgb[2] > rgb[1];
    let backdrop = "1 0 0 0 k 0 0 100 100 re f";
    let mask = "/CsK cs .5 scn q 100 0 0 100 0 0 cm /Im2 Do Q";
    assert_eq!(count_pixels("1 0 0 .5 k 0 0 100 100 re f", cyan_and_black), 100 * 100);
    assert_eq!(
        count_pixels(backdrop, cyan_and_black),
        0,
        "the Cyan backdrop alone lacks the Black"
    );
    assert_eq!(
        count_pixels(&format!("{backdrop} {mask}"), cyan_and_black),
        0,
        "painted plainly the mask hides the Cyan"
    );
    assert_eq!(
        count_pixels(&format!("{backdrop} /OP1 gs {mask}"), cyan_and_black),
        100 * 100
    );
}

#[test]
fn an_rgb_shading_under_overprint_keeps_its_colour_after_a_process_devicen_fill() {
    let red = |rgb: &[u8]| rgb[0] > 200 && rgb[1] < 56 && rgb[2] < 56;
    let plain = count_pixels("/Sh1 sh", red);
    let overprinted = count_pixels("/OP1 gs /CsN cs .75 .68 .67 .9 scn /Sh1 sh", red);
    assert_eq!(plain, 100 * 100, "the control shading must cover the page");
    assert_eq!(overprinted, plain);
}
