//! Exact values of the plate walk and the page walk on the same pages: nested Forms, unbalanced
//! `q`/`Q`, nested marked content and `q` past the graphics-state cap. Black is `0 0 0 1 k` for the
//! plates, which take no ink from RGB, and `0 0 0 rg` for the page.

use super::{RenderOptions, render_page, render_separation};
use crate::PdfDocument;

const PLATE: Paints = Paints {
    black: "0 0 0 1 k",
    white: "0 0 0 0 k",
};
const PAGE: Paints = Paints {
    black: "0 0 0 rg",
    white: "1 1 1 rg",
};

#[derive(Clone, Copy)]
struct Paints {
    black: &'static str,
    white: &'static str,
}

/// A 100 by 100 point page painting `content`. `extras` are numbered from 5.
fn page(catalog: &str, resources: &str, content: &str, extras: &[String]) -> PdfDocument {
    let mut objects = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << {resources} >> >>"),
        stream("", content),
    ];
    objects.extend_from_slice(extras);
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f\r\n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n\r\n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    PdfDocument::from_bytes(pdf).unwrap()
}

fn stream(entries: &str, body: &str) -> String {
    format!("<< {entries} /Length {} >>\nstream\n{body}\nendstream", body.len())
}

fn form(resources: &str, body: &str) -> String {
    stream(
        &format!("/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << {resources} >>"),
        body,
    )
}

/// The black plate's values at the given columns of its middle row.
fn plate_at<const N: usize>(doc: &PdfDocument, columns: [usize; N]) -> [u8; N] {
    let plate = render_separation(doc, 0, "Black", 72).unwrap();
    assert_eq!((plate.width, plate.height), (100, 100));
    columns.map(|x| plate.data[50 * 100 + x])
}

/// The rendered page's RGBA pixels at the given columns of its middle row.
fn page_at<const N: usize>(doc: &PdfDocument, columns: [usize; N]) -> [[u8; 4]; N] {
    let image = render_page(doc, 0, &RenderOptions::with_dpi(72).as_raw()).unwrap();
    assert_eq!((image.width, image.height), (100, 100));
    columns.map(|x| {
        let start = (50 * 100 + x) * 4;
        [0, 1, 2, 3].map(|channel| image.data[start + channel])
    })
}

const INK: [u8; 4] = [0, 0, 0, 255];
const PAPER: [u8; 4] = [255, 255, 255, 255];

fn nested_forms(Paints { black, white }: Paints) -> PdfDocument {
    page(
        "",
        "/XObject << /Outer 5 0 R >>",
        &format!("{black} /Outer Do 60 0 20 100 re f"),
        &[
            form("/XObject << /Inner 6 0 R >>", &format!("q {white} Q /Inner Do")),
            form("", &format!("0 0 20 100 re f Q Q {white}")),
        ],
    )
}

#[test]
fn a_nested_form_inherits_the_colour_and_leaks_none_of_its_own() {
    assert_eq!(plate_at(&nested_forms(PLATE), [10, 40, 70]), [255, 0, 255]);
    assert_eq!(page_at(&nested_forms(PAGE), [10, 40, 70]), [INK, PAPER, INK]);
}

fn unbalanced(Paints { black, white }: Paints) -> PdfDocument {
    let content = format!("Q {black} q {white} 0 0 50 100 re W n Q Q Q 0 0 100 100 re f q");
    page("", "", &content, &[])
}

#[test]
fn unbalanced_save_and_restore_keep_the_colour_and_clip_of_their_level() {
    assert_eq!(plate_at(&unbalanced(PLATE), [25, 75]), [255, 255]);
    assert_eq!(page_at(&unbalanced(PAGE), [25, 75]), [INK, INK]);
}

fn hidden_layer(Paints { black, .. }: Paints) -> PdfDocument {
    let content =
        format!("{black} /OC /Hidden BDC q /Span BMC 0 0 50 100 re f EMC Q 0 0 50 100 re f EMC 50 0 50 100 re f");
    page(
        "/OCProperties << /OCGs [5 0 R] /D << /OFF [5 0 R] >> >>",
        "/Properties << /Hidden 5 0 R >>",
        &content,
        &["<< /Type /OCG /Name (Hidden) >>".to_string()],
    )
}

#[test]
fn a_hidden_layer_stays_hidden_through_nested_marked_content() {
    assert_eq!(plate_at(&hidden_layer(PLATE), [25, 75]), [0, 255]);
    assert_eq!(page_at(&hidden_layer(PAGE), [25, 75]), [PAPER, INK]);
}

fn clip_past_the_cap(Paints { black, .. }: Paints) -> PdfDocument {
    let content = format!("{black} {}q 0 0 50 100 re W n Q 0 0 100 100 re f", "q ".repeat(255));
    page("", "", &content, &[])
}

#[test]
fn a_clip_is_restored_past_the_graphics_state_cap() {
    assert_eq!(plate_at(&clip_past_the_cap(PLATE), [25, 75]), [255, 255]);
    assert_eq!(page_at(&clip_past_the_cap(PAGE), [25, 75]), [INK, INK]);
}
