use super::super::*;
use super::pdf_fixtures::*;

#[test]
fn test_oc_name_ocg_ascii() {
    let doc = oc_test_doc();
    let dict = ocg_dict(Object::String(b"A-GRID".to_vec()));
    assert_eq!(doc.read_oc_name(dict.as_dict().unwrap(), 8).as_deref(), Some("A-GRID"));
}

#[test]
fn test_oc_name_ocg_utf16be_bom() {
    let doc = oc_test_doc();
    let dict = ocg_dict(utf16_string("EJES", true));
    assert_eq!(doc.read_oc_name(dict.as_dict().unwrap(), 8).as_deref(), Some("EJES"));
}

#[test]
fn test_oc_name_ocmd_single_ocg() {
    // OCMD has no /Name — resolution follows /OCGs (single OCG) to its name. ~keep
    let doc = oc_test_doc();
    let ocmd = ocmd_dict(ocg_dict(Object::String(b"M-DUCT".to_vec())));
    assert_eq!(doc.read_oc_name(ocmd.as_dict().unwrap(), 8).as_deref(), Some("M-DUCT"));
}

#[test]
fn test_oc_name_ocmd_ocgs_array_first_wins() {
    // /OCGs may be an array of OCGs; the first resolvable member wins. ~keep
    let doc = oc_test_doc();
    let arr = Object::Array(vec![
        ocg_dict(Object::String(b"S-COLS".to_vec())),
        ocg_dict(Object::String(b"S-BEAM".to_vec())),
    ]);
    let ocmd = ocmd_dict(arr);
    assert_eq!(doc.read_oc_name(ocmd.as_dict().unwrap(), 8).as_deref(), Some("S-COLS"));
}

#[test]
fn test_oc_name_ocmd_depth_guard() {
    // A pathological OCMD chain (each /OCGs points to another OCMD) must
    // terminate via the depth guard rather than recursing without bound. ~keep
    let doc = oc_test_doc();
    let mut nested = ocmd_dict(Object::Array(vec![]));
    for _ in 0..20 {
        nested = ocmd_dict(nested);
    }
    assert_eq!(doc.read_oc_name(nested.as_dict().unwrap(), 8), None);
}

#[test]
fn test_resolve_oc_name_via_resources_properties() {
    // Case 2 (name reference) resolves against the *passed-in* resources.
    // This is the crux of the Form-XObject fix: the resolver reads
    // /Properties /<name> from whatever resource scope the caller hands
    // it — page /Resources at page level, the XObject's own /Resources
    // when extracting inside a Form XObject. ~keep
    let doc = oc_test_doc();
    let mut props = std::collections::HashMap::new();
    props.insert("MC0".to_string(), ocg_dict(Object::String(b"A-WALL-DIM".to_vec())));
    let mut resources = std::collections::HashMap::new();
    resources.insert("Properties".to_string(), Object::Dictionary(props));
    let resources = Object::Dictionary(resources);

    let name_ref = Object::Name("MC0".to_string());
    assert_eq!(
        doc.resolve_oc_layer_name(Some(&resources), &name_ref).as_deref(),
        Some("A-WALL-DIM")
    );
}

#[test]
fn test_resolve_oc_name_inline_dict() {
    let doc = oc_test_doc();
    let inline = ocg_dict(Object::String(b"CORTES".to_vec()));
    assert_eq!(doc.resolve_oc_layer_name(None, &inline).as_deref(), Some("CORTES"));
}

#[test]
fn test_resolve_oc_name_unresolvable_is_none() {
    // A name reference with no resources in scope yields None (the path
    // is left unlabelled) rather than an error. ~keep
    let doc = oc_test_doc();
    let name_ref = Object::Name("MC9".to_string());
    assert_eq!(doc.resolve_oc_layer_name(None, &name_ref), None);
}

#[test]
fn form_path_dedup_preserves_inherited_fill_opacity_in_both_orders() {
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
                /Resources << /XObject << /Bar 5 0 R >> \
                /ExtGState << /Clear << /ca 0 >> /Opaque << /ca 1 >> >> >> >>";
    let bar = "10 20 42 0.4 re f";
    let form = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Length {} >>\nstream\n{bar}\nendstream",
        bar.len()
    );
    let mut included = Vec::new();
    for (first, second) in [("Clear", "Opaque"), ("Opaque", "Clear")] {
        let content = format!("q /{first} gs /Bar Do /Bar Do Q q /{second} gs /Bar Do /Bar Do Q");
        let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
        let pdf = build_catalog_test_pdf(
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            &[(3, page.as_bytes()), (4, stream.as_bytes()), (5, form.as_bytes())],
        );
        let paths = PdfDocument::from_bytes(pdf).unwrap().extract_paths(0).unwrap();
        included.push(paths.iter().map(|path| path.has_fill()).collect::<Vec<_>>());
    }
    assert_eq!(included, [[false, true], [true, false]]);
}

#[test]
fn form_path_dedup_preserves_dark_white_dark_repaint_order() {
    let bar = "10 20 42 0.4 re f";
    let form = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Length {} >>\nstream\n{bar}\nendstream",
        bar.len()
    );
    let doc = page_with_xobject("0 g /X1 Do 1 g /X1 Do 0 g /X1 Do", &form);
    let fills: Vec<_> = doc
        .extract_paths(0)
        .unwrap()
        .into_iter()
        .filter_map(|path| path.fill_color)
        .collect();
    let shade = |gray| crate::layout::Color::new(gray, gray, gray);
    assert_eq!(fills, [shade(0.0), shade(1.0), shade(0.0)]);
}

#[test]
fn shared_child_forms_charge_one_page_budget_in_paint_order() {
    use super::super::paths::FormPathBudget;

    let content = "0 g /First Do 1 g /Second Do";
    let parent = "/Child Do";
    let child = "10 20 42 0.4 re f";
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
                /Resources << /XObject << /First 5 0 R /Second 6 0 R >> >> >>";
    let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
    let wrapper = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] \
         /Resources << /XObject << /Child 7 0 R >> >> /Length {} >>\nstream\n{parent}\nendstream",
        parent.len()
    );
    let bar = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Length {} >>\nstream\n{child}\nendstream",
        child.len()
    );
    let pdf = build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &[
            (3, page.as_bytes()),
            (4, stream.as_bytes()),
            (5, wrapper.as_bytes()),
            (6, wrapper.as_bytes()),
            (7, bar.as_bytes()),
        ],
    );
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    let assert_paint = |paths: Vec<crate::elements::PathContent>| {
        let colors: Vec<_> = paths.into_iter().map(|path| path.fill_color.unwrap().r).collect();
        assert_eq!(colors, [0.0, 1.0]);
    };
    assert_paint(doc.extract_paths(0).unwrap());

    let bytes = 2 * (parent.len() + child.len());
    assert_paint(
        doc.extract_paths_with_form_budget(0, FormPathBudget::new(4, bytes, 6))
            .unwrap(),
    );
    for (budget, message) in [
        (FormPathBudget::new(3, bytes, 6), "exceeded the page work budget"),
        (FormPathBudget::new(4, bytes - 1, 6), "exceeded the page work budget"),
        (FormPathBudget::new(4, bytes, 5), "incomplete Form path parse"),
    ] {
        let error = doc.extract_paths_with_form_budget(0, budget).unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
    }
    assert_paint(doc.extract_paths(0).unwrap());
}

#[test]
fn form_extraction_reports_incomplete_decode_and_parse() {
    use super::super::paths::FormPathBudget;
    use std::io::Write;

    let content = b"0 0 10 10 re f % Form rectangle: 0 0 10 10 re f, 0 0 10 10 re f";
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(content).unwrap();
    let encoded = encoder.finish().unwrap();
    let hex: String = encoded.iter().map(|byte| format!("{byte:02x}")).collect();
    let form = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] \
         /Filter [/ASCIIHexDecode /FlateDecode] /Length {} >>\nstream\n{hex}>\nendstream",
        hex.len() + 1
    );
    let fresh_page = || page_with_xobject("/X1 Do", &form);
    assert!(encoded.len() < content.len() - 1);
    for (bytes, filter) in [
        (encoded.len() - 1, "ASCIIHexDecode"),
        (content.len() - 1, "FlateDecode"),
    ] {
        let error = fresh_page()
            .extract_paths_with_form_budget(0, FormPathBudget::new(1, bytes, 2))
            .unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("incomplete Form path decode") && message.contains(filter),
            "{error}"
        );
    }
    let doc = fresh_page();
    assert_eq!(
        doc.extract_paths_with_form_budget(0, FormPathBudget::new(1, content.len(), 2))
            .unwrap()
            .len(),
        2
    );
    let parse_error = doc
        .extract_paths_with_form_budget(0, FormPathBudget::new(1, content.len(), 1))
        .unwrap_err();
    assert!(
        parse_error.to_string().contains("incomplete Form path parse"),
        "{parse_error}"
    );
}

/// The page scan stops at the first incomplete Form paint and returns its error, not one a
/// later paint would raise.
#[test]
fn page_path_scan_returns_the_first_incomplete_form_error() {
    use super::super::paths::FormPathBudget;
    let content = "0 0 10 10 re f";
    let form = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    );
    let error = page_with_xobject("/X1 Do /X1 Do", &form)
        .extract_paths_with_form_budget(0, FormPathBudget::new(1, content.len(), 1))
        .unwrap_err();
    assert!(error.to_string().contains("incomplete Form path parse"), "{error}");
}

#[test]
fn form_path_budget_allows_trailing_text_at_exact_fit() {
    use super::super::paths::FormPathBudget;
    let content = "0 0 10 10 re f BT /F1 12 Tf % ET is the text-block terminator\r\n(Caption) Tj ET";
    let form = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    );
    let doc = page_with_xobject("/X1 Do", &form);
    let paths = doc
        .extract_paths_with_form_budget(0, FormPathBudget::new(1, content.len(), 2))
        .unwrap();
    assert_eq!(paths.len(), 2);
}

#[test]
fn form_paint_reads_source_even_with_a_tolerant_cache_entry() {
    let doc = page_with_xobject("/X1 Do", FORM_X1);
    doc.xobject_stream_cache
        .lock()
        .unwrap()
        .insert(ObjectRef::new(5, 0), std::sync::Arc::new(b"".to_vec()));
    assert_eq!(doc.extract_paths(0).unwrap().len(), 2);
}

/// A Form content stream long enough to cross LZW code-width switches, with its encoding for
/// `/EarlyChange 0` (late) and `/EarlyChange 1` (early); the two encodings differ.
fn lzw_form_content() -> (String, Vec<u8>, Vec<u8>) {
    use weezl::{BitOrder, encode::Encoder};

    let mut content = String::from("0 0 10 10 re f BT /F1 12 Tf (");
    for line in 0..150 {
        use std::fmt::Write;
        writeln!(content, "Line {line}: subtotal {}", line * 37).unwrap();
    }
    content.push_str(") Tj ET");
    let late = Encoder::new(BitOrder::Msb, 8).encode(content.as_bytes()).unwrap();
    let early = Encoder::with_tiff_size_switch(BitOrder::Msb, 8)
        .encode(content.as_bytes())
        .unwrap();
    assert!(late.len().min(early.len()) > 256 * 9 / 8);
    assert_ne!(late, early);
    (content, late, early)
}

/// `/Filter` is a reference, so the Form decoder resolves it before it reads which stage is LZW and
/// so which `/EarlyChange` references to resolve; the general decoder never resolves that value.
#[test]
fn form_lzw_early_change_behind_an_indirect_filter_is_resolved() {
    let (content, late, _) = lzw_form_content();
    let params: &[(u32, &[u8])] = &[(6, b"/LZWDecode"), (7, b"[6 0 R]"), (8, b"0")];
    for (filter, decode_parms) in [
        ("6 0 R", "<< /EarlyChange 8 0 R >>"),
        ("7 0 R", "[<< /EarlyChange 8 0 R >>]"),
        ("[6 0 R]", "[<< /EarlyChange 8 0 R >>]"),
    ] {
        let mut form = format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Filter {filter} \
             /DecodeParms {decode_parms} /Length {} >>\nstream\n",
            late.len()
        )
        .into_bytes();
        form.extend_from_slice(&late);
        form.extend_from_slice(b"\nendstream");
        let doc = page_with_xobject_objects("/X1 Do", &form, params);
        let form_ref = ObjectRef::new(5, 0);
        let stream = doc.load_object(form_ref).unwrap();
        let decoded = doc
            .decode_form_stream_with_limit(&stream, form_ref, content.len())
            .unwrap_or_else(|error| panic!("/Filter {filter}: {error}"));
        assert_eq!(decoded, content.as_bytes(), "/Filter {filter}");
    }
}

#[test]
fn form_lzw_early_change_round_trips_across_code_widths() {
    use super::super::paths::FormPathBudget;

    let (content, late, early) = lzw_form_content();

    let params: &[(u32, &[u8])] = &[
        (6, b"<< /EarlyChange 0 >>"),
        (7, b"[null 6 0 R]"),
        (8, b"0"),
        (9, b"1"),
        (10, b"<< /EarlyChange 8 0 R >>"),
    ];
    for (encoded, decode_parms, chained) in [
        (&early, "", true),
        (&early, "/DecodeParms [null << /EarlyChange 1 >>]", true),
        (&late, "/DecodeParms [null << /EarlyChange 0 >>]", true),
        (&late, "/DecodeParms 6 0 R", false),
        (&late, "/DecodeParms [null 6 0 R]", true),
        (&late, "/DecodeParms 7 0 R", true),
        (&late, "/DecodeParms << /EarlyChange 8 0 R >>", false),
        (&early, "/DecodeParms [null << /EarlyChange 9 0 R >>]", true),
        (&late, "/DecodeParms [null 10 0 R]", true),
    ] {
        let (filters, data) = if chained {
            let mut hex: String = encoded.iter().map(|byte| format!("{byte:02x}")).collect();
            hex.push('>');
            ("[/ASCIIHexDecode /LZWDecode]", hex.into_bytes())
        } else {
            ("/LZWDecode", encoded.clone())
        };
        let mut form = format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Filter {filters} \
             {decode_parms} /Length {} >>\nstream\n",
            data.len()
        )
        .into_bytes();
        form.extend_from_slice(&data);
        form.extend_from_slice(b"\nendstream");
        let doc = page_with_xobject_objects("/X1 Do", &form, params);
        let form_ref = ObjectRef::new(5, 0);
        let stream = doc.load_object(form_ref).unwrap();
        let decoded = doc
            .decode_form_stream_with_limit(&stream, form_ref, content.len())
            .unwrap_or_else(|error| panic!("{decode_parms}: {error}"));
        assert_eq!(decoded, content.as_bytes(), "{decode_parms}");
        assert_eq!(
            doc.extract_paths_with_form_budget(0, FormPathBudget::new(1, content.len(), 2))
                .unwrap()
                .len(),
            2
        );
    }
}

/// A form whose `/Filter` is a reference is decoded through the form-stream path, not only the
/// general one.
#[test]
fn form_stream_filter_behind_a_reference_is_applied() {
    use weezl::{BitOrder, encode::Encoder};

    let content = "0 0 10 10 re f";
    let late = Encoder::new(BitOrder::Msb, 8).encode(content.as_bytes()).unwrap();
    let mut form = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Filter 11 0 R \
         /DecodeParms << /EarlyChange 0 >> /Length {} >>\nstream\n",
        late.len()
    )
    .into_bytes();
    form.extend_from_slice(&late);
    form.extend_from_slice(b"\nendstream");
    let doc = page_with_xobject_objects("/X1 Do", &form, &[(11, b"/LZWDecode")]);
    let form_ref = ObjectRef::new(5, 0);
    let stream = doc.load_object(form_ref).unwrap();
    let decoded = doc
        .decode_form_stream_with_limit(&stream, form_ref, content.len())
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(decoded, content.as_bytes());
}

/// One page that draws a curve and paints the XObject `/X1` (object 5, `x1` is its dictionary and stream).
fn page_with_xobject(paint: &str, x1: &str) -> PdfDocument {
    page_with_xobject_objects(paint, x1.as_bytes(), &[])
}

fn page_with_xobject_objects(paint: &str, x1: &[u8], extra: &[(u32, &[u8])]) -> PdfDocument {
    let content = format!("q 20 0 0 20 300 300 cm {paint} Q 100 100 m 150 200 200 200 250 100 c S");
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
                /Resources << /XObject << /X1 5 0 R >> >> >>";
    let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
    let mut objects = vec![(3, page.as_bytes()), (4, stream.as_bytes()), (5, x1)];
    objects.extend_from_slice(extra);
    let pdf = build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &objects,
    );
    PdfDocument::from_bytes(pdf).unwrap()
}

fn page_local_path_count(doc: &PdfDocument) -> usize {
    doc.extract_bounded_page_local_paths(0, 1 << 20, 10_000).unwrap().len()
}

const IMAGE_X1: &str = "<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray \
                        /BitsPerComponent 8 /Length 4 >>\nstream\nabcd\nendstream";
const FORM_X1: &str = "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Length 12 >>\nstream\n0 0 1 1 re f\nendstream";

#[test]
fn page_paths_keep_state_across_nested_saves_clips_and_a_form() {
    let paint = "1 0 0 rg 0 0 1 1 re f q 0 0 1 RG 0 0 m 1 1 l S Q 0 0 2 2 re W n /X1 Do";
    let paths = page_with_xobject(paint, FORM_X1).extract_paths(0).unwrap();
    let red = crate::layout::Color::new(1.0, 0.0, 0.0);
    let blue = crate::layout::Color::new(0.0, 0.0, 1.0);

    let fills: Vec<_> = paths.iter().filter(|p| p.has_fill()).collect();
    assert_eq!(fills.len(), 2, "page rectangle and the form's rectangle");
    assert!(fills.iter().all(|p| p.fill_color == Some(red)));
    assert_eq!(fills[0].bbox.x, 300.0);
    assert_eq!(fills[0].bbox.width, 20.0);

    let strokes: Vec<_> = paths.iter().filter(|p| p.has_stroke()).collect();
    assert_eq!(strokes.len(), 2, "the saved-state line and the trailing curve");
    assert_eq!(
        strokes[0].stroke_color,
        Some(blue),
        "colour set inside q is scoped to it"
    );
    assert_ne!(strokes[1].stroke_color, Some(blue), "Q restores the stroke colour");
}

#[test]
fn bounded_page_local_paths_read_past_an_image_xobject() {
    assert_eq!(page_local_path_count(&page_with_xobject("", IMAGE_X1)), 1);
    assert_eq!(page_local_path_count(&page_with_xobject("/X1 Do", IMAGE_X1)), 1);
}

#[test]
fn bounded_page_local_paths_stop_at_a_form_xobject_or_an_unknown_name() {
    assert_eq!(page_local_path_count(&page_with_xobject("", FORM_X1)), 1);
    assert_eq!(page_local_path_count(&page_with_xobject("/X1 Do", FORM_X1)), 0);
    assert_eq!(page_local_path_count(&page_with_xobject("/X9 Do", IMAGE_X1)), 0);
}

const TEXT_FORM_X1: &str =
    "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Length 26 >>\nstream\nBT /F1 9 Tf (header) Tj ET\nendstream";
const NESTED_FORM_X1: &str = "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Length 6 >>\nstream\n/X2 Do\nendstream";
const FILLING_FORM_X1: &str =
    "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Length 12 >>\nstream\n0 0 1 1 re f\nendstream";
const STROKING_FORM_X1: &str =
    "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Length 12 >>\nstream\n0 0 m 1 1 l S\nendstream";

#[test]
fn bounded_page_local_paths_read_past_a_form_that_paints_no_path() {
    assert_eq!(page_local_path_count(&page_with_xobject("/X1 Do", TEXT_FORM_X1)), 1);
}

#[test]
fn bounded_page_local_paths_stop_at_a_form_that_paints_a_path_or_another_xobject() {
    assert_eq!(page_local_path_count(&page_with_xobject("/X1 Do", FILLING_FORM_X1)), 0);
    assert_eq!(page_local_path_count(&page_with_xobject("/X1 Do", STROKING_FORM_X1)), 0);
    assert_eq!(page_local_path_count(&page_with_xobject("/X1 Do", NESTED_FORM_X1)), 0);
}

#[test]
fn bounded_page_local_paths_charge_form_streams_to_the_byte_limit() {
    let padded = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Length 2026 >>\nstream\n{}BT /F1 9 Tf (header) Tj ET\nendstream",
        " ".repeat(2000)
    );
    let doc = page_with_xobject("/X1 Do", &padded);
    assert_eq!(
        doc.extract_bounded_page_local_paths(0, 1 << 20, 10_000).unwrap().len(),
        1
    );
    assert_eq!(doc.extract_bounded_page_local_paths(0, 1000, 10_000).unwrap().len(), 0);
}

#[test]
fn bounded_page_local_paths_share_the_byte_limit_between_forms() {
    let padded = |text: &str| {
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Length 713 >>\nstream\n{}{text}\nendstream",
            " ".repeat(700)
        )
    };
    let content = "/X1 Do /X2 Do 100 100 m 150 200 200 200 250 100 c S";
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
                /Resources << /XObject << /X1 5 0 R /X2 6 0 R >> >> >>";
    let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
    let (first, second) = (padded("BT ET        "), padded("BT ET        "));
    let pdf = build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &[
            (3, page.as_bytes()),
            (4, stream.as_bytes()),
            (5, first.as_bytes()),
            (6, second.as_bytes()),
        ],
    );
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    assert_eq!(doc.extract_bounded_page_local_paths(0, 1000, 10_000).unwrap().len(), 0);
    assert_eq!(doc.extract_bounded_page_local_paths(0, 2000, 10_000).unwrap().len(), 1);
}

#[test]
fn bounded_page_local_paths_accept_a_form_that_exactly_fills_the_byte_limit() {
    let padded = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Length 2026 >>\nstream\n{}BT /F1 9 Tf (header) Tj ET\nendstream",
        " ".repeat(2000)
    );
    let doc = page_with_xobject("/X1 Do", &padded);
    assert_eq!(doc.extract_bounded_page_local_paths(0, 2026, 10_000).unwrap().len(), 1);
    assert_eq!(doc.extract_bounded_page_local_paths(0, 2025, 10_000).unwrap().len(), 0);
}

#[test]
fn bounded_page_local_paths_give_each_form_stream_the_full_operator_limit() {
    let form = form_with(&"q Q ".repeat(50));
    let content = "/X1 Do /X2 Do 100 100 m 150 200 200 200 250 100 c S";
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
                /Resources << /XObject << /X1 5 0 R /X2 6 0 R >> >> >>";
    let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
    let pdf = build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &[
            (3, page.as_bytes()),
            (4, stream.as_bytes()),
            (5, form.as_bytes()),
            (6, form.as_bytes()),
        ],
    );
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    // Each form holds 100 operators. A limit of 150 admits each one alone, but not the two together.
    assert_eq!(doc.extract_bounded_page_local_paths(0, 1 << 20, 150).unwrap().len(), 1);
    assert_eq!(doc.extract_bounded_page_local_paths(0, 1 << 20, 50).unwrap().len(), 0);
}

fn form_with(content: &str) -> String {
    format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    )
}

#[test]
fn bounded_page_local_paths_stop_at_a_form_that_closes_fills_or_strokes_a_path() {
    for op in ["s", "f*", "b", "B", "B*", "b*"] {
        let form = form_with(&format!("0 0 m 1 1 l {op}"));
        assert_eq!(
            page_local_path_count(&page_with_xobject("/X1 Do", &form)),
            0,
            "a form that paints with `{op}`"
        );
    }
}

#[test]
fn bounded_page_local_paths_stop_at_a_form_that_paints_a_shading_or_an_inline_image() {
    for content in ["/Sh1 sh", "q BI /W 1 /H 1 /CS /G /BPC 8 ID a EI Q"] {
        let form = form_with(content);
        assert_eq!(
            page_local_path_count(&page_with_xobject("/X1 Do", &form)),
            0,
            "a form holding `{content}`"
        );
    }
}

#[test]
fn bounded_page_local_paths_stop_at_a_stream_that_is_not_a_form() {
    let postscript = "<< /Type /XObject /Subtype /PS /Length 6 >>\nstream\nBT ET\nendstream";
    let untyped = "<< /Type /XObject /Length 6 >>\nstream\nBT ET\nendstream";
    assert_eq!(page_local_path_count(&page_with_xobject("/X1 Do", postscript)), 0);
    assert_eq!(page_local_path_count(&page_with_xobject("/X1 Do", untyped)), 0);
}

#[test]
fn bounded_page_local_paths_read_a_form_painted_twice_only_once() {
    let padded = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Length 713 >>\nstream\n{}BT ET        \nendstream",
        " ".repeat(700)
    );
    let doc = page_with_xobject("/X1 Do /X1 Do", &padded);
    assert_eq!(doc.extract_bounded_page_local_paths(0, 1000, 10_000).unwrap().len(), 1);
}

fn pagination_separator_test_doc(contents: &str, first_stream: &[u8], filter: &str) -> PdfDocument {
    let page = format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {contents} /Resources <<>> >>");
    let mut stream = format!("<< /Length {} {filter} >>\nstream\n", first_stream.len()).into_bytes();
    stream.extend_from_slice(first_stream);
    stream.extend_from_slice(b"\nendstream");
    PdfDocument::from_bytes(build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &[
            (3, page.as_bytes()),
            (4, &stream),
            (5, b"<< /Filter /FlateDecode /Length 3 >>\nstream\nbad\nendstream"),
            (6, b"[4 0 R 5 0 R]"),
        ],
    ))
    .unwrap()
}

#[test]
fn bottom_pagination_query_requires_explicit_attachment_and_a_filled_rule() {
    use crate::geometry::Rect;

    let rect = "0 g 70 90 144 0.5 re f*";
    let bottom = "/Artifact << /Type /Pagination /Attached [/Bottom] >> BDC";
    let cases = [
        (
            format!("{bottom} q 0 0 612 792 re W* n Q {rect} EMC"),
            Some(Rect::new(70.0, 90.0, 144.0, 0.5)),
            1,
        ),
        (rect.to_owned(), None, 1),
        (
            format!("/Artifact << /Type /Pagination /Attached [/Top] >> BDC {rect} EMC"),
            None,
            1,
        ),
        (
            format!("/Artifact << /Type /Pagination /Subtype /Footer >> BDC {rect} EMC"),
            None,
            1,
        ),
        (format!("{bottom} 0 g 70 90 144 0.5 re S EMC"), None, 1),
        (format!("{bottom} q 0 0 20 20 re W* n {rect} Q EMC"), None, 0),
        (format!("{bottom} {rect}"), None, 1),
        (format!("/OC /Unresolved BDC {bottom} {rect} EMC EMC"), None, 1),
        (format!("/OC BMC {bottom} {rect} EMC EMC"), None, 1),
        (
            format!("/OC /Unresolved BDC EMC {bottom} {rect} EMC"),
            Some(Rect::new(70.0, 90.0, 144.0, 0.5)),
            1,
        ),
    ];
    for (stream, expected, expected_normal_paths) in cases {
        let document = pagination_separator_test_doc("4 0 R", stream.as_bytes(), "");
        assert_eq!(
            document.bottom_pagination_separator_bounds(0).unwrap(),
            expected.into_iter().collect::<Vec<_>>(),
            "{stream}"
        );
        let normal_paths = document.extract_paths(0).unwrap();
        assert_eq!(normal_paths.len(), expected_normal_paths, "{stream}");
        for path in &normal_paths {
            assert!(path.artifact_type.is_none(), "{stream}");
        }
    }
}

#[test]
fn bottom_pagination_query_declines_non_separator_paths() {
    let bottom = "/Artifact << /Type /Pagination /Attached [/Bottom] >> BDC";
    for (shape, operation_count, expected) in [
        ("70 90 144 2 re f", 1, Some((144.0, 2.0))),
        ("70 90 24 0.5 re f", 1, Some((24.0, 0.5))),
        ("70 90 144 3 re f", 1, None),
        ("70 90 20 0.5 re f", 1, None),
        ("70 90 144 0.5 re 70 93 144 0.5 re f", 2, None),
        ("70 90 144 0.5 re 200 100 l f", 2, None),
        ("70 89 m 70 90 144 0.5 re f", 2, None),
    ] {
        let content = format!("{bottom} {shape} EMC");
        let document = pagination_separator_test_doc("4 0 R", content.as_bytes(), "");
        let paths = document.extract_paths(0).unwrap();
        assert_eq!(paths.len(), 1, "{shape}");
        assert_eq!(paths[0].operations.len(), operation_count, "{shape}");
        assert!(paths[0].has_fill(), "{shape}");
        let expected: Vec<_> = expected
            .map(|(width, height)| crate::geometry::Rect::new(70.0, 90.0, width, height))
            .into_iter()
            .collect();
        assert_eq!(
            document.bottom_pagination_separator_bounds(0).unwrap(),
            expected,
            "{shape}"
        );
    }
}

#[test]
fn bottom_pagination_query_requires_complete_single_content() {
    use crate::geometry::Rect;
    use std::io::Write;

    let content = b"/Artifact << /Type /Pagination /Attached [/Bottom] >> BDC 70 90 144 0.5 re f* EMC";
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(content).unwrap();
    let compressed = encoder.finish().unwrap();
    let test = |data: &[u8]| pagination_separator_test_doc("4 0 R", data, "/Filter /FlateDecode");
    assert_eq!(
        test(&compressed).bottom_pagination_separator_bounds(0).unwrap(),
        [Rect::new(70.0, 90.0, 144.0, 0.5)]
    );
    assert!(
        test(&compressed[..compressed.len() - 1])
            .bottom_pagination_separator_bounds(0)
            .unwrap()
            .is_empty()
    );

    for contents in ["[4 0 R 5 0 R]", "6 0 R"] {
        let document = pagination_separator_test_doc(contents, content, "");
        assert_eq!(document.extract_paths(0).unwrap().len(), 1, "{contents}");
        assert!(
            document.bottom_pagination_separator_bounds(0).unwrap().is_empty(),
            "{contents}"
        );
    }

    for unsupported in [b" 20 Tf".as_slice(), b" /DeviceRGB cs"] {
        let mut incomplete = content.to_vec();
        incomplete.extend_from_slice(unsupported);
        let document = pagination_separator_test_doc("4 0 R", &incomplete, "");
        assert_eq!(document.extract_paths(0).unwrap().len(), 1, "{unsupported:?}");
        assert!(document.bottom_pagination_separator_bounds(0).unwrap().is_empty());
    }
}

#[test]
fn bottom_pagination_query_declines_text_clipping_modes() {
    use crate::geometry::Rect;

    for mode in 0..=7 {
        let content = format!(
            "BT /F1 12 Tf {mode} Tr (Clip) Tj ET \
             /Artifact << /Type /Pagination /Attached [/Bottom] >> BDC 70 90 144 0.5 re f* EMC"
        );
        let document = pagination_separator_test_doc("4 0 R", content.as_bytes(), "");
        assert_eq!(document.extract_paths(0).unwrap().len(), 1, "{mode}");
        let expected = if mode < 4 {
            vec![Rect::new(70.0, 90.0, 144.0, 0.5)]
        } else {
            Vec::new()
        };
        assert_eq!(
            document.bottom_pagination_separator_bounds(0).unwrap(),
            expected,
            "{mode}"
        );
    }
}

/// Each sibling Form resolves its nested `Do` names in its own /Resources, so the page visits
/// its `SIBLINGS` forms and each sibling's `SIBLINGS` local dead-end forms once: exactly
/// `SIBLINGS + SIBLINGS²` visits. Resolving the names against the page scope instead recurses
/// sibling into sibling and spends the budget long before the last visit.
#[test]
fn sibling_forms_with_colliding_names_visit_only_their_own_resources() {
    use super::super::paths::FormPathBudget;

    const SIBLINGS: u32 = 8;
    const FIRST_SIBLING: u32 = 5;
    const FIRST_LOCAL: u32 = FIRST_SIBLING + SIBLINGS;
    let names = |first: u32| -> String {
        (0..SIBLINGS)
            .map(|j| format!("/Im{} {} 0 R ", j + 1, first + j))
            .collect()
    };
    let content: String = (0..SIBLINGS).map(|j| format!("/Im{} Do\n", j + 1)).collect();
    let page = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /XObject << {}>> >> >>",
        names(FIRST_SIBLING)
    );
    let page_stream = format!("<< /Length {} >>\nstream\n{content}endstream", content.len());
    let sibling_content = format!("0 0 m 1 1 l S\n{content}");
    let siblings: Vec<String> = (0..SIBLINGS)
        .map(|i| {
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] \
                 /Resources << /XObject << {}>> >> /Length {} >>\nstream\n{sibling_content}endstream",
                names(FIRST_LOCAL + i * SIBLINGS),
                sibling_content.len()
            )
        })
        .collect();
    let empty = b"<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length 0 >>\nstream\n\nendstream";
    let mut objects: Vec<(u32, &[u8])> = vec![(3, page.as_bytes()), (4, page_stream.as_bytes())];
    objects.extend((FIRST_SIBLING..).zip(siblings.iter().map(String::as_bytes)));
    objects.extend((FIRST_LOCAL..FIRST_LOCAL + SIBLINGS * SIBLINGS).map(|id| (id, &empty[..])));
    let pdf = build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &objects,
    );
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    let visits = (SIBLINGS + SIBLINGS * SIBLINGS) as usize;
    let (bytes, operators) = (1 << 20, 100_000);

    let paths = doc
        .extract_paths_with_form_budget(0, FormPathBudget::new(visits, bytes, operators))
        .unwrap();
    assert_eq!(paths.len(), SIBLINGS as usize);
    let error = doc
        .extract_paths_with_form_budget(0, FormPathBudget::new(visits - 1, bytes, operators))
        .unwrap_err();
    assert!(error.to_string().contains("exceeded the page work budget"), "{error}");
}

/// One page that draws a curve and paints each named form, whose objects start at 5.
fn page_with_forms(paint: &str, forms: &[(&str, String)]) -> PdfDocument {
    PdfDocument::from_bytes(page_with_forms_bytes(paint, forms)).unwrap()
}

/// The file of [`page_with_forms`].
fn page_with_forms_bytes(paint: &str, forms: &[(&str, String)]) -> Vec<u8> {
    let names: Vec<_> = forms
        .iter()
        .enumerate()
        .map(|(index, (name, _))| format!("/{name} {} 0 R", 5 + index))
        .collect();
    let content = format!("{paint} 100 100 m 150 200 200 200 250 100 c S");
    let page = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /XObject << {} >> >> >>",
        names.join(" ")
    );
    let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
    let mut objects: Vec<(u32, &[u8])> = vec![(3, page.as_bytes()), (4, stream.as_bytes())];
    objects.extend((5..).zip(forms.iter().map(|(_, body)| body.as_bytes())));
    build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &objects,
    )
}

/// Whether the followed read passes the page under the byte and operator limits.
fn followed_read(doc: &PdfDocument, byte_limit: usize, operator_limit: usize) -> bool {
    doc.bounded_page_local_read_passes(0, byte_limit, operator_limit, true)
        .unwrap()
}

fn followed(doc: &PdfDocument) -> bool {
    followed_read(doc, 1 << 20, 10_000)
}

fn plain(doc: &PdfDocument) -> bool {
    doc.bounded_page_local_read_passes(0, 1 << 20, 10_000, false).unwrap()
}

/// A page that paints `count` forms of `body`, named `F0` and up.
fn page_with_many_forms(count: usize, body: &str) -> PdfDocument {
    let names: Vec<String> = (0..count).map(|index| format!("F{index}")).collect();
    let forms: Vec<(&str, String)> = names.iter().map(|name| (name.as_str(), form_with(body))).collect();
    let paint: String = names.iter().map(|name| format!("/{name} Do ")).collect();
    page_with_forms(&paint, &forms)
}

#[test]
fn a_followed_read_follows_a_form_that_fills_or_strokes_a_path() {
    for op in ["S", "s", "f", "f*", "b", "B", "B*", "b*"] {
        let doc = page_with_forms("/X1 Do", &[("X1", form_with(&format!("0 0 m 1 1 l {op}")))]);
        assert!(followed(&doc), "the followed read passes the `{op}` form");
        assert_eq!(page_local_path_count(&doc), 0, "the default read stops at `{op}`");
    }
}

#[test]
fn a_followed_read_follows_a_form_that_paints_an_image_form_or_text() {
    let logo = form_with("q 10 0 0 10 0 0 cm /Lg Do Q");
    let nested = form_with("/X2 Do");
    let doc = page_with_forms(
        "/X1 Do",
        &[("X1", logo), ("Lg", IMAGE_X1.to_string()), ("X2", FORM_X1.to_string())],
    );
    assert!(followed(&doc), "a form that paints an image");
    assert_eq!(page_local_path_count(&doc), 0);
    let doc = page_with_forms("/X1 Do", &[("X1", nested), ("X2", FORM_X1.to_string())]);
    assert!(followed(&doc), "a form that paints a form that fills");
    assert_eq!(page_local_path_count(&doc), 0);
    let doc = page_with_forms("/X1 Do", &[("X1", TEXT_FORM_X1.to_string())]);
    assert!(followed(&doc), "a form that paints text only");
}

#[test]
fn a_followed_read_stops_at_a_form_with_an_inline_image() {
    let doc = page_with_forms("/X1 Do", &[("X1", form_with("q BI /W 1 /H 1 /CS /G /BPC 8 ID a EI Q"))]);
    assert!(!followed(&doc));
}

#[test]
fn a_followed_read_still_stops_at_a_clip_in_a_form_that_paints() {
    for content in [
        "0 0 1 1 re W n 0 0 1 1 re f",
        "q 0 0 1 1 re W* n 0 0 m 1 1 l S Q",
        "0 0 1 1 re W n /X2 Do",
    ] {
        let doc = page_with_forms(
            "/X1 Do",
            &[("X1", form_with(content)), ("X2", TEXT_FORM_X1.to_string())],
        );
        assert!(!followed(&doc), "a form holding `{content}`");
    }
}

#[test]
fn a_followed_read_passes_a_paint_free_form_that_holds_a_clip() {
    for content in [
        "0 0 1 1 re W n",
        "q 0 -12 468 16 re W n BT /F1 8 Tf (Running header) Tj ET Q",
    ] {
        let doc = page_with_forms("/X1 Do", &[("X1", form_with(content))]);
        assert!(followed(&doc), "a form holding `{content}`");
    }
}

#[test]
fn a_followed_read_passes_a_paint_free_clipped_form_inside_a_form_it_follows() {
    let outer = form_with("0 0 1 1 re f /X2 Do");
    let inner = form_with("q 0 0 1 1 re W n BT ET Q");
    assert!(followed(&page_with_forms("/X1 Do", &[("X1", outer), ("X2", inner)])));
}

#[test]
fn a_followed_read_passes_more_than_64_paint_free_forms() {
    assert!(followed(&page_with_many_forms(66, "q Q")));
}

#[test]
fn a_followed_read_passes_more_than_64_forms_that_paint() {
    assert!(followed(&page_with_many_forms(66, "0 0 1 1 re f")));
}

#[test]
fn a_followed_read_passes_every_form_the_plain_read_passes() {
    let cases = [
        ("empty", page_with_forms("/X1 Do", &[("X1", form_with(""))]), true),
        (
            "text",
            page_with_forms("/X1 Do", &[("X1", TEXT_FORM_X1.to_string())]),
            true,
        ),
        (
            "clip",
            page_with_forms("/X1 Do", &[("X1", form_with("0 0 1 1 re W n"))]),
            true,
        ),
        (
            "clip with text",
            page_with_forms("/X1 Do", &[("X1", form_with("q 0 0 1 1 re W n BT ET Q"))]),
            true,
        ),
        (
            "save and restore",
            page_with_forms("/X1 Do", &[("X1", form_with("q Q"))]),
            true,
        ),
        ("66 paint-free forms", page_with_many_forms(66, "q Q"), true),
        ("fill", page_with_forms("/X1 Do", &[("X1", FORM_X1.to_string())]), false),
        (
            "nested text",
            page_with_forms(
                "/X1 Do",
                &[("X1", form_with("/X2 Do")), ("X2", TEXT_FORM_X1.to_string())],
            ),
            false,
        ),
    ];
    for (kind, doc, plain_passes) in cases {
        assert_eq!(plain(&doc), plain_passes, "the plain read of a {kind} form");
        assert!(followed(&doc), "the followed read of a {kind} form");
    }
}

#[test]
fn a_followed_read_stops_at_a_form_that_cannot_be_read() {
    let postscript = "<< /Type /XObject /Subtype /PS /Length 6 >>\nstream\nBT ET\nendstream".to_string();
    let doc = page_with_forms("/X1 Do", &[("X1", postscript)]);
    assert!(!followed(&doc), "a stream that is not a form");
    let doc = page_with_forms("/X9 Do", &[("X1", FORM_X1.to_string())]);
    assert!(!followed(&doc), "a name that is not a resource");
    let doc = page_with_forms("/X1 Do", &[("X1", form_with("/Missing Do"))]);
    assert!(!followed(&doc), "a nested name that is not a resource");
}

#[test]
fn a_followed_read_follows_forms_to_a_fixed_depth() {
    let chain = |forms: usize| {
        let names = ["X1", "X2", "X3", "X4", "X5", "X6"];
        let objects: Vec<_> = (0..forms)
            .map(|index| {
                let body = if index + 1 == forms {
                    "0 0 1 1 re f".to_string()
                } else {
                    format!("/{} Do", names[index + 1])
                };
                (names[index], form_with(&body))
            })
            .collect();
        page_with_forms("/X1 Do", &objects)
    };
    assert!(followed(&chain(5)));
    assert!(!followed(&chain(6)));
}

#[test]
fn a_followed_read_charges_form_streams_to_the_byte_limit() {
    let padded = form_with(&format!("{}0 0 1 1 re f", " ".repeat(2000)));
    let doc = page_with_forms("/X1 Do", &[("X1", padded)]);
    assert!(followed_read(&doc, 1 << 20, 10_000));
    assert!(!followed_read(&doc, 1000, 10_000));
}

#[test]
fn a_followed_read_shares_the_byte_limit_between_nested_forms() {
    let padded = |text: &str| form_with(&format!("{}{text}", " ".repeat(700)));
    let doc = page_with_forms("/X1 Do", &[("X1", padded("/X2 Do")), ("X2", padded("0 0 1 1 re f"))]);
    assert!(followed_read(&doc, 2000, 10_000));
    assert!(!followed_read(&doc, 1000, 10_000));
}

#[test]
fn a_followed_read_charges_form_operators_to_the_operator_limit() {
    let doc = page_with_forms(
        "/X1 Do",
        &[("X1", form_with(&format!("{}0 0 1 1 re f", "q Q ".repeat(50))))],
    );
    assert!(followed_read(&doc, 1 << 20, 10_000));
    assert!(!followed_read(&doc, 1 << 20, 20));
}

#[test]
fn a_followed_read_accepts_a_form_that_exactly_fills_the_byte_limit() {
    let body = format!("{}0 0 1 1 re f", " ".repeat(2000));
    let doc = page_with_forms("/X1 Do", &[("X1", form_with(&body))]);
    // The page stream fits the limit on its own; the form stream has the whole limit to itself. ~keep
    assert!(followed_read(&doc, body.len(), 10_000));
    assert!(!followed_read(&doc, body.len() - 1, 10_000));
}

#[test]
fn a_followed_read_reads_a_form_painted_twice_only_once() {
    let padded = form_with(&format!("{}0 0 1 1 re f", " ".repeat(700)));
    let doc = page_with_forms("/X1 Do /X1 Do", &[("X1", padded)]);
    assert!(followed_read(&doc, 1000, 10_000));
}

#[test]
fn a_followed_read_ends_at_a_form_that_paints_itself() {
    let doc = page_with_forms("/X1 Do", &[("X1", form_with("0 0 1 1 re f /X1 Do"))]);
    assert!(followed(&doc));
}

#[test]
fn a_followed_read_reads_one_form_under_two_names_only_once() {
    let padded = form_with(&format!("{}0 0 1 1 re f", " ".repeat(700)));
    let content = "/X1 Do /X2 Do 100 100 m 150 200 200 200 250 100 c S";
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
                /Resources << /XObject << /X1 5 0 R /X2 5 0 R >> >> >>";
    let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
    let pdf = build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &[(3, page.as_bytes()), (4, stream.as_bytes()), (5, padded.as_bytes())],
    );
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    assert!(
        followed_read(&doc, 1000, 10_000),
        "two paints of one form, one read of its 700 bytes"
    );
    assert!(!followed_read(&doc, 500, 10_000));
}

fn filled_bboxes(paths: &[crate::elements::PathContent]) -> Vec<(f32, f32)> {
    paths
        .iter()
        .filter(|p| p.has_fill())
        .map(|p| (p.bbox.x, p.bbox.y))
        .collect()
}

#[test]
fn bounded_filled_paths_are_the_filled_paths_of_the_full_read() {
    let repeat = form_with("0 0 1 1 re f");
    for (paint, form) in [
        ("0 0 1 1 re f 0 0 m 1 1 l S 2 2 1 1 re B", FORM_X1.to_string()),
        ("/X1 Do 0 0 m 1 1 l S /X1 Do", repeat.clone()),
        ("/X1 Do /X1 Do", repeat.clone()),
        ("/X1 Do /X1 Do", form_with("0 0 m 1 1 l S 0 0 1 1 re f")),
        ("/X1 Do", form_with("0 0 m 1 1 l S 0 0 1 1 re W n 0 0 1 1 re f")),
    ] {
        let doc = page_with_xobject(paint, &form);
        let filled = doc.extract_bounded_page_filled_paths(0, 1 << 20).unwrap();
        assert!(filled.iter().all(|p| p.has_fill()), "`{paint}` keeps fills only");
        assert_eq!(
            filled_bboxes(&filled),
            filled_bboxes(&doc.extract_paths(0).unwrap()),
            "`{paint}` keeps the fills of the full read"
        );
    }
}

#[test]
fn bounded_filled_paths_stop_at_an_inline_image_or_the_byte_limit() {
    let doc = page_with_xobject("0 0 1 1 re f", IMAGE_X1);
    assert_eq!(doc.extract_bounded_page_filled_paths(0, 1 << 20).unwrap().len(), 1);
    assert_eq!(doc.extract_bounded_page_filled_paths(0, 10).unwrap().len(), 0);
    let paint = "0 0 1 1 re f q BI /W 1 /H 1 /CS /G /BPC 8 ID a EI Q";
    let doc = page_with_xobject(paint, IMAGE_X1);
    assert_eq!(
        doc.extract_bounded_page_filled_paths(0, 1 << 20).unwrap().len(),
        0,
        "`{paint}`"
    );
}

/// The lower-left corners of the filled paths that the bounded read keeps.
fn bounded_fills(paint: &str, forms: &[(&str, String)]) -> Vec<(f32, f32)> {
    let doc = page_with_forms(paint, forms);
    filled_bboxes(&doc.extract_bounded_page_filled_paths(0, 1 << 20).unwrap())
}

#[test]
fn bounded_filled_paths_read_past_a_page_clip_and_drop_the_fills_it_hides() {
    let cases = [
        (
            "a fill the clip holds",
            "0 0 10 10 re W n 2 2 1 1 re f",
            vec![(2.0, 2.0)],
        ),
        ("a fill outside the clip", "0 0 10 10 re W n 20 20 1 1 re f", vec![]),
        (
            "an even-odd clip",
            "0 0 10 10 re W* n 2 2 1 1 re f 20 20 1 1 re f",
            vec![(2.0, 2.0)],
        ),
        (
            "a fill that crosses the clip edge",
            "0 0 10 10 re W n 8 8 5 5 re f",
            vec![(8.0, 8.0)],
        ),
        (
            "a fill painted before the clip",
            "20 20 1 1 re f 0 0 10 10 re W n",
            vec![(20.0, 20.0)],
        ),
        (
            "a path that clips and fills",
            "0 0 10 10 re W f 20 20 1 1 re f",
            vec![(0.0, 0.0)],
        ),
        (
            "the bounding box of a triangle",
            "0 0 m 10 0 l 0 10 l h W n 9 9 1 1 re f",
            vec![(9.0, 9.0)],
        ),
    ];
    for (name, paint, kept) in cases {
        assert_eq!(bounded_fills(paint, &[]), kept, "{name}: `{paint}`");
    }
}

#[test]
fn the_bounded_read_hides_no_later_fill_behind_a_clip_whose_path_is_malformed() {
    let cases = [
        ("a clip with no path", "W n 20 20 1 1 re f", vec![(20.0, 20.0)]),
        (
            "a fill that a clip of an earlier path leaves",
            "0 0 50 50 re W n 10 10 5 5 re f",
            vec![(10.0, 10.0)],
        ),
    ];
    for (name, paint, expected) in cases {
        assert_eq!(bounded_fills(paint, &[]), expected, "{name}: `{paint}`");
    }
}

#[test]
fn a_page_clip_ends_with_the_save_that_holds_it() {
    let cases = [
        (
            "a clip closed by its restore",
            "q 0 0 10 10 re W n Q 20 20 1 1 re f",
            vec![(20.0, 20.0)],
        ),
        (
            "an inner restore returns the outer clip",
            "0 0 20 20 re W n q 10 10 20 20 re W n Q 5 5 1 1 re f 25 25 1 1 re f",
            vec![(5.0, 5.0)],
        ),
        (
            "a restore that has no save",
            "Q 0 0 10 10 re W n 20 20 1 1 re f",
            vec![],
        ),
    ];
    for (name, paint, kept) in cases {
        assert_eq!(bounded_fills(paint, &[]), kept, "{name}: `{paint}`");
    }
}

#[test]
fn a_page_clip_inside_a_clip_keeps_only_their_overlap() {
    let cases = [
        (
            "the overlap of two clips",
            "0 0 20 20 re W n q 10 10 20 20 re W n 5 5 1 1 re f 25 25 1 1 re f 15 15 1 1 re f Q",
            vec![(15.0, 15.0)],
        ),
        (
            "clips that do not meet hide a fill that spans both",
            "0 0 5 5 re W n q 10 10 5 5 re W n 0 0 20 20 re f 12 12 1 1 re f 1 1 1 1 re f Q",
            vec![],
        ),
    ];
    for (name, paint, kept) in cases {
        assert_eq!(bounded_fills(paint, &[]), kept, "{name}: `{paint}`");
    }
}

#[test]
fn a_page_clip_hides_the_fills_of_a_form_it_paints_over_and_a_form_clip_stays_in_the_form() {
    let cases = [
        (
            "a form under a clip that hides it",
            "0 0 10 10 re W n /X1 Do",
            "20 20 1 1 re f",
            vec![],
        ),
        (
            "a form under a clip that holds it",
            "0 0 30 30 re W n /X1 Do",
            "20 20 1 1 re f",
            vec![(20.0, 20.0)],
        ),
        (
            "a clip inside a form",
            "/X1 Do 20 20 1 1 re f",
            "0 0 1 1 re W n",
            vec![(20.0, 20.0)],
        ),
    ];
    for (name, paint, form, kept) in cases {
        assert_eq!(
            bounded_fills(paint, &[("X1", form_with(form))]),
            kept,
            "{name}: `{paint}`"
        );
    }
}

#[test]
fn bounded_page_local_paths_still_stop_at_a_page_clip() {
    let clipped = page_with_forms("0 0 10 10 re W n", &[]);
    let plain_page = page_with_forms("0 0 10 10 re n", &[]);
    assert_eq!(page_local_path_count(&clipped), 0);
    assert_eq!(page_local_path_count(&plain_page), 1);
}

#[test]
fn bounded_read_passes_a_page_with_a_clip_and_no_painting_form() {
    let cases = [
        ("", FORM_X1.to_string(), true),
        ("/X1 Do", FORM_X1.to_string(), false),
        ("/X1 Do", TEXT_FORM_X1.to_string(), true),
        ("/X1 Do", form_with("0 0 1 1 re W n"), true),
        ("0 0 1 1 re W n", TEXT_FORM_X1.to_string(), true),
        ("0 0 1 1 re W* n /X1 Do", FORM_X1.to_string(), false),
    ];
    for (paint, form, passes) in cases {
        let doc = page_with_xobject(paint, &form);
        assert_eq!(
            doc.bounded_page_local_read_passes(0, 1 << 20, 10_000, false).unwrap(),
            passes,
            "`{paint}`"
        );
    }
    let doc = page_with_xobject("", FORM_X1);
    assert!(
        !doc.bounded_page_local_read_passes(0, 10, 10_000, false).unwrap(),
        "over the byte limit"
    );
    assert!(
        !doc.bounded_page_local_read_passes(0, 1 << 20, 5, false).unwrap(),
        "over the operator limit"
    );
    let content = "0 0 1 1 re f";
    let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
    let page = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>";
    let flat = PdfDocument::from_bytes(build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &[(3, page.as_slice()), (4, stream.as_bytes())],
    ))
    .unwrap();
    assert!(
        !flat.bounded_page_local_read_passes(0, 1 << 20, 10_000, false).unwrap(),
        "a page that draws no curve"
    );
}

#[test]
fn a_chain_of_six_forms_is_refused_whatever_the_paint_order() {
    let names = ["X1", "X2", "X3", "X4", "X5"];
    let mut objects: Vec<(&str, String)> = (0..5)
        .map(|index| {
            let body = if index == 4 {
                "0 0 1 1 re f".to_string()
            } else {
                format!("/{} Do", names[index + 1])
            };
            (names[index], form_with(&body))
        })
        .collect();
    objects.push(("G", form_with("/X1 Do")));
    assert!(followed(&page_with_forms("/X1 Do", &objects)), "a chain of five");
    assert!(
        !followed(&page_with_forms("/G Do /X1 Do", &objects)),
        "the six-form chain painted first"
    );
    assert!(
        !followed(&page_with_forms("/X1 Do /G Do", &objects)),
        "the five-form chain painted first"
    );
}

#[test]
fn a_bounded_read_stops_past_the_form_visit_limit() {
    let page = |paints: usize| page_with_forms(&"/X1 Do ".repeat(paints), &[("X1", form_with("q Q"))]);
    let read = |doc: &PdfDocument, through_forms: bool| {
        doc.bounded_page_local_read_passes(0, 1 << 20, 1_000_000, through_forms)
            .unwrap()
    };
    let doc = page(16_384);
    assert!(read(&doc, false) && read(&doc, true), "16,384 paints of a form");
    let doc = page(16_385);
    assert!(!read(&doc, false), "16,385 paints of a form, plain read");
    assert!(!read(&doc, true), "16,385 paints of a form, followed read");
}

#[test]
fn a_followed_read_reads_a_form_without_resources_in_each_scope_that_paints_it() {
    // F has no Resources, so its `/A` is the A of whoever paints it: a fill on the page, a clipped fill in P. ~keep
    let own = "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << /XObject << /F 5 0 R /A 8 0 R >> >> \
               /Length 5 >>\nstream\n/F Do\nendstream";
    let objects = [
        ("F", form_with("/A Do")),
        ("A", form_with("0 0 1 1 re f")),
        ("P", own.to_string()),
        ("B", form_with("0 0 1 1 re W n 0 0 1 1 re f")),
    ];
    assert!(followed(&page_with_forms("/F Do", &objects)), "F in the page's scope");
    assert!(!followed(&page_with_forms("/P Do", &objects)), "F in P's scope");
    assert!(!followed(&page_with_forms("/P Do /F Do", &objects)), "P painted first");
    assert!(
        !followed(&page_with_forms("/F Do /P Do", &objects)),
        "F painted on the page first"
    );
}

#[test]
fn a_followed_read_keeps_a_resources_dictionary_apart_from_the_same_object_read_as_xobject_names() {
    // Object 7 is P's Resources, where `/A` is the fill 5, and Q's XObject dictionary, where `/A` is the
    // clipped fill 6. ~keep
    let with_resources = |resources: &str| {
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources {resources} /Length 5 >>\n\
             stream\n/A Do\nendstream"
        )
    };
    let objects = [
        ("A", form_with("0 0 1 1 re f")),
        ("B", form_with("0 0 1 1 re W n 0 0 1 1 re f")),
        ("R", "<< /XObject << /A 5 0 R >> /A 6 0 R >>".to_string()),
        ("P", with_resources("7 0 R")),
        ("Q", with_resources("<< /XObject 7 0 R >>")),
    ];
    assert!(
        followed(&page_with_forms("/P Do", &objects)),
        "the fill through P's Resources"
    );
    assert!(
        !followed(&page_with_forms("/Q Do", &objects)),
        "the clipped fill through Q's names"
    );
    assert!(
        !followed(&page_with_forms("/P Do /Q Do", &objects)),
        "Q painted after P"
    );
}

/// A page whose `/Logo` is an image, and a form `X1` that paints `/Logo` and holds `resources` as its
/// `/Resources` entry, or none. Object 7 is the entry the form can point at.
fn page_with_logo_form(resources: Option<&str>, object_7: &str, break_object_7: bool) -> PdfDocument {
    let content = "0 0 1 1 re f /Logo Do";
    let entry = resources.map_or(String::new(), |entry| format!("/Resources {entry} "));
    let form = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] {entry}/Length {} >>\nstream\n{content}\nendstream",
        content.len()
    );
    let mut pdf = page_with_forms_bytes(
        "/X1 Do",
        &[
            ("Logo", IMAGE_X1.to_string()),
            ("X1", form),
            ("R", object_7.to_string()),
        ],
    );
    if break_object_7 {
        const HEADER: &[u8] = b"7 0 obj";
        let at = pdf.windows(HEADER.len()).position(|window| window == HEADER).unwrap();
        pdf[at..at + HEADER.len()].copy_from_slice(b"X 0 bad");
    }
    PdfDocument::from_bytes(pdf).unwrap()
}

#[test]
fn a_followed_read_refuses_a_form_whose_indirect_resources_do_not_load() {
    // Object 7 has a damaged header, so it does not load. The form names a Resources entry, so the
    // page's `/Logo` is not the form's `/Logo`. ~keep
    let own = "<< /XObject << /Logo 5 0 R >> >>";
    let doc = page_with_logo_form(Some("7 0 R"), own, true);
    assert!(
        doc.load_object_shared(ObjectRef::new(7, 0)).is_err(),
        "the fixture's Resources object must not load"
    );
    assert!(!followed(&doc), "the form's own Resources never loaded");
    // Controls: the same form with a Resources object that loads names the image itself; with no entry
    // it resolves `/Logo` in the page's scope; with a loaded entry that lacks `/Logo` the name is unbound.
    let doc = page_with_logo_form(Some("7 0 R"), own, false);
    assert!(doc.load_object_shared(ObjectRef::new(7, 0)).is_ok());
    assert!(followed(&doc), "a Resources object that loads and binds /Logo");
    assert!(followed(&page_with_logo_form(None, own, false)), "no /Resources entry");
    assert!(
        !followed(&page_with_logo_form(Some("7 0 R"), "<< /XObject << >> >>", false)),
        "a Resources object that loads and does not bind /Logo"
    );
}

/// The boxes of the filled paths that the read cut to the page clip keeps: x, y, width, height.
fn clipped_fill_boxes(paint: &str, forms: &[(&str, String)]) -> Vec<(f32, f32, f32, f32)> {
    let doc = page_with_forms(paint, forms);
    let paths = doc.extract_paths_cut_to_clip(0).unwrap();
    paths
        .iter()
        .filter(|p| p.has_fill())
        .map(|p| (p.bbox.x, p.bbox.y, p.bbox.width, p.bbox.height))
        .collect()
}

#[test]
fn a_filled_path_cut_to_the_page_clip_has_the_visible_box() {
    let rule = "0 0 100 2 re W* n 0 0 100 40 re f";
    assert_eq!(clipped_fill_boxes(rule, &[]), vec![(0.0, 0.0, 100.0, 2.0)]);
    let exact = clipped_fill_boxes("0 0 100 2 re f", &[]);
    assert_eq!(
        clipped_fill_boxes(rule, &[]),
        exact,
        "a clipped fill and the exact fill of the same rule"
    );
}

#[test]
fn a_path_cut_to_the_page_clip_is_cut_by_every_clip_that_encloses_it() {
    let cases = [
        ("no clip", "0 0 100 40 re f", (0.0, 0.0, 100.0, 40.0)),
        (
            "a clip that holds the path",
            "0 0 200 200 re W n 0 0 100 40 re f",
            (0.0, 0.0, 100.0, 40.0),
        ),
        (
            "a clip on one edge",
            "50 0 10 10 re W n 0 0 100 40 re f",
            (50.0, 0.0, 10.0, 10.0),
        ),
        (
            "two clips",
            "0 0 100 30 re W n q 0 20 100 30 re W n 0 0 100 40 re f Q",
            (0.0, 20.0, 100.0, 10.0),
        ),
        (
            "a clip that ended",
            "q 0 0 100 2 re W n Q 0 0 100 40 re f",
            (0.0, 0.0, 100.0, 40.0),
        ),
        (
            "a path that the clip hides keeps its box",
            "0 0 10 10 re W n 20 20 5 5 re f",
            (20.0, 20.0, 5.0, 5.0),
        ),
    ];
    for (name, paint, expected) in cases {
        assert_eq!(
            clipped_fill_boxes(paint, &[]).last(),
            Some(&expected),
            "{name}: `{paint}`"
        );
    }
}

/// The boxes of every path of `paint` that the read cut to the page clip keeps, painted with or without a
/// fill. The page of [`page_with_forms`] ends with a stroked curve of its own, which this leaves out.
fn clipped_path_boxes(paint: &str) -> Vec<(f32, f32, f32, f32)> {
    let doc = page_with_forms(paint, &[]);
    let paths = doc.extract_paths_cut_to_clip(0).unwrap();
    let own = paths.len() - 1;
    paths[..own]
        .iter()
        .map(|p| (p.bbox.x, p.bbox.y, p.bbox.width, p.bbox.height))
        .collect()
}

#[test]
fn a_clip_takes_hold_after_the_paint_operator_of_its_own_path() {
    // The stroke of `10 50 m 90 50 l W S` is painted before its clip holds, so the stroke keeps its box.
    assert_eq!(clipped_path_boxes("10 50 m 90 50 l W S"), vec![(10.0, 50.0, 80.0, 0.0)]);
    // The clip of a line has no area and hides the next path, which the cut read keeps with its own box.
    assert_eq!(
        clipped_path_boxes("10 50 m 90 50 l W S 0 0 100 100 re f").last(),
        Some(&(0.0, 0.0, 100.0, 100.0))
    );
}

#[test]
fn a_stroke_next_to_a_clip_keeps_the_strip_of_its_width_inside_the_clip() {
    let paint = "0 0 50 50 re W n 4 w 10 51 m 40 51 l S";
    assert_eq!(clipped_path_boxes(paint), vec![(10.0, 49.0, 30.0, 1.0)]);
    let doc = page_with_forms(paint, &[]);
    let boxes: Vec<_> = doc
        .extract_paths(0)
        .unwrap()
        .iter()
        .map(|p| (p.bbox.x, p.bbox.y))
        .collect();
    assert_eq!(boxes.first(), Some(&(10.0, 49.0)), "the full read");
}

#[test]
fn a_rectangle_with_missing_operands_before_a_clip_hides_no_later_path() {
    for paint in [
        "0 0 50 re W n 20 20 1 1 re f",
        "0 0 50 re W* n 20 20 1 1 re f",
        "W n 20 20 1 1 re f",
    ] {
        assert_eq!(
            clipped_fill_boxes(paint, &[]),
            vec![(20.0, 20.0, 1.0, 1.0)],
            "cut read: `{paint}`"
        );
    }
}

#[test]
fn the_full_read_cuts_the_box_of_a_clipped_path_to_the_clip() {
    let doc = page_with_forms("0 0 100 2 re W* n 0 0 100 40 re f", &[]);
    let boxes: Vec<_> = doc
        .extract_paths(0)
        .unwrap()
        .iter()
        .filter(|p| p.has_fill())
        .map(|p| p.bbox.height)
        .collect();
    assert_eq!(boxes, vec![2.0]);
}
