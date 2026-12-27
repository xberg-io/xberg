//! The own-colour sidecar mirror converts every distinct colour of an image to process ink. On a
//! page with a CMYK OutputIntent each conversion must reuse one resolved transform: looking the
//! transform up hashes the whole profile, often megabytes, so a lookup per colour makes a
//! photograph take minutes (#3530).

use super::*;
use crate::color::CONTENT_HASHES;

const COLOURS: u32 = 512;

/// A CMYK-to-Lab LUT profile whose every colour maps to one lightness: a parseable CMYK
/// OutputIntent, whatever it renders.
pub(super) fn constant_cmyk_icc() -> Vec<u8> {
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
    for _ in 0..(grid as usize).pow(u32::from(in_chan)) {
        lut.extend_from_slice(&[135, 128, 128]);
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

/// A one-page document whose catalog declares a CMYK OutputIntent.
fn output_intent_doc() -> PdfDocument {
    output_intent_page("", "")
}

/// As [`output_intent_doc`], with the page's `resources` and `content`.
fn output_intent_page(resources: &str, content: &str) -> PdfDocument {
    let icc = constant_cmyk_icc();
    let mut bodies: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX \
          /OutputCondition (Constant) /DestOutputProfile 4 0 R >>] >>"
            .to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 5 0 R /Resources << {resources} >> >>")
            .into_bytes(),
    ];
    let mut profile = format!("<< /N 4 /Length {} >>\nstream\n", icc.len()).into_bytes();
    profile.extend_from_slice(&icc);
    profile.extend_from_slice(b"\nendstream");
    bodies.push(profile);
    bodies.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes());
    let mut buf = b"%PDF-1.7\n".to_vec();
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
    PdfDocument::from_bytes(buf).expect("parse")
}

/// Profile hashes taken by mirroring a one-row paint of `colours` distinct opaque colours.
fn hashes_for(doc: &PdfDocument, colours: u32) -> usize {
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    renderer.cmyk_sidecar = Some(CmykSidecar::new(colours, 1, Vec::new()));
    let mut paint = Pixmap::new(colours, 1).expect("pixmap");
    for (index, pixel) in paint.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *pixel = [(index % 256) as u8, (index / 256) as u8, 7, 255];
    }
    let gs = GraphicsState::default();
    let before = CONTENT_HASHES.with(std::cell::Cell::get);
    renderer.mirror_own_colour_paint_into_sidecar(&paint, None, &gs, doc);
    CONTENT_HASHES.with(std::cell::Cell::get) - before
}

#[test]
fn mirroring_many_colours_resolves_the_output_intent_transform_once() {
    let doc = output_intent_doc();
    assert!(
        doc.output_intent_cmyk_profile().is_some(),
        "the fixture must carry a CMYK OutputIntent"
    );
    assert_eq!(hashes_for(&doc, COLOURS), hashes_for(&doc, 1));
    assert!(
        hashes_for(&doc, COLOURS) <= 1,
        "{} profile hashes",
        hashes_for(&doc, COLOURS)
    );
}

/// A page with a press profile and overprint walks its whole colour plane for each path paint. A
/// render under a limit on that work refuses a page that needs more.
#[test]
fn a_render_over_its_work_limit_is_refused() {
    // Ten for each pixel of the plane. ~keep
    const PLANE: u64 = 10 * 139 * 139;
    let content: String = (0..20)
        .map(|i| format!("/GS0 gs 0 0 0 1 k {i} 10 1 1 re f\n"))
        .collect();
    let doc = output_intent_page("/ExtGState << /GS0 << /OP true /op true >> >>", &content);
    let render = |limit| {
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(100).as_raw()).without_text_ink();
        renderer.work_left = Some(limit);
        renderer.render_page(&doc, 0)
    };

    let refused = render(19 * PLANE).err().expect("twenty paints walk twenty planes");
    assert!(refused.to_string().contains("render_work"), "{refused}");
    assert_eq!(render(22 * PLANE).expect("within the limit").width, 139);
}
