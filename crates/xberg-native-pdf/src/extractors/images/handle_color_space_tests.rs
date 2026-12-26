use super::*;
use crate::object::{Object, ObjectRef};
use std::collections::HashMap;

fn empty_map() -> HashMap<String, Object> {
    HashMap::new()
}

/// `[/Indexed /DeviceRGB 1 <00 00 00 FF FF FF>]` as a direct array.
fn direct_indexed_rgb() -> Object {
    Object::Array(vec![
        Object::Name("Indexed".to_string()),
        Object::Name("DeviceRGB".to_string()),
        Object::Integer(1),
        Object::String(vec![0, 0, 0, 255, 255, 255]),
    ])
}

#[test]
fn helper_direct_indexed_reports_indexed_with_rgb_base() {
    let entry = direct_indexed_rgb();
    let (cs, base) = resolve_color_space_for_handle(&entry, &empty_map(), None);
    assert_eq!(cs, ColorSpace::Indexed);
    assert_eq!(base, Some(ColorSpace::DeviceRGB));
}

#[test]
fn helper_resource_name_resolves_to_device_gray() {
    // `/CS0` → /DeviceGray via the resource map (not a standard device name,
    // so it is looked up). ~keep
    let mut map = empty_map();
    map.insert("CS0".to_string(), Object::Name("DeviceGray".to_string()));
    let entry = Object::Name("CS0".to_string());
    let (cs, base) = resolve_color_space_for_handle(&entry, &map, None);
    assert_eq!(cs, ColorSpace::DeviceGray);
    assert_eq!(base, None);
}

#[test]
fn helper_resource_name_resolves_to_indexed() {
    let mut map = empty_map();
    map.insert("CS0".to_string(), direct_indexed_rgb());
    let entry = Object::Name("CS0".to_string());
    let (cs, base) = resolve_color_space_for_handle(&entry, &map, None);
    assert_eq!(cs, ColorSpace::Indexed);
    assert_eq!(base, Some(ColorSpace::DeviceRGB));
}

#[test]
fn helper_standard_device_name_not_resource_resolved() {
    // A standard device name must resolve directly and never be looked up,
    // even if the map (incorrectly) shadows it. ~keep
    let mut map = empty_map();
    map.insert("DeviceRGB".to_string(), Object::Name("DeviceGray".to_string()));
    let entry = Object::Name("DeviceRGB".to_string());
    let (cs, base) = resolve_color_space_for_handle(&entry, &map, None);
    assert_eq!(cs, ColorSpace::DeviceRGB);
    assert_eq!(base, None);
}

/// Build a PDF whose object `99 0 obj` is the given colour-space object, so
/// `resolve_color_space_for_handle(99 0 R, .., Some(doc))` can resolve the
/// indirect-ref hop. The catalog/pages are minimal placeholders.
fn pdf_with_cs_object(cs_body: &str) -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets: Vec<(u32, usize)> = Vec::new();

    offsets.push((1, pdf.len()));
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    offsets.push((2, pdf.len()));
    pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");

    offsets.push((3, pdf.len()));
    pdf.extend_from_slice(b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 1 1] >>\nendobj\n");

    offsets.push((99, pdf.len()));
    pdf.extend_from_slice(format!("99 0 obj\n{}\nendobj\n", cs_body).as_bytes());

    let xref_off = pdf.len();
    // Emit a single contiguous xref subsection covering 0..=99 with most
    // entries free; only the objects we wrote are marked in-use. ~keep
    let max_id = 99u32;
    pdf.extend_from_slice(format!("xref\n0 {}\n", max_id + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for id in 1..=max_id {
        if let Some((_, off)) = offsets.iter().find(|(oid, _)| *oid == id) {
            pdf.extend_from_slice(format!("{:010} 00000 n \n", off).as_bytes());
        } else {
            pdf.extend_from_slice(b"0000000000 65535 f \n");
        }
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            max_id + 1,
            xref_off
        )
        .as_bytes(),
    );
    pdf
}

#[test]
fn helper_indirect_indexed_array_de_indexed() {
    let doc = crate::document::PdfDocument::from_bytes(pdf_with_cs_object("[/Indexed /DeviceRGB 1 <000000FFFFFF>]"))
        .expect("synthetic pdf parses");
    let entry = Object::Reference(ObjectRef::new(99, 0));
    let (cs, base) = resolve_color_space_for_handle(&entry, &empty_map(), Some(&doc));
    assert_eq!(cs, ColorSpace::Indexed);
    assert_eq!(base, Some(ColorSpace::DeviceRGB));
}

#[test]
fn helper_indirect_plain_device_gray() {
    let doc = crate::document::PdfDocument::from_bytes(pdf_with_cs_object("/DeviceGray")).unwrap();
    let entry = Object::Reference(ObjectRef::new(99, 0));
    let (cs, base) = resolve_color_space_for_handle(&entry, &empty_map(), Some(&doc));
    assert_eq!(cs, ColorSpace::DeviceGray);
    assert_eq!(base, None);
}

#[test]
fn inline_indexed_consistent_with_xobject() {
    // The inline path uses the same helper, so a direct Indexed array must
    // report `Indexed` + DeviceRGB base — identical to the XObject contract. ~keep
    let entry = direct_indexed_rgb();
    let (xobj_cs, xobj_base) = resolve_color_space_for_handle(&entry, &empty_map(), None);
    let (inline_cs, inline_base) = resolve_color_space_for_handle(&entry, &empty_map(), None);
    assert_eq!(xobj_cs, inline_cs);
    assert_eq!(xobj_base, inline_base);
    assert_eq!(inline_cs, ColorSpace::Indexed);
    assert_eq!(inline_base, Some(ColorSpace::DeviceRGB));
}

/// Build a PDF with an image XObject (object 99) so a handle can be built
/// against a real document and `decode()` exercised. The image is a 1×1
/// uncompressed sample; `cs_name` is written verbatim as its `/ColorSpace`.
fn pdf_with_image_xobject(cs_name: &str, sample: &[u8]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets: Vec<(u32, usize)> = Vec::new();

    offsets.push((1, pdf.len()));
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    offsets.push((2, pdf.len()));
    pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
    offsets.push((3, pdf.len()));
    pdf.extend_from_slice(b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 1 1] >>\nendobj\n");

    offsets.push((99, pdf.len()));
    let header = format!(
        "99 0 obj\n<< /Type /XObject /Subtype /Image /Width 1 /Height 1 \
             /BitsPerComponent 8 /ColorSpace {} /Length {} >>\nstream\n",
        cs_name,
        sample.len()
    );
    pdf.extend_from_slice(header.as_bytes());
    pdf.extend_from_slice(sample);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");

    let xref_off = pdf.len();
    let max_id = 99u32;
    pdf.extend_from_slice(format!("xref\n0 {}\n", max_id + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for id in 1..=max_id {
        if let Some((_, off)) = offsets.iter().find(|(oid, _)| *oid == id) {
            pdf.extend_from_slice(format!("{:010} 00000 n \n", off).as_bytes());
        } else {
            pdf.extend_from_slice(b"0000000000 65535 f \n");
        }
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            max_id + 1,
            xref_off
        )
        .as_bytes(),
    );
    pdf
}

#[test]
fn decode_resolves_resource_name_cs() {
    // Image XObject with `/ColorSpace /CS0`; the page `/Resources/ColorSpace`
    // maps `/CS0 → /DeviceGray`. Before the fix, decode() failed with
    // "Unsupported color space: CS0"; now it succeeds. ~keep
    let doc = crate::document::PdfDocument::from_bytes(pdf_with_image_xobject("/CS0", &[128])).unwrap();
    let obj_ref = ObjectRef::new(99, 0);
    let xobj = doc.load_object(obj_ref).unwrap();
    let dict = xobj.as_dict().expect("image xobject dict").clone();

    let mut map = empty_map();
    map.insert("CS0".to_string(), Object::Name("DeviceGray".to_string()));

    let map = std::sync::Arc::new(map);
    let handle = image_handle_from_xobject(&doc, obj_ref, &dict, crate::content::Matrix::identity(), 0, &map)
        .expect("handle builds");

    assert_eq!(handle.color_space, ColorSpace::DeviceGray);
    assert!(handle.indexed_base().is_none());
    let image = handle.decode().expect("decode resolves resource-name CS");
    assert_eq!(*image.color_space(), ColorSpace::DeviceGray);
}

#[test]
fn xobject_direct_indexed_handle_reports_indexed_with_base() {
    let doc = crate::document::PdfDocument::from_bytes(pdf_with_image_xobject(
        "[/Indexed /DeviceRGB 1 <000000FFFFFF>]",
        &[0],
    ))
    .unwrap();
    let obj_ref = ObjectRef::new(99, 0);
    let dict = doc.load_object(obj_ref).unwrap().as_dict().unwrap().clone();
    let handle = image_handle_from_xobject(
        &doc,
        obj_ref,
        &dict,
        crate::content::Matrix::identity(),
        0,
        &std::sync::Arc::new(empty_map()),
    )
    .unwrap();
    assert_eq!(handle.color_space, ColorSpace::Indexed);
    assert_eq!(handle.indexed_base(), Some(ColorSpace::DeviceRGB));
}
