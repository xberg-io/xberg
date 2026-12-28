//! The bound on the work tiling patterns may cause on one page.

use super::*;
use crate::ResourceLimits;
use crate::document::PdfDocument;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A 100 x 100 page filled with a 10 x 10 pattern whose left half is red.
fn patterned_page(limits: ResourceLimits) -> PdfDocument {
    let stream = |dict: &str, data: &str| format!("<< {dict} /Length {} >>\nstream\n{data}\nendstream", data.len());
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R \
         /Resources << /Pattern << /P 5 0 R >> >> >>"
            .to_string(),
        stream("", "/Pattern cs /P scn 0 0 100 100 re f"),
        stream(
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 \
             /Resources << >>",
            "1 0 0 rg 0 0 5 10 re f",
        ),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for offset in &offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        )
        .as_bytes(),
    );
    PdfDocument::from_bytes_with_limits(pdf, limits).expect("valid synthetic PDF")
}

/// The pixels at x = 2, under the red half of a tile, and x = 7, under the empty half.
fn halves(renderer: &mut PageRenderer, doc: &PdfDocument) -> ([u8; 4], [u8; 4]) {
    let image = renderer.render_page(doc, 0).expect("render");
    let pixel = |x: usize| {
        let at = (50 * 100 + x) * 4;
        <[u8; 4]>::try_from(&image.data[at..at + 4]).expect("four bytes")
    };
    (pixel(2), pixel(7))
}

#[test]
fn tiles_past_the_page_budget_are_painted_flat() {
    let doc = patterned_page(ResourceLimits::default());
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    let (red, empty) = halves(&mut renderer, &doc);
    assert_eq!((red, empty), ([255, 0, 0, 255], [255, 255, 255, 255]));

    // Enough for the cell raster and not for its tiles. ~keep
    renderer.tiling_work_limit = 5_000;
    let (left, right) = halves(&mut renderer, &doc);

    assert_eq!(left, right, "a flat fill has no halves");
    assert_ne!(right, [255, 255, 255, 255], "the average colour is painted");
}

#[test]
fn a_coloured_pattern_with_no_budget_left_paints_nothing() {
    let doc = patterned_page(ResourceLimits::default());
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    renderer.tiling_work_limit = 0;

    let pixels = halves(&mut renderer, &doc);

    assert_eq!(pixels, ([255, 255, 255, 255], [255, 255, 255, 255]));
}

#[test]
fn the_interrupt_is_asked_between_tiles() {
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&asked);
    let limits = ResourceLimits::default().with_interrupt(move || {
        counter.fetch_add(1, Ordering::Relaxed);
        false
    });
    let doc = patterned_page(limits);
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());

    renderer.render_page(&doc, 0).expect("render");

    assert!(asked.load(Ordering::Relaxed) >= 100, "one question per tile at least");
}
