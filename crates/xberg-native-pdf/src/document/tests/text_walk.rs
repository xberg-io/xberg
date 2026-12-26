//! Text spans across `q`/`Q`, Forms, marked content and inline images.

use super::super::*;
use super::common::pdf_from_objects;

/// Text, x, baseline, width, height and MCID of one span, the width to a hundredth of a point.
type Placed = (String, f32, f32, f32, f32, Option<u32>);

fn stream(dict: &str, data: &str) -> String {
    format!("<< {dict} /Length {} >>\nstream\n{data}\nendstream", data.len())
}

fn form(dict: &str, content: &str) -> String {
    stream(
        &format!("/Type /XObject /Subtype /Form /BBox [-1000 -1000 1000 1000] {dict}"),
        content,
    )
}

/// The spans of a page running `content`. `F1` is object 5, every glyph half an em wide, and `forms`
/// are objects 6 onwards, of which the page names those in `xobjects`.
fn placed_spans(content: &str, xobjects: &str, forms: &[String]) -> Vec<Placed> {
    let widths = vec!["500"; 95].join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> /XObject << {xobjects} >> >> >>"
        ),
        stream("", content),
        format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding \
             /FirstChar 32 /LastChar 126 /Widths [{widths}] >>"
        ),
    ];
    objects.extend_from_slice(forms);
    let doc = PdfDocument::from_bytes(pdf_from_objects(&objects)).unwrap();
    doc.extract_spans(0)
        .unwrap()
        .into_iter()
        .map(|span| {
            let bbox = span.bbox;
            let width = (bbox.width * 100.0).round() / 100.0;
            (span.text, bbox.x, bbox.y, width, bbox.height, span.mcid)
        })
        .collect()
}

fn placed(text: &str, x: f32, y: f32, width: f32, height: f32, mcid: Option<u32>) -> Placed {
    (text.to_string(), x, y, width, height, mcid)
}

fn show(x: u32, y: u32, text: &str) -> String {
    format!("BT /F1 10 Tf {x} {y} Td ({text}) Tj ET")
}

#[test]
fn should_place_the_text_of_nested_forms_and_return_to_each_caller() {
    let content = format!(
        "q 1 0 0 1 100 0 cm /Outer Do {} Q {}",
        show(0, 560, "page"),
        show(72, 520, "after")
    );
    let outer = form(
        "/Matrix [1 0 0 1 10 0] /Resources << /Font << /F1 5 0 R >> /XObject << /Inner 7 0 R >> >>",
        &format!(
            "{} q 1 0 0 1 0 -20 cm /Inner Do Q {}",
            show(0, 700, "outer"),
            show(0, 600, "back")
        ),
    );
    let inner = form(
        "/Matrix [1 0 0 1 0 -5]",
        &format!("q 1 0 0 1 1 0 cm Q {}", show(0, 660, "inner")),
    );

    assert_eq!(
        placed_spans(&content, "/Outer 6 0 R", &[outer, inner]),
        [
            placed("outer", 110.0, 700.0, 25.0, 10.0, None),
            placed("inner", 110.0, 635.0, 25.0, 10.0, None),
            placed("back", 110.0, 600.0, 20.0, 10.0, None),
            placed("page", 100.0, 560.0, 20.0, 10.0, None),
            placed("after", 72.0, 520.0, 25.0, 10.0, None),
        ]
    );
}

#[test]
fn should_keep_unbalanced_saves_and_restores_inside_their_stream() {
    let content = format!(
        "Q 1 0 0 1 10 0 cm q 2 0 0 2 0 0 cm {} Q Q Q {} /Fm Do {} q 1 0 0 1 50 0 cm BT ET",
        show(0, 300, "big"),
        show(0, 500, "one"),
        show(0, 400, "two")
    );
    let unbalanced = form(
        "",
        &format!(
            "Q Q 1 0 0 1 100 0 cm {} q q 1 0 0 1 200 0 cm BT ET",
            show(0, 450, "form")
        ),
    );

    assert_eq!(
        placed_spans(&content, "/Fm 6 0 R", &[unbalanced]),
        [
            placed("big", 10.0, 600.0, 30.0, 20.0, None),
            placed("one", 10.0, 500.0, 15.0, 10.0, None),
            placed("form", 110.0, 450.0, 20.0, 10.0, None),
            placed("two", 10.0, 400.0, 15.0, 10.0, None),
        ]
    );
}

#[test]
fn should_give_a_form_the_marked_content_it_is_painted_in() {
    let content = format!(
        "/P << /MCID 7 >> BDC {} /Fm Do {} EMC {}",
        show(72, 700, "before"),
        show(72, 500, "after"),
        show(72, 400, "outside")
    );
    // The first `EMC` has no sequence of the form to close, and the form leaves its own open.
    let marked = form(
        "",
        &format!(
            "{} EMC {} /P << /MCID 3 >> BDC {}",
            show(72, 650, "inside"),
            show(72, 600, "still"),
            show(72, 550, "own")
        ),
    );

    assert_eq!(
        placed_spans(&content, "/Fm 6 0 R", &[marked]),
        [
            placed("before", 72.0, 700.0, 30.0, 10.0, Some(7)),
            placed("inside", 72.0, 650.0, 30.0, 10.0, Some(7)),
            placed("still", 72.0, 600.0, 25.0, 10.0, Some(7)),
            placed("own", 72.0, 550.0, 15.0, 10.0, Some(3)),
            placed("after", 72.0, 500.0, 25.0, 10.0, Some(7)),
            placed("outside", 72.0, 400.0, 35.0, 10.0, None),
        ]
    );
}

#[test]
fn should_read_no_operator_from_the_data_of_an_inline_image() {
    let content = format!(
        "{} q 10 0 0 10 0 0 cm BI /W 1 /H 1 /CS /G /BPC 8 ID x EI Q \
         BI /W 14 /H 1 /CS /G /BPC 8 ID 1 0 0 1 9 0 cm EI {}",
        show(72, 700, "before"),
        show(72, 600, "after")
    );

    assert_eq!(
        placed_spans(&content, "", &[]),
        [
            placed("before", 72.0, 700.0, 30.0, 10.0, None),
            placed("after", 72.0, 600.0, 25.0, 10.0, None),
        ]
    );
}
