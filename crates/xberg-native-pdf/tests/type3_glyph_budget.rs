//! A page draws a bounded number of Type 3 glyph procedures: a glyph that shows its own font
//! multiplies at every level, so the depth limit alone does not bound the work.

use xberg_native_pdf::document::PdfDocument;
use xberg_native_pdf::rendering::{RenderOptions, render_page};

const BUDGET: usize = 50_000;

/// A classic-xref PDF holding `objects` as `1 0 obj`, `2 0 obj`, ... with object 1 the catalog.
fn pdf(objects: &[&str]) -> Vec<u8> {
    let mut buf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(buf.len());
        buf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = buf.len();
    let size = offsets.len() + 1;
    buf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        buf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    buf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    buf
}

fn stream(content: &str) -> String {
    format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len())
}

/// A non-isolated group blended with `Multiply` is painted twice: once for colour, once for its
/// source alpha. Both passes must draw the same glyphs.
#[test]
fn a_replayed_group_draws_its_last_budgeted_glyph() {
    let empty = stream("0 0 d0");
    let square = stream("1000 0 d0 1 0 0 rg 0 0 1000 1000 re f");
    let content = stream(&format!("BT /F 10 Tf ({}) Tj ET /M gs /X Do", "a".repeat(BUDGET - 1)));
    let form = "BT /F 20 Tf 10 10 Td (b) Tj ET";
    let form = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 40 40] /Group << /S /Transparency >> \
         /Resources << /Font << /F 5 0 R >> >> /Length {} >>\nstream\n{form}\nendstream",
        form.len()
    );
    let file = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 40] /Contents 4 0 R /Resources << /Font << /F 5 0 R >> \
         /ExtGState << /M << /BM /Multiply >> >> /XObject << /X 8 0 R >> >> >>",
        &content,
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
         /CharProcs << /a 6 0 R /b 7 0 R >> /Encoding << /Differences [97 /a /b] >> /FirstChar 97 \
         /LastChar 98 /Widths [0 1000] >>",
        &empty,
        &square,
        &form,
    ]);
    assert!(red_at_the_square(file));
}

fn red_at_the_square(file: Vec<u8>) -> bool {
    let doc = PdfDocument::from_bytes(file).expect("fixture parses");
    let page = render_page(&doc, 0, &RenderOptions::with_dpi(72).as_raw()).expect("render page 0");
    let i = ((20 * page.width + 20) * 4) as usize;
    page.data[i..i + 3] == [255, 0, 0]
}

/// Whether the red square glyph `b`, shown after `before` empty `a` glyphs, is painted.
fn square_painted_after(before: usize) -> bool {
    let empty = stream("0 0 d0");
    let square = stream("1000 0 d0 1 0 0 rg 0 0 1000 1000 re f");
    let content = stream(&format!(
        "BT /F 10 Tf ({}) Tj ET BT /F 20 Tf 10 10 Td (b) Tj ET",
        "a".repeat(before)
    ));
    let file = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 40] /Contents 4 0 R /Resources << /Font << /F 5 0 R >> >> >>",
        &content,
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
         /CharProcs << /a 6 0 R /b 7 0 R >> /Encoding << /Differences [97 /a /b] >> /FirstChar 97 \
         /LastChar 98 /Widths [0 1000] >>",
        &empty,
        &square,
    ]);
    red_at_the_square(file)
}

#[test]
fn glyphs_past_the_per_page_budget_are_not_drawn() {
    assert!(
        square_painted_after(10),
        "control: the square is painted within the budget"
    );
    assert!(!square_painted_after(BUDGET));
}
