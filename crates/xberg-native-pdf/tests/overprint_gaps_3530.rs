//! Overprinted paints that lost process, registration or spot ink from the RGB raster or the
//! plates (#3530). ISO 32000-2 §8.6.7 and §11.7.4.3, Table 149: a Separation or DeviceN source
//! writes the process plates it names and preserves the rest, `/All` names every plate, and an
//! image, shading or coloured pattern paints its own colours, not the current fill colour.
//!
//! Plate tests paint with `/ca 0.5`, which routes `render_separations` through the CMYK sidecar
//! composite; an opaque page stays on the per-plate walker, which never reaches this code.

use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::rendering::{ImageFormat, RenderOptions, SeparationPlate, render_page, render_separations};

const SPOT_RED: &str = "[/Separation /SpotRed /DeviceCMYK \
    << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 1 1 0] /N 1 >>]";
const BLACK: &str = "[/Separation /Black /DeviceCMYK \
    << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0 0 1] /N 1 >>]";

/// A 100 pt page with every colour space, pattern, image and graphics state the tests use.
/// `/Im1` is a 2x2 opaque red DeviceRGB image, `/Im2` an 8x8 stencil mask that paints every
/// sample, `/Im3` a 1x1 white DeviceRGB image, `/Sh1` a flat red DeviceRGB axial shading and `/ShP`
/// a shading pattern of it. `/ShSpot` is a SpotRed shading through a stitching function. `/TileP`
/// is an uncoloured tiling pattern whose cell fills its whole box. `/Masked` is a soft mask that
/// hides everything painted under it, `/HalfMask` one that lets half through. `/Im4` is a 1x1
/// SpotRed image of tint 0.6, `/Im5` a 1x1 `/CsSpotK` image of SpotRed 0.6 and Black 0.2, `/Im6`
/// the same with a colour key that hides its one sample, and `/Im7` a 4-bit `/CsSpotK` image of
/// SpotRed 0.6 and Black 0.2. `/Im8` is a 1x1 `/CsAll` image of tint 0.6, `/Im9` `/Im5` with an
/// indirect `/Width` and `/Height`, and `/Im10` `/Im5` behind a stencil `/Mask` that hides it.
fn page(content: &str, output_intent: bool) -> Vec<u8> {
    let resources = format!(
        "/ColorSpace << /CsSpot {SPOT_RED} /CsK {BLACK} \
            /CsAll [/Separation /All /DeviceCMYK \
                << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [1 1 1 1] /N 1 >>] \
            /CsN [/DeviceN [/Cyan /Magenta /Yellow /Black] /DeviceCMYK 5 0 R] \
            /CsCM [/DeviceN [/Cyan /Magenta] /DeviceCMYK 9 0 R \
                << /Process << /ColorSpace /DeviceCMYK /Components [/Cyan /Magenta] >> >>] \
            /PatK [/Pattern {BLACK}] /PatSpot [/Pattern {SPOT_RED}] \
            /CsSpotK [/DeviceN [/SpotRed /Black] /DeviceCMYK 16 0 R] \
            /PatN [/Pattern [/DeviceN [/Cyan /Magenta /Yellow /Black] /DeviceCMYK 5 0 R]] >> \
        /Pattern << /TileP 8 0 R /ShP << /PatternType 2 /Shading 10 0 R >> >> \
        /ExtGState << /OP1 << /Type /ExtGState /OP true /op true /OPM 1 >> \
            /OPh << /Type /ExtGState /OP true /op true /OPM 1 /ca 0.5 >> \
            /Half << /Type /ExtGState /ca 0.5 >> /Mul << /Type /ExtGState /BM /Multiply >> \
            /Masked << /Type /ExtGState /SMask << /S /Luminosity /G 12 0 R >> >> \
            /HalfMask << /Type /ExtGState /SMask << /S /Luminosity /G 13 0 R >> >> >> \
        /XObject << /Im1 6 0 R /Im2 7 0 R /Im3 11 0 R /Im4 14 0 R /Im5 15 0 R /Im6 17 0 R /Im7 18 0 R /Im8 19 0 R /Im9 20 0 R /Im10 22 0 R /Huge 24 0 R >> \
        /Shading << /Sh1 10 0 R /ShSpot << /ShadingType 2 /ColorSpace /CsSpot /Coords [0 0 100 0] /Extend [true true] \
            /Function << /FunctionType 3 /Domain [0 1] /Bounds [] /Encode [0 1] \
                /Functions [<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [1] /N 1 >>] >> >> \
            /ShSK << /ShadingType 2 /ColorSpace /CsSpotK /Coords [0 0 100 0] /Extend [true true] \
                /Function << /FunctionType 2 /Domain [0 1] /C0 [0 0] /C1 [1 0.5] /N 1 >> >> >> \
        /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> >>"
    );
    let identity = "{}";
    let cyan_magenta = "{0 0}";
    // SpotRed s and Black k to CMYK (0, s, s, k). ~keep
    let spot_black = "{0 3 1 roll exch dup 3 -1 roll}";
    let red = "FF0000FF0000FF0000FF0000";
    let stencil = "0000000000000000";
    let cell = "0 0 10 10 re f";
    let catalog = if output_intent {
        "<< /Type /Catalog /Pages 2 0 R /OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX \
         /OutputCondition (Constant) /DestOutputProfile 25 0 R >>] >>"
    } else {
        "<< /Type /Catalog /Pages 2 0 R >>"
    };
    let mut bodies: Vec<Vec<u8>> = vec![
        catalog.as_bytes().to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << {resources} >> /Contents 4 0 R >>")
            .into_bytes(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes(),
        format!(
            "<< /FunctionType 4 /Domain [0 1 0 1 0 1 0 1] /Range [0 1 0 1 0 1 0 1] /Length {} >>\nstream\n{identity}\nendstream",
            identity.len()
        )
        .into_bytes(),
        format!(
            "<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 \
             /Filter /ASCIIHexDecode /Length {} >>\nstream\n{red}>\nendstream",
            red.len() + 1
        )
        .into_bytes(),
        format!(
            "<< /Type /XObject /Subtype /Image /Width 8 /Height 8 /ImageMask true /BitsPerComponent 1 \
             /Filter /ASCIIHexDecode /Length {} >>\nstream\n{stencil}>\nendstream",
            stencil.len() + 1
        )
        .into_bytes(),
        format!(
            "<< /Type /Pattern /PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 \
             /Resources << >> /Length {} >>\nstream\n{cell}\nendstream",
            cell.len()
        )
        .into_bytes(),
        format!(
            "<< /FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1 0 1] /Length {} >>\nstream\n{cyan_magenta}\nendstream",
            cyan_magenta.len()
        )
        .into_bytes(),
        b"<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] /Extend [true true] \
          /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [1 0 0] /N 1 >> >>"
            .to_vec(),
        b"<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 \
          /Filter /ASCIIHexDecode /Length 7 >>\nstream\nFFFFFF>\nendstream"
            .to_vec(),
        mask_form("0 g 0 0 100 100 re f"),
        mask_form("0.5 g 0 0 100 100 re f"),
        b"<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /CsSpot /BitsPerComponent 8 \
          /Filter /ASCIIHexDecode /Length 3 >>\nstream\n99>\nendstream"
            .to_vec(),
        b"<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /CsSpotK /BitsPerComponent 8 \
          /Filter /ASCIIHexDecode /Length 5 >>\nstream\n9933>\nendstream"
            .to_vec(),
        format!(
            "<< /FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1 0 1] /Length {} >>\nstream\n{spot_black}\nendstream",
            spot_black.len()
        )
        .into_bytes(),
        b"<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /CsSpotK /BitsPerComponent 8 \
          /Mask [150 160 40 60] /Filter /ASCIIHexDecode /Length 5 >>\nstream\n9933>\nendstream"
            .to_vec(),
        b"<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /CsSpotK /BitsPerComponent 4 \
          /Filter /ASCIIHexDecode /Length 3 >>\nstream\n93>\nendstream"
            .to_vec(),
        b"<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /CsAll /BitsPerComponent 8 \
          /Filter /ASCIIHexDecode /Length 3 >>\nstream\n99>\nendstream"
            .to_vec(),
        b"<< /Type /XObject /Subtype /Image /Width 21 0 R /Height 21 0 R /ColorSpace /CsSpotK /BitsPerComponent 8 \
          /Filter /ASCIIHexDecode /Length 5 >>\nstream\n9933>\nendstream"
            .to_vec(),
        b"1".to_vec(),
        b"<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /CsSpotK /BitsPerComponent 8 \
          /Mask 23 0 R /Filter /ASCIIHexDecode /Length 5 >>\nstream\n9933>\nendstream"
            .to_vec(),
        b"<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ImageMask true /BitsPerComponent 1 \
          /Filter /ASCIIHexDecode /Length 3 >>\nstream\nFF>\nendstream"
            .to_vec(),
        b"<< /Type /XObject /Subtype /Image /Width 2000000000 /Height 2000000000 /ColorSpace /CsSpotK \
          /BitsPerComponent 8 /Filter /ASCIIHexDecode /Length 5 >>\nstream\n9933>\nendstream"
            .to_vec(),
    ];
    if output_intent {
        let icc = ink_cube_cmyk_icc();
        let mut body = format!("<< /N 4 /Length {} >>\nstream\n", icc.len()).into_bytes();
        body.extend_from_slice(&icc);
        body.extend_from_slice(b"\nendstream");
        bodies.push(body);
    }
    let mut buf: Vec<u8> = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        offsets.push(buf.len());
        buf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        buf.extend_from_slice(body);
        buf.extend_from_slice(b"\nendobj\n");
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

/// A transparency group form painting `body`, for a luminosity soft mask.
fn mask_form(body: &str) -> Vec<u8> {
    format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Group << /S /Transparency /CS /DeviceGray >> \
         /Resources << >> /Length {} >>\nstream\n{body}\nendstream",
        body.len()
    )
    .into_bytes()
}

/// The 16 corners of a CMYK-to-Lab LUT profile's CLUT, indexed by `c << 3 | m << 2 | y << 1 | k`
/// (Black varying fastest), each the colour naive ink overprint gives that corner (sRGB, adapted
/// to Lab D50) as `L, a, b` bytes. Zero ink is paper white and the SpotRed alternate `0 1 1 0` is
/// red, so a composite device renders a spot's simulated colour differently from the process
/// colour a plate rebuild lays down.
const INK_CUBE_CORNERS: [[u8; 3]; 16] = [
    [255, 128, 128], // paper
    [0, 128, 128],   // K
    [249, 112, 221], // Y
    [0, 128, 128],   // Y K
    [153, 222, 68],  // M
    [0, 128, 128],   // M K
    [138, 209, 198], // M Y — SpotRed's alternate
    [0, 128, 128],   // M Y K
    [231, 77, 113],  // C
    [0, 128, 128],   // C K
    [224, 49, 209],  // C Y
    [0, 128, 128],   // C Y K
    [75, 196, 16],   // C M
    [0, 128, 128],   // C M K
    [0, 128, 128],   // C M Y
    [0, 128, 128],   // C M Y K
];

/// A CMYK-to-Lab LUT profile built from [`INK_CUBE_CORNERS`] (the shape of `test_46_round5`'s
/// helper, with per-corner colours instead of one lightness).
fn ink_cube_cmyk_icc() -> Vec<u8> {
    let (in_chan, out_chan, grid) = (4u8, 3u8, 2u8);
    let mut lut = Vec::new();
    lut.extend_from_slice(&0x6d66_7431u32.to_be_bytes());
    lut.extend_from_slice(&0u32.to_be_bytes());
    lut.extend_from_slice(&[in_chan, out_chan, grid, 0]);
    for v in [0x0001_0000i32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x0001_0000] {
        lut.extend_from_slice(&(v as u32).to_be_bytes());
    }
    for _ in 0..in_chan {
        lut.extend(0..=255u8);
    }
    for corner in INK_CUBE_CORNERS {
        lut.extend_from_slice(&corner);
    }
    for _ in 0..out_chan {
        lut.extend(0..=255u8);
    }
    let mut profile = vec![0u8; 128];
    let total_size = 128 + 4 + 12 + lut.len() as u32;
    profile[0..4].copy_from_slice(&total_size.to_be_bytes());
    profile[8..12].copy_from_slice(&0x0240_0000u32.to_be_bytes());
    profile[12..16].copy_from_slice(b"prtr");
    profile[16..20].copy_from_slice(b"CMYK");
    profile[20..24].copy_from_slice(b"Lab ");
    profile[36..40].copy_from_slice(b"acsp");
    profile[68..72].copy_from_slice(&0x0000_F6D6u32.to_be_bytes());
    profile[72..76].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    profile[76..80].copy_from_slice(&0x0000_D32Du32.to_be_bytes());
    profile.extend_from_slice(&1u32.to_be_bytes());
    profile.extend_from_slice(&0x4132_4230u32.to_be_bytes());
    profile.extend_from_slice(&144u32.to_be_bytes());
    profile.extend_from_slice(&(lut.len() as u32).to_be_bytes());
    profile.extend_from_slice(&lut);
    profile
}

fn count_pixels_with(content: &str, output_intent: bool, keep: impl Fn(&[u8]) -> bool) -> usize {
    let doc = PdfDocument::from_bytes(page(content, output_intent)).expect("parse");
    let mut options = RenderOptions::with_dpi(72);
    options.format = ImageFormat::RawRgba8;
    let image = render_page(&doc, 0, &options).expect("render");
    image.data.as_chunks::<4>().0.iter().filter(|px| keep(&px[..3])).count()
}

/// Pixels of a render on a transparent page, by straight (unpremultiplied) RGBA.
fn count_transparent_page_pixels(content: &str, keep: impl Fn(&[u8]) -> bool) -> usize {
    let doc = PdfDocument::from_bytes(page(content, false)).expect("parse");
    let mut options = RenderOptions::with_dpi(72);
    options.format = ImageFormat::RawRgba8;
    options.background = None;
    let image = render_page(&doc, 0, &options).expect("render");
    image.data.as_chunks::<4>().0.iter().filter(|px| keep(&px[..])).count()
}

fn count_pixels(content: &str, keep: impl Fn(&[u8]) -> bool) -> usize {
    count_pixels_with(content, false, keep)
}

fn red(rgb: &[u8]) -> bool {
    rgb[0] > 200 && rgb[1] < 80 && rgb[2] < 80
}

fn dark(rgb: &[u8]) -> bool {
    rgb.iter().all(|&v| v < 96)
}

/// The centre byte of each named plate, in the order given.
fn centre_plates<const N: usize>(content: &str, inks: [&str; N]) -> [u8; N] {
    centre_plates_with(content, false, inks)
}

fn centre_plates_with<const N: usize>(content: &str, output_intent: bool, inks: [&str; N]) -> [u8; N] {
    let doc = PdfDocument::from_bytes(page(content, output_intent)).expect("parse");
    let plates = render_separations(&doc, 0, 72).expect("render");
    inks.map(|ink| {
        let plate: &SeparationPlate = plates
            .iter()
            .find(|plate| plate.ink_name == ink)
            .unwrap_or_else(|| panic!("no {ink} plate"));
        plate.data[((plate.height / 2) * plate.width + plate.width / 2) as usize]
    })
}

const CMYK: [&str; 4] = ["Cyan", "Magenta", "Yellow", "Black"];
const TEXT: &str = "BT /F1 40 Tf 8 35 Td (HIH) Tj ET";

#[test]
fn spot_only_overprinted_text_keeps_its_alternate_colour_on_the_raster() {
    let color = "/CsSpot cs 1 scn";
    let plain = count_pixels(&format!("{color} {TEXT}"), red);
    let overprinted = count_pixels(&format!("/OP1 gs {color} {TEXT}"), red);
    assert!(plain > 200, "the control text must render: {plain} red pixels");
    assert!(overprinted * 10 >= plain * 9, "{overprinted} of {plain} red pixels");
}

#[test]
fn spot_only_overprinted_text_darkens_a_cyan_backdrop_instead_of_knocking_it_out() {
    // Overprinted, the spot ink lies on the Cyan: the simulated inks multiply to a near black. ~keep
    let backdrop = "1 0 0 0 k 0 0 100 100 re f";
    let color = "/CsSpot cs 1 scn";
    let knocked_out = count_pixels(&format!("{backdrop} {color} {TEXT}"), red);
    let overprinted = count_pixels(&format!("{backdrop} /OP1 gs {color} {TEXT}"), dark);
    assert!(
        knocked_out > 200,
        "the control text must render: {knocked_out} red pixels"
    );
    assert_eq!(count_pixels(backdrop, dark), 0, "the Cyan backdrop alone is not dark");
    assert!(
        overprinted * 10 >= knocked_out * 9,
        "{overprinted} of {knocked_out} dark pixels"
    );
}

#[test]
fn spot_only_overprint_leaves_the_process_plates_to_the_backdrop() {
    let plates = centre_plates(
        "1 0 0 0 k 0 0 100 100 re f /OPh gs /CsSpot cs 1 scn 0 0 100 100 re f",
        ["Cyan", "Magenta", "Yellow", "Black", "SpotRed"],
    );
    assert_eq!(plates, [255, 0, 0, 0, 128], "C, M, Y, K and SpotRed plates");
}

#[test]
fn an_overprinted_all_separation_paints_every_process_plate() {
    let plates = centre_plates(
        "1 0 0 0 k 0 0 100 100 re f /CsSpot cs 1 scn 0 0 1 1 re f /OPh gs /CsAll cs 1 scn 0 0 100 100 re f",
        ["Cyan", "Magenta", "Yellow", "Black", "SpotRed"],
    );
    assert_eq!(plates, [255, 128, 128, 128, 128], "C, M, Y, K and SpotRed plates");
}

#[test]
fn an_overprinted_all_registration_mark_reaches_the_raster() {
    let mark = "/CsAll cs 1 scn 10 10 80 80 re f";
    let plain = count_pixels(mark, dark);
    assert_eq!(plain, 80 * 80, "the control mark must render");
    assert_eq!(count_pixels(&format!("/OP1 gs {mark}"), dark), plain);
}

#[test]
fn overprinted_text_in_an_uncoloured_pattern_over_a_black_separation_paints_its_glyphs() {
    let color = "/PatK cs 1 /TileP scn";
    let plain = count_pixels(&format!("{color} {TEXT}"), dark);
    let overprinted = count_pixels(&format!("/OP1 gs {color} {TEXT}"), dark);
    assert!(plain > 200, "the control text must render: {plain} dark pixels");
    assert!(overprinted * 10 >= plain * 9, "{overprinted} of {plain} dark pixels");
}

#[test]
fn overprinted_text_in_an_uncoloured_pattern_over_a_process_devicen_paints_its_glyphs() {
    let color = "/PatN cs .75 .68 .67 .9 /TileP scn";
    let plain = count_pixels(&format!("{color} {TEXT}"), dark);
    let overprinted = count_pixels(&format!("/OP1 gs {color} {TEXT}"), dark);
    assert!(plain > 200, "the control text must render: {plain} dark pixels");
    assert!(overprinted * 10 >= plain * 9, "{overprinted} of {plain} dark pixels");
}

#[test]
fn an_overprinted_image_keeps_its_colour_under_a_white_rgb_fill() {
    let image = "q 100 0 0 100 0 0 cm /Im1 Do Q";
    let plain = count_pixels(image, red);
    assert_eq!(plain, 100 * 100, "the control image must cover the page");
    assert_eq!(count_pixels(&format!("1 1 1 rg /OP1 gs {image}"), red), plain);
}

#[test]
fn an_overprinted_shading_keeps_its_colour_under_a_white_rgb_fill() {
    let plain = count_pixels("/Sh1 sh", red);
    assert_eq!(plain, 100 * 100, "the control shading must cover the page");
    assert_eq!(count_pixels("1 1 1 rg /OP1 gs /Sh1 sh", red), plain);
}

#[test]
fn an_image_writes_its_own_process_colour_into_the_plates() {
    // A zero-ink OPM 1 overprint keeps every plate (Table 149 row 1), so the plates show what the
    // image left there: its red, not the Cyan it covered. ~keep
    let plates = centre_plates(
        "1 0 0 0 k 0 0 100 100 re f q 100 0 0 100 0 0 cm /Im1 Do Q /OPh gs 0 0 0 0 k 0 0 100 100 re f",
        CMYK,
    );
    assert_eq!(plates, [0, 255, 255, 0], "C, M, Y, K plates");
}

#[test]
fn a_shading_writes_its_own_process_colour_into_the_plates() {
    let plates = centre_plates(
        "1 0 0 0 k 0 0 100 100 re f /Sh1 sh /OPh gs 0 0 0 0 k 0 0 100 100 re f",
        CMYK,
    );
    assert_eq!(plates, [0, 255, 255, 0], "C, M, Y, K plates");
}

#[test]
fn an_image_does_not_write_the_fill_spot_ink_into_its_footprint() {
    let plates = centre_plates("/CsSpot cs 1 scn /Half gs q 100 0 0 100 0 0 cm /Im1 Do Q", ["SpotRed"]);
    assert_eq!(plates, [0], "SpotRed plate");
}

#[test]
fn a_translucent_image_composes_its_own_colour_not_the_cmyk_fill() {
    // Half red over white is pink; composing the Cyan fill instead renders Cyan, not pink. ~keep
    let pink = |rgb: &[u8]| rgb[0] > 200 && (100..160).contains(&rgb[1]) && (100..160).contains(&rgb[2]);
    let image = "q 100 0 0 100 0 0 cm /Im1 Do Q";
    assert_eq!(count_pixels_with(&format!("/Half gs {image}"), true, pink), 100 * 100);
    assert_eq!(
        count_pixels_with(&format!("1 0 0 0 k /Half gs {image}"), true, pink),
        100 * 100
    );
}

#[test]
fn a_translucent_shading_composes_its_own_colour_not_the_cmyk_fill() {
    let pink = |rgb: &[u8]| rgb[0] > 200 && (100..160).contains(&rgb[1]) && (100..160).contains(&rgb[2]);
    assert_eq!(count_pixels_with("/Half gs /Sh1 sh", true, pink), 100 * 100);
    assert_eq!(count_pixels_with("1 0 0 0 k /Half gs /Sh1 sh", true, pink), 100 * 100);
}

#[test]
fn an_overprinted_stencil_mask_filled_with_a_shading_pattern_keeps_the_shading_colour() {
    let mask = "/Pattern cs /ShP scn q 100 0 0 100 0 0 cm /Im2 Do Q";
    let plain = count_pixels(mask, red);
    assert_eq!(plain, 100 * 100, "the control mask must paint the shading");
    assert_eq!(count_pixels(&format!("/OP1 gs {mask}"), red), plain);
}

#[test]
fn an_overprinted_inline_stencil_mask_keeps_the_cyan_backdrop_its_black_separation_does_not_name() {
    // Half Black over full Cyan, as `overprint_devicen_process_black` checks for an XObject mask. ~keep
    let cyan_and_black = |rgb: &[u8]| rgb[0] < 32 && rgb[1] < 130 && rgb[2] > 64 && rgb[2] > rgb[1];
    let backdrop = "1 0 0 0 k 0 0 100 100 re f";
    let mask = "/CsK cs .5 scn q 100 0 0 100 0 0 cm BI /IM true /W 8 /H 8 /BPC 1 /F /AHx ID 0000000000000000> EI Q";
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
fn a_partial_process_devicen_keeps_the_process_plates_it_does_not_name() {
    let plates = centre_plates(
        "0 0 0 1 k 0 0 100 100 re f /OPh gs /CsCM cs 1 1 scn 0 0 100 100 re f",
        CMYK,
    );
    assert_eq!(plates, [128, 128, 0, 255], "C, M, Y, K plates");
}

#[test]
fn spot_only_overprinted_text_on_a_transparent_page_keeps_its_alternate_colour() {
    let opaque_red = |rgba: &[u8]| rgba[3] > 200 && red(&rgba[..3]);
    let color = "/CsSpot cs 1 scn";
    let plain = count_transparent_page_pixels(&format!("{color} {TEXT}"), opaque_red);
    let overprinted = count_transparent_page_pixels(&format!("/OP1 gs {color} {TEXT}"), opaque_red);
    assert!(plain > 200, "the control text must render: {plain} red pixels");
    assert!(overprinted * 10 >= plain * 9, "{overprinted} of {plain} red pixels");
}

#[test]
fn an_overprinted_spot_shading_without_a_c0_endpoint_keeps_the_process_plates() {
    // A stitching function has no top-level /C0, so its inks cannot be read from the function;
    // the shading is still in a Separation space and must keep the Cyan plate (Table 149). ~keep
    // The corner fill only references SpotRed for `render_separations`. ~keep
    let plates = centre_plates(
        "1 0 0 0 k 0 0 100 100 re f /CsSpot cs 1 scn 0 0 1 1 re f /OPh gs /ShSpot sh",
        ["Cyan", "Magenta", "Yellow", "Black", "SpotRed"],
    );
    assert_eq!(plates, [255, 0, 0, 0, 128], "C, M, Y, K and SpotRed plates");
}

#[test]
fn overprinted_text_in_an_uncoloured_pattern_over_a_spot_separation_keeps_the_cyan_backdrop() {
    let backdrop = "1 0 0 0 k 0 0 100 100 re f";
    let color = "/PatSpot cs 1 /TileP scn";
    let knocked_out = count_pixels(&format!("{backdrop} {color} {TEXT}"), red);
    let overprinted = count_pixels(&format!("{backdrop} /OP1 gs {color} {TEXT}"), dark);
    assert!(
        knocked_out > 200,
        "the control text must render: {knocked_out} red pixels"
    );
    assert!(
        overprinted * 10 >= knocked_out * 9,
        "{overprinted} of {knocked_out} dark pixels"
    );
}

#[test]
fn a_translucent_white_image_over_a_spot_fill_writes_no_process_ink() {
    // The overprinted spot fill leaves the process plates empty but shows red on the raster; the
    // image's own white, not the pink composite, is what reaches the plates. The corner fill only
    // references the process plates, which `render_separations` leaves blank otherwise. ~keep
    let plates = centre_plates(
        "0 0 0 0 k 0 0 1 1 re f /OP1 gs /CsSpot cs 1 scn 0 0 100 100 re f /Half gs q 100 0 0 100 0 0 cm /Im3 Do Q",
        CMYK,
    );
    assert_eq!(plates, [0, 0, 0, 0], "C, M, Y, K plates");
}

#[test]
fn a_masked_out_image_leaves_the_process_plates_to_the_backdrop() {
    let plates = centre_plates(
        "1 0 0 0 k 0 0 100 100 re f /Masked gs q 100 0 0 100 0 0 cm /Im3 Do Q",
        CMYK,
    );
    assert_eq!(plates, [255, 0, 0, 0], "C, M, Y, K plates");
}

#[test]
fn a_white_image_under_multiply_leaves_the_process_plates_to_the_backdrop() {
    let plates = centre_plates(
        "1 0 0 0 k 0 0 100 100 re f /Mul gs q 100 0 0 100 0 0 cm /Im3 Do Q",
        CMYK,
    );
    assert_eq!(plates, [255, 0, 0, 0], "C, M, Y, K plates");
}

#[test]
fn a_masked_out_inline_stencil_mask_paints_nothing() {
    let mask = "1 0 0 rg q 100 0 0 100 0 0 cm BI /IM true /W 8 /H 8 /BPC 1 /F /AHx ID 0000000000000000> EI Q";
    assert_eq!(count_pixels(mask, red), 100 * 100, "the control mask must paint");
    assert_eq!(count_pixels(&format!("/Masked gs {mask}"), red), 0);
}

// Follow-ups of #3530 (#3557). ~keep

#[test]
fn an_inline_stencil_matching_its_backdrop_still_writes_its_spot_ink() {
    // SpotRed's alternate is the DeviceCMYK red under it, so the stencil changes no pixel and only
    // its own coverage finds it. ~keep
    let plates = centre_plates(
        "0 1 1 0 k 0 0 100 100 re f /CsSpot cs 1 scn q 100 0 0 100 0 0 cm \
         BI /IM true /W 8 /H 8 /BPC 1 /F /AHx ID 0000000000000000> EI Q",
        ["SpotRed"],
    );
    assert_eq!(plates, [255], "SpotRed plate");
}

#[test]
fn an_inline_image_writes_its_own_process_colour_into_the_plates() {
    let plates = centre_plates(
        "1 0 0 0 k 0 0 100 100 re f q 100 0 0 100 0 0 cm BI /W 1 /H 1 /CS /RGB /BPC 8 /F /AHx ID FF0000> EI Q \
         /OPh gs 0 0 0 0 k 0 0 100 100 re f",
        CMYK,
    );
    assert_eq!(plates, [0, 255, 255, 0], "C, M, Y, K plates");
}

#[test]
fn an_image_under_a_half_soft_mask_writes_half_its_process_colour() {
    let plates = centre_plates(
        "1 0 0 0 k 0 0 100 100 re f /HalfMask gs q 100 0 0 100 0 0 cm /Im3 Do Q",
        CMYK,
    );
    // The mask's 0.5 grey rasterises as byte 128, so 127/255 of the Cyan stays. ~keep
    assert_eq!(plates, [127, 0, 0, 0], "C, M, Y, K plates");
}

#[test]
fn a_spot_fill_knocks_out_the_process_plates_instead_of_a_stale_colour() {
    let plates = centre_plates(
        "1 0 0 0 k 0 0 100 100 re f /CsSpot cs 1 scn 0 0 100 100 re f /Half gs",
        ["Cyan", "Magenta", "Yellow", "Black", "SpotRed"],
    );
    assert_eq!(plates, [0, 0, 0, 0, 255], "C, M, Y, K and SpotRed plates");
}

#[test]
fn a_black_separation_fill_writes_only_the_black_plate() {
    let plates = centre_plates(
        "1 0 0 0 k 0 0 100 100 re f /CsK cs 1 scn 0 0 100 100 re f /Half gs",
        CMYK,
    );
    assert_eq!(plates, [0, 0, 0, 255], "C, M, Y, K plates");
}

#[test]
fn overprinted_text_in_a_spot_and_black_devicen_shows_its_spot_part_on_the_raster() {
    // Knocked out, SpotRed with half Black is a dark red; overprinted, the red must not vanish
    // into the grey of the Black alone. ~keep
    let dark_red = |rgb: &[u8]| rgb[0] > 60 && i32::from(rgb[0]) > i32::from(rgb[1]) + 40 && rgb[1] < 96;
    let color = "/CsSpotK cs 1 .5 scn";
    let plain = count_pixels(&format!("{color} {TEXT}"), dark_red);
    let overprinted = count_pixels(&format!("/OP1 gs {color} {TEXT}"), dark_red);
    assert!(plain > 200, "the control text must render: {plain} dark red pixels");
    assert!(
        overprinted * 10 >= plain * 9,
        "{overprinted} of {plain} dark red pixels"
    );
}

#[test]
fn a_spot_image_writes_its_own_tint_into_its_spot_plate() {
    let plates = centre_plates(
        "/CsSpot cs 0.2 scn /Half gs q 100 0 0 100 0 0 cm /Im4 Do Q",
        ["SpotRed"],
    );
    assert_eq!(plates, [77], "SpotRed plate: half of the 0.6 sample");
}

#[test]
fn a_devicen_image_writes_its_own_spot_tint_into_its_spot_plate() {
    let plates = centre_plates(
        "/CsSpot cs 0.2 scn /Half gs q 100 0 0 100 0 0 cm /Im5 Do Q",
        ["SpotRed", "Black"],
    );
    assert_eq!(
        plates,
        [77, 26],
        "SpotRed and Black plates: half of the 0.6 and 0.2 samples"
    );
}

#[test]
fn an_inline_image_under_a_hiding_soft_mask_leaves_the_plates_and_the_raster() {
    let backdrop = "1 0 0 0 k 0 0 100 100 re f";
    let image = "q 100 0 0 100 0 0 cm BI /W 1 /H 1 /CS /RGB /BPC 8 /F /AHx ID FFFFFF> EI Q";
    assert_eq!(
        centre_plates(&format!("{backdrop} /Masked gs {image}"), CMYK),
        [255, 0, 0, 0]
    );
    let white = |rgb: &[u8]| rgb.iter().all(|&v| v > 240);
    assert_eq!(
        count_pixels(&format!("{backdrop} {image}"), white),
        100 * 100,
        "the control image paints"
    );
    assert_eq!(count_pixels(&format!("{backdrop} /Masked gs {image}"), white), 0);
}

#[test]
fn a_colour_keyed_devicen_image_writes_no_ink_where_the_key_hides_it() {
    let plates = centre_plates("/Half gs q 100 0 0 100 0 0 cm /Im6 Do Q", ["SpotRed", "Black"]);
    assert_eq!(plates, [0, 0], "SpotRed and Black plates");
}

#[test]
fn a_four_bit_devicen_image_writes_its_spot_tint() {
    // Samples 9 and 3 of 15 are tints 0.6 and 0.2. ~keep
    let plates = centre_plates("/Half gs q 100 0 0 100 0 0 cm /Im7 Do Q", ["SpotRed", "Black"]);
    assert_eq!(plates, [77, 26], "SpotRed and Black plates");
}

#[test]
fn selecting_the_one_image_on_a_sidecar_page_renders() {
    let doc = PdfDocument::from_bytes(page("/Half gs q 100 0 0 100 0 0 cm /Im1 Do Q", true)).expect("parse");
    let image = xberg_native_pdf::object::ObjectRef::new(6, 0);
    let rendered = xberg_native_pdf::rendering::render_image_paint_luminance(&doc, 0, 72, 1 << 30, image, Some(true));
    assert!(rendered.is_ok(), "{rendered:?}");
}

#[test]
fn a_masked_out_devicen_image_leaves_the_process_plates() {
    let plates = centre_plates(
        "1 0 0 0 k 0 0 100 100 re f /Masked gs q 100 0 0 100 0 0 cm /Im5 Do Q",
        CMYK,
    );
    assert_eq!(plates, [255, 0, 0, 0], "C, M, Y, K plates");
}

#[test]
fn a_stencil_mask_writes_its_process_fill_into_the_plates() {
    let xobject = centre_plates("/Half gs 1 0 0 0 k q 100 0 0 100 0 0 cm /Im2 Do Q", CMYK);
    assert_eq!(xobject, [128, 0, 0, 0], "C, M, Y, K plates under an image-mask XObject");
    let inline = centre_plates(
        "/Half gs 1 0 0 0 k q 100 0 0 100 0 0 cm BI /IM true /W 8 /H 8 /BPC 1 /F /AHx ID 0000000000000000> EI Q",
        CMYK,
    );
    assert_eq!(inline, [128, 0, 0, 0], "C, M, Y, K plates under an inline stencil");
}

#[test]
fn an_all_separation_image_writes_every_plate() {
    let plates = centre_plates(
        "/CsSpot cs 1 scn 0 0 1 1 re f /Half gs q 100 0 0 100 0 0 cm /Im8 Do Q",
        ["Cyan", "Magenta", "Yellow", "Black", "SpotRed"],
    );
    assert_eq!(plates, [77, 77, 77, 77, 77], "C, M, Y, K and SpotRed plates");
}

#[test]
fn a_devicen_image_without_overprint_erases_the_process_plates_it_does_not_name() {
    let plates = centre_plates(
        "1 0 0 0 k 0 0 100 100 re f /Half gs q 100 0 0 100 0 0 cm /Im5 Do Q",
        ["Cyan", "Magenta", "Yellow", "Black", "SpotRed"],
    );
    assert_eq!(plates, [128, 0, 0, 26, 77], "C, M, Y, K and SpotRed plates");
}

#[test]
fn a_devicen_image_with_indirect_dimensions_writes_its_spot_tint() {
    let plates = centre_plates("/Half gs q 100 0 0 100 0 0 cm /Im9 Do Q", ["SpotRed", "Black"]);
    assert_eq!(plates, [77, 26], "SpotRed and Black plates");
}

#[test]
fn a_devicen_image_behind_a_hiding_stencil_mask_writes_no_ink() {
    let plates = centre_plates("/Half gs q 100 0 0 100 0 0 cm /Im10 Do Q", ["SpotRed", "Black"]);
    assert_eq!(plates, [0, 0], "SpotRed and Black plates");
}

#[test]
fn a_masked_out_stencil_on_the_compose_first_path_leaves_the_process_plates() {
    // A CMYK fill under a soft mask with an OutputIntent composes first, which writes the plates. ~keep
    let plates = centre_plates_with("/Masked gs 1 0 0 0 k q 100 0 0 100 0 0 cm /Im2 Do Q", true, CMYK);
    assert_eq!(plates, [0, 0, 0, 0], "C, M, Y, K plates");
}

#[test]
#[ignore = "unimplemented: a stencil filled with a shading pattern writes no plate colour"]
fn a_stencil_filled_with_a_shading_pattern_writes_the_pattern_colour() {
    // The red shading at half opacity over full Cyan: the Cyan halves and the red's Magenta and
    // Yellow reach half. Needs the stencil replayed with its pattern frame before the plate write. ~keep
    let plates = centre_plates(
        "1 0 0 0 k 0 0 100 100 re f /Half gs /Pattern cs /ShP scn q 100 0 0 100 0 0 cm /Im2 Do Q",
        CMYK,
    );
    assert_eq!(plates, [128, 128, 128, 0], "C, M, Y, K plates");
}

#[test]
fn a_devicen_image_too_large_to_replay_is_skipped() {
    let doc = PdfDocument::from_bytes(page("/Half gs q 100 0 0 100 0 0 cm /Huge Do Q", false)).expect("parse");
    assert!(render_separations(&doc, 0, 72).is_ok());
}

// Overprint gaps of #3557 left for a follow-up; not part of #3570's spot simulation. ~keep

#[test]
fn a_spot_overprint_stays_on_the_raster_after_a_zero_ink_process_overprint() {
    // On an OutputIntent page the zero-ink OPM 1 fill rebuilds the raster from the process plates,
    // which hold no spot ink: the red the spot overprint laid must survive it. ~keep
    let reddish = |rgb: &[u8]| i32::from(rgb[0]) > i32::from(rgb[1]) + 40 && i32::from(rgb[0]) > i32::from(rgb[2]) + 40;
    let zero_ink = "0 0 0 0 k 0 0 100 100 re f";
    let spot = "/OP1 gs /CsSpot cs 1 scn 0 0 100 100 re f";
    assert_eq!(
        count_pixels_with(zero_ink, true, reddish),
        0,
        "the zero-ink rebuild is paper white"
    );
    assert_eq!(
        count_pixels_with(spot, true, reddish),
        100 * 100,
        "the spot overprint lays red"
    );
    assert_eq!(
        count_pixels_with(&format!("{spot} {zero_ink}"), true, reddish),
        100 * 100,
        "the spot overprint survives the rebuild"
    );
}

#[test]
#[ignore = "unimplemented: a multi-colorant DeviceN shading writes no lane colour"]
fn a_two_colorant_devicen_shading_writes_its_tints_per_pixel() {
    // At the centre the function is half way: SpotRed 0.5 and Black 0.25, at half opacity. ~keep
    let plates = centre_plates("/CsSpot cs 1 scn 0 0 1 1 re f /Half gs /ShSK sh", ["SpotRed", "Black"]);
    assert!(
        plates[0].abs_diff(64) <= 1 && plates[1].abs_diff(32) <= 1,
        "SpotRed and Black plates: {plates:?}"
    );
}
