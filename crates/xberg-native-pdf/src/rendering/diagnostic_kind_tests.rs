//! A render that loses a glyph or an image says so in the diagnostic's kind.

use super::{OpEnv, PageRenderer};
use crate::diagnostics::{RenderDiagnostic, RenderDiagnosticKind};
use crate::document::PdfDocument;
use crate::rendering::{RenderOptions, render_separations};
use tiny_skia::{Pixmap, Transform};

/// A page painted by one image with the given dictionary entries and data.
fn image_page(image_entries: &str, samples: &[u8]) -> PdfDocument {
    let content = "0 0 0 1 k q 20 0 0 10 0 0 cm /Im0 Do Q";
    let data = String::from_utf8_lossy(samples);
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 20 10] /Contents 4 0 R \
         /Resources << /ColorSpace << /Cs /DeviceCMYK >> /XObject << /Im0 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!(
            "<< /Type /XObject /Subtype /Image {image_entries} /Length {} >>\nstream\n{data}\nendstream",
            data.len()
        ),
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    PdfDocument::from_bytes(bytes).expect("open the image page")
}

fn separation_diagnostics(document: &PdfDocument) -> Vec<RenderDiagnostic> {
    let (plates, diagnostics) = crate::diagnostics::collect(|| render_separations(document, 0, 72));
    plates.expect("render the plates");
    diagnostics
}

#[test]
fn an_image_left_off_the_separation_plates_is_reported_as_skipped() {
    // Two inks do not fit the unpacked sample formats, so these 4-bit samples stay packed. ~keep
    let packed_two_ink = image_page(
        "/Width 8 /Height 8 /BitsPerComponent 4 /ColorSpace \
         [/DeviceN [/First /Second] /DeviceCMYK << /FunctionType 2 /Domain [0 1] /N 1 >>]",
        &[b'0'; 64],
    );
    let eight_bit_mask = image_page("/Width 8 /Height 8 /ImageMask true /BitsPerComponent 8", b"00000000");

    for document in [packed_two_ink, eight_bit_mask] {
        let diagnostics = separation_diagnostics(&document);
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.kind == RenderDiagnosticKind::ImageSkipped),
            "{diagnostics:?}"
        );
    }
}

#[test]
fn a_four_bit_cmyk_image_is_painted_on_the_separation_plates() {
    // Every byte is 0x30, so each pixel is cyan 3, magenta 0, yellow 3, black 0 of 15. ~keep
    let document = image_page(
        "/Width 8 /Height 8 /BitsPerComponent 4 /ColorSpace /DeviceCMYK",
        &[b'0'; 128],
    );

    let (plates, diagnostics) = crate::diagnostics::collect(|| render_separations(&document, 0, 72));

    let centres: Vec<(String, u8)> = plates
        .expect("render the plates")
        .into_iter()
        .map(|plate| {
            let centre = (plate.height / 2 * plate.width + plate.width / 2) as usize;
            (plate.ink_name, plate.data[centre])
        })
        .collect();
    let expected = [("Cyan", 51), ("Magenta", 0), ("Yellow", 51), ("Black", 0)];
    assert_eq!(centres, expected.map(|(ink, tint)| (ink.to_string(), tint)));
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| diagnostic.kind != RenderDiagnosticKind::ImageSkipped),
        "{diagnostics:?}"
    );
}

#[test]
fn the_first_type3_glyph_past_the_page_limit_is_reported_as_lost_once() {
    let document = image_page("/Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray", b"0");
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72));
    renderer.type3_glyphs_left = 1;
    let mut pixmap = Pixmap::new(4, 4).expect("a small pixmap");
    let resources = crate::object::Object::Dictionary(Default::default());
    let mut draw = || {
        let (result, diagnostics) = crate::diagnostics::collect(|| {
            renderer.render_type3_glyph(
                &mut pixmap,
                b"",
                OpEnv {
                    base_transform: Transform::identity(),
                    doc: &document,
                    page_num: 0,
                    resources: &resources,
                },
                (0.0, 0.0, 0.0),
                None,
            )
        });
        result.expect("run the glyph");
        diagnostics
            .into_iter()
            .map(|diagnostic| diagnostic.kind)
            .collect::<Vec<_>>()
    };

    assert_eq!(draw(), [], "the last glyph the limit allows is drawn");
    assert_eq!(draw(), [RenderDiagnosticKind::GlyphLoss]);
    assert_eq!(draw(), []);
}
