//! Objects that contain themselves must be refused, not followed until the stack overflows.
//!
//! A stack overflow aborts the whole test binary, which is why these live in their own file.

use crate::common;

use common::{build_pdf_from_objects, on_small_stack};
use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::extractors::forms::FormExtractor;
use xberg_native_pdf::rendering::{RenderOptions, render_page, render_separations};

/// A function whose only sub-function is itself.
const SELF_STITCHING: &str = "<< /FunctionType 3 /Domain [0 1] /Functions [6 0 R] /Bounds [] /Encode [0 1] >>";

/// The same, listed twice: a depth limit alone would still take 2^depth steps.
const TWICE_SELF_STITCHING: &str =
    "<< /FunctionType 3 /Domain [0 1] /Functions [6 0 R 6 0 R] /Bounds [0.5] /Encode [0 1 0 1] >>";

fn stream(dict: &str, content: &str) -> String {
    format!("<< {dict} /Length {} >>\nstream\n{content}\nendstream", content.len())
}

/// A one-page document: `catalog` and `page` are extra dictionary entries, `objects` start at 5.
fn pdf(catalog: &str, page: &str, content: &str, objects: &[(u32, String)]) -> Vec<u8> {
    let mut all = vec![
        (1, format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>")),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 40] /Contents 4 0 R {page} >>"),
        ),
        (4, stream("", content)),
    ];
    all.extend_from_slice(objects);
    build_pdf_from_objects(&all)
}

fn render(bytes: Vec<u8>) {
    on_small_stack(move || {
        let doc = PdfDocument::from_bytes(bytes).expect("open");
        render_page(&doc, 0, &RenderOptions::with_dpi(72)).expect("render");
    });
}

#[test]
fn link_destination_that_is_its_own_object_is_refused() {
    let bytes = pdf(
        "",
        "/Annots [5 0 R]",
        "",
        &[
            (
                5,
                "<< /Type /Annot /Subtype /Link /Rect [0 0 10 10] /Dest 6 0 R >>".to_string(),
            ),
            (6, "6 0 R".to_string()),
        ],
    );
    on_small_stack(move || {
        let doc = PdfDocument::from_bytes(bytes).expect("open");
        let annotations = doc.get_annotations(0).expect("annotations");
        assert_eq!(annotations.len(), 1);
        assert!(annotations[0].destination.is_none());
    });
}

#[test]
fn outline_destination_that_is_its_own_object_is_refused() {
    let bytes = pdf(
        "/Outlines 5 0 R",
        "",
        "",
        &[
            (5, "<< /Type /Outlines /First 7 0 R /Last 7 0 R /Count 1 >>".to_string()),
            (6, "6 0 R".to_string()),
            (7, "<< /Title (Loop) /Parent 5 0 R /Dest 6 0 R >>".to_string()),
        ],
    );
    on_small_stack(move || {
        let doc = PdfDocument::from_bytes(bytes).expect("open");
        let outline = doc.get_outline();
        assert!(outline.is_ok_and(|items| items.is_some_and(|items| items[0].dest.is_none())));
    });
}

fn shading(function: (u32, String)) -> Vec<u8> {
    let id = function.0;
    pdf(
        "",
        "/Resources << /Shading << /Sh0 5 0 R >> >>",
        "/Sh0 sh",
        &[
            (
                5,
                format!("<< /ShadingType 1 /ColorSpace /DeviceRGB /Domain [0 40 0 40] /Function {id} 0 R >>"),
            ),
            function,
        ],
    )
}

#[test]
fn shading_function_that_stitches_itself_is_refused() {
    render(shading((6, SELF_STITCHING.to_string())));
}

#[test]
fn shading_function_array_that_lists_itself_is_refused() {
    render(shading((6, "[6 0 R 6 0 R]".to_string())));
}

fn soft_mask(mask: &str, group_space: &str, function: &str) -> Vec<u8> {
    pdf(
        "",
        "/Resources << /ExtGState << /GS0 5 0 R >> >>",
        "/GS0 gs 0 0 40 40 re f",
        &[
            (
                5,
                format!("<< /SMask << /Type /Mask /S /Luminosity /G 7 0 R {mask} >> >>"),
            ),
            (6, function.to_string()),
            (
                7,
                stream(
                    &format!(
                        "/Type /XObject /Subtype /Form /BBox [0 0 40 40] /Group << /S /Transparency {group_space} >>"
                    ),
                    "0 0 20 20 re f",
                ),
            ),
        ],
    )
}

#[test]
fn transfer_function_that_stitches_itself_is_refused() {
    render(soft_mask("/TR 6 0 R", "/CS /DeviceGray", SELF_STITCHING));
}

#[test]
fn transfer_function_that_stitches_itself_twice_is_refused() {
    render(soft_mask("/TR 6 0 R", "/CS /DeviceGray", TWICE_SELF_STITCHING));
}

#[test]
fn backdrop_tint_function_that_stitches_itself_is_refused() {
    render(soft_mask(
        "/BC [0 0 0 0 0]",
        "/CS [/DeviceN [/a /b /c /d /e] /DeviceRGB 6 0 R]",
        SELF_STITCHING,
    ));
}

fn color_space(space: &str) -> Vec<u8> {
    pdf(
        "",
        "/Resources << /ColorSpace << /CS0 5 0 R >> >>",
        "/CS0 cs 0.5 sc 0 0 20 20 re f",
        &[(5, space.to_string())],
    )
}

#[test]
fn pattern_space_over_itself_is_refused() {
    render(color_space("[/Pattern 5 0 R]"));
}

#[test]
fn indexed_space_over_itself_is_refused() {
    let bytes = color_space("[/Indexed 5 0 R 1 <000000FFFFFF>]");
    on_small_stack(move || {
        let doc = PdfDocument::from_bytes(bytes.clone()).expect("open");
        render_page(&doc, 0, &RenderOptions::with_dpi(72)).expect("render");
        render_separations(&doc, 0, 72).expect("separations");
    });
}

#[test]
fn separation_plates_for_a_pattern_space_over_itself_are_refused() {
    let bytes = color_space("[/Pattern 5 0 R]");
    on_small_stack(move || {
        let doc = PdfDocument::from_bytes(bytes).expect("open");
        render_separations(&doc, 0, 72).expect("separations");
    });
}

#[test]
fn hidden_check_over_a_very_deep_field_tree_returns() {
    const DEPTH: u32 = 100_000;
    let mut objects = vec![
        (5, "<< /Fields [6 0 R] >>".to_string()),
        (6, "<< /T (deep) /FT /Tx /Kids [7 0 R] >>".to_string()),
    ];
    objects.extend((7..DEPTH).map(|id| (id, format!("<< /Kids [{} 0 R] >>", id + 1))));
    objects.push((DEPTH, "<< /F 2 >>".to_string()));
    let bytes = pdf("/AcroForm 5 0 R", "", "", &objects);
    on_small_stack(move || {
        let doc = PdfDocument::from_bytes(bytes).expect("open");
        let fields = FormExtractor::extract_fields(&doc).expect("fields");
        let top = fields
            .iter()
            .find(|field| field.full_name == "deep")
            .expect("top field");
        assert!(!FormExtractor::field_is_hidden(&doc, top));
    });
}
