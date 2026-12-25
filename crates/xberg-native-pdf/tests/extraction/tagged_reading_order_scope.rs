//! Tagged reading order keys marked content by the stream that draws it, and role maps are
//! followed to a standard type.

use crate::common;

use common::build_pdf_from_objects;
use xberg_native_pdf::document::PdfDocument;
use xberg_native_pdf::pipeline::order_page_spans;
use xberg_native_pdf::structure::StructType;

fn stream(dict: &str, data: &str) -> String {
    format!("<< {dict} /Length {} >>\nstream\n{data}\nendstream", data.len())
}

fn tagged(page_content: &str, form_content: &str, extra: &[(u32, String)]) -> PdfDocument {
    let mut objects = vec![
        (
            1,
            "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 7 0 R /MarkInfo << /Marked true >> >>".to_string(),
        ),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> /XObject << /Fm1 6 0 R >> >> >>"
                .to_string(),
        ),
        (4, stream("", page_content)),
        (5, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string()),
        (
            6,
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >>",
                form_content,
            ),
        ),
    ];
    objects.retain(|(number, _)| extra.iter().all(|(replaced, _)| replaced != number));
    objects.extend_from_slice(extra);
    PdfDocument::from_bytes(build_pdf_from_objects(&objects)).expect("open PDF")
}

fn ordered(doc: &PdfDocument) -> Vec<String> {
    let spans = doc.extract_spans(0).expect("spans");
    order_page_spans(doc, 0, spans)
        .expect("order")
        .into_iter()
        .map(|s| s.span.text.trim().to_string())
        .collect()
}

fn paragraph_tree(mcids: &str) -> Vec<(u32, String)> {
    vec![
        (7, "<< /Type /StructTreeRoot /K [8 0 R] >>".to_string()),
        (
            8,
            format!("<< /Type /StructElem /S /P /P 7 0 R /Pg 3 0 R /K [{mcids}] >>"),
        ),
    ]
}

#[test]
fn a_forms_marked_content_does_not_take_the_pages_place() {
    let doc = tagged(
        "BT /F1 12 Tf 1 0 0 1 60 700 Tm /P <</MCID 0>> BDC (PageFirst) Tj EMC \
         1 0 0 1 60 680 Tm /P <</MCID 1>> BDC (PageSecond) Tj EMC ET /Fm1 Do",
        "BT /F1 12 Tf 1 0 0 1 60 400 Tm /P <</MCID 0>> BDC (FormFirst) Tj EMC \
         1 0 0 1 60 380 Tm /P <</MCID 1>> BDC (FormSecond) Tj EMC ET",
        &paragraph_tree("1 0"),
    );
    assert_eq!(ordered(&doc), ["PageSecond", "PageFirst", "FormFirst", "FormSecond"]);
}

/// A bare id that only a form numbers still names that form's content.
#[test]
fn an_id_only_a_form_numbers_keeps_its_place() {
    let doc = tagged(
        "BT /F1 12 Tf 1 0 0 1 60 700 Tm /P <</MCID 0>> BDC (PageText) Tj EMC ET /Fm1 Do",
        "BT /F1 12 Tf 1 0 0 1 60 400 Tm /P <</MCID 1>> BDC (FormText) Tj EMC ET",
        &paragraph_tree("1 0"),
    );
    assert_eq!(ordered(&doc), ["FormText", "PageText"]);
}

#[test]
fn a_form_drawn_inside_a_marked_content_sequence_stays_in_it() {
    let doc = tagged(
        "/P <</MCID 0>> BDC BT /F1 12 Tf 60 720 Td (Alpha) Tj ET /Fm1 Do \
         BT /F1 12 Tf 60 660 Td (Charlie) Tj ET EMC \
         /P <</MCID 1>> BDC BT /F1 12 Tf 60 630 Td (Delta) Tj ET EMC",
        "BT /F1 12 Tf 60 690 Td (Bravo) Tj ET",
        &paragraph_tree("0 1"),
    );
    assert_eq!(ordered(&doc), ["Alpha", "Bravo", "Charlie", "Delta"]);
}

#[test]
fn a_tj_array_in_a_form_stays_in_the_sequence_that_drew_the_form() {
    let doc = tagged(
        "/P <</MCID 0>> BDC BT /F1 12 Tf 60 720 Td (Alpha) Tj ET /Fm1 Do \
         BT /F1 12 Tf 60 660 Td (Charlie) Tj ET EMC \
         /P <</MCID 1>> BDC BT /F1 12 Tf 60 630 Td (Delta) Tj ET EMC",
        "BT /F1 12 Tf 60 690 Td [(Bra) -10 (vo)] TJ ET",
        &paragraph_tree("0 1"),
    );
    assert_eq!(ordered(&doc), ["Alpha", "Bravo", "Charlie", "Delta"]);
}

/// Spans cached by an untagged draw on another page must not be replayed inside a sequence.
#[test]
fn a_form_first_drawn_untagged_keeps_the_sequence_of_a_later_draw() {
    let doc = tagged(
        "/P <</MCID 0>> BDC BT /F1 12 Tf 60 720 Td (Alpha) Tj ET /Fm1 Do EMC \
         /P <</MCID 1>> BDC BT /F1 12 Tf 60 630 Td (Delta) Tj ET EMC",
        "BT /F1 12 Tf 60 690 Td (Bravo) Tj ET",
        &[
            paragraph_tree("0 1"),
            vec![
                (2, "<< /Type /Pages /Kids [3 0 R 9 0 R] /Count 2 >>".to_string()),
                (
                    9,
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 10 0 R \
                     /Resources << /Font << /F1 5 0 R >> /XObject << /Fm1 6 0 R >> >> >>"
                        .to_string(),
                ),
                (10, stream("", "/Fm1 Do")),
            ],
        ]
        .concat(),
    );
    doc.extract_spans(1).expect("untagged page");
    assert_eq!(ordered(&doc), ["Alpha", "Bravo", "Delta"]);
}

fn role_of(role_map: &str) -> StructType {
    let doc = tagged(
        "BT /F1 12 Tf 60 700 Td /P <</MCID 0>> BDC (Title) Tj EMC ET",
        "",
        &[
            (
                7,
                format!("<< /Type /StructTreeRoot /RoleMap << {role_map} >> /K [8 0 R] >>"),
            ),
            (
                8,
                "<< /Type /StructElem /S /Custom /P 7 0 R /Pg 3 0 R /K [0] >>".to_string(),
            ),
        ],
    );
    let tree = doc.structure_tree().expect("parse").expect("tree");
    tree.root_elements[0].struct_type.clone()
}

#[test]
fn a_role_map_chain_is_followed_to_a_standard_type() {
    assert_eq!(role_of("/Custom /Heading /Heading /H1"), StructType::H1);
}

#[test]
fn a_cyclic_role_map_ends() {
    assert_eq!(
        role_of("/Custom /Other /Other /Custom"),
        StructType::Custom("Other".to_string())
    );
}

#[test]
fn a_loop_through_a_standard_type_resolves_the_same_way_every_time() {
    for _ in 0..40 {
        assert_eq!(role_of("/H1 /A /A /Custom /Custom /H1"), StructType::H1);
    }
}

#[test]
fn a_chain_leaving_a_standard_type_for_an_unknown_one_keeps_the_standard_type() {
    assert_eq!(role_of("/Custom /H2 /H2 /Unknown"), StructType::H2);
}
