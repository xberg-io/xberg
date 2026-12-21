use super::tests::{RGB_2X2, image_dict, painted_pdf};
use super::*;

/// [`painted_pdf`] plus a tagged structure tree whose `Figure` elements carry `alt_texts` on
/// the page, in document order.
fn tagged_painted_pdf(content: &[u8], xobjects: &str, images: &[(&str, &[u8])], alt_texts: &[&str]) -> Vec<u8> {
    let struct_root_id = 5 + images.len();
    let figure_ids: Vec<usize> = (0..alt_texts.len()).map(|index| struct_root_id + 1 + index).collect();
    let kids = figure_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        format!("<< /Type /Catalog /Pages 2 0 R /StructTreeRoot {struct_root_id} 0 R >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /XObject << {xobjects} >> >> /Contents 4 0 R >>"
        )
        .into_bytes(),
    ];
    for (dict, data) in std::iter::once(&("", content)).chain(images) {
        let mut object = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        object.extend_from_slice(data);
        object.extend_from_slice(b"\nendstream");
        objects.push(object);
    }
    objects.push(format!("<< /Type /StructTreeRoot /K [{kids}] >>").into_bytes());
    for alt in alt_texts {
        objects.push(
            format!("<< /Type /StructElem /S /Figure /P {struct_root_id} 0 R /Pg 3 0 R /Alt ({alt}) >>").into_bytes(),
        );
    }

    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        pdf.extend_from_slice(object);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for offset in &offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    let size = offsets.len() + 1;
    pdf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

/// A `/Mask` stencil sits between an image and its `/SMask`, so the capped path must keep the
/// soft-mask-applied flag across the stencil and reset it for the next painted image whose own
/// soft mask cannot apply.
#[test]
fn capped_path_keeps_the_stencil_flag_and_resets_it_for_the_next_image() {
    let first = image_dict(2, 2, "DeviceRGB", "/Mask 6 0 R /SMask 7 0 R");
    let stencil = "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ImageMask true /BitsPerComponent 1";
    let first_mask = image_dict(2, 2, "DeviceGray", "");
    // Five bytes are too few for a 2x2 RGB raster, so the second base image does not decode.
    let broken = image_dict(2, 2, "DeviceRGB", "/SMask 9 0 R");
    let broken_mask = image_dict(2, 2, "DeviceGray", "");
    let pdf = painted_pdf(
        b"q 20 0 0 20 0 0 cm /Im0 Do 20 0 0 20 30 0 cm /Im1 Do Q",
        "/Im0 5 0 R /Im1 8 0 R",
        &[
            (&first, &RGB_2X2),
            (stencil, &[0x40, 0x80]),
            (&first_mask, &[255, 128, 64, 0]),
            (&broken, &RGB_2X2[..5]),
            (&broken_mask, &[255, 0, 0, 255]),
        ],
    );
    let mut doc = NativeDocument::open_bytes(&pdf).expect("open synthetic PDF");
    let (images, _) = extract_images_with_data(&mut doc, false, Some(10), None, &Default::default())
        .expect("capped extraction must not error");

    let flags: Vec<bool> = images.iter().map(|image| image.is_mask).collect();
    assert_eq!(flags, [false, true, true]);
    assert_eq!(images.len(), 3, "the applied soft mask is not also listed");
    let first_pixels = image::load_from_memory(&images[0].data).unwrap();
    assert_eq!(first_pixels.color(), image::ColorType::Rgba8);
}

/// The per-page cap counts listed entries, not the `/SMask` handles skipped along the way.
#[test]
fn max_images_per_page_counts_listed_entries_not_skipped_soft_masks() {
    let base = image_dict(2, 2, "DeviceRGB", "/SMask 6 0 R");
    let mask = image_dict(2, 2, "DeviceGray", "");
    let second = image_dict(3, 1, "DeviceGray", "");
    let third = image_dict(4, 1, "DeviceGray", "");
    let pdf = painted_pdf(
        b"q 20 0 0 20 0 0 cm /Im0 Do 20 0 0 20 30 0 cm /Im1 Do 20 0 0 20 60 0 cm /Im2 Do Q",
        "/Im0 5 0 R /Im1 7 0 R /Im2 8 0 R",
        &[
            (&base, &RGB_2X2),
            (&mask, &[255, 128, 64, 0]),
            (&second, &[7, 8, 9]),
            (&third, &[1, 2, 3, 4]),
        ],
    );
    let mut doc = NativeDocument::open_bytes(&pdf).expect("open synthetic PDF");
    let (images, _) = extract_images_with_data(&mut doc, false, Some(2), None, &Default::default())
        .expect("capped extraction must not error");

    assert_eq!(images.len(), 2);
    let sizes: Vec<(Option<u32>, Option<u32>)> = images.iter().map(|image| (image.width, image.height)).collect();
    assert_eq!(sizes, [(Some(2), Some(2)), (Some(3), Some(1))]);
    assert!(images.iter().all(|image| !image.is_mask));
}

/// A skipped full-page stencil-mask entry keeps its `is_mask` flag.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
#[test]
fn skipped_full_page_stencil_entry_carries_is_mask() {
    use super::tests::painted_images_pdf;
    let base = image_dict(2, 2, "DeviceRGB", "/Mask 6 0 R");
    let stencil = "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ImageMask true /BitsPerComponent 1";
    let pdf = painted_images_pdf(&[(&base, &RGB_2X2), (stencil, &[0x40, 0x80])]);
    let mut doc = NativeDocument::open_bytes(&pdf).expect("open synthetic PDF");
    let candidates = std::collections::HashMap::from([(1, (1.0, 1.0))]);

    let (images, _) = extract_images_with_data(&mut doc, false, None, None, &candidates).expect("extract images");

    let formats: Vec<&str> = images.iter().map(|image| image.format.as_ref()).collect();
    assert_eq!(formats, ["skipped", "skipped"]);
    let flags: Vec<bool> = images.iter().map(|image| image.is_mask).collect();
    assert_eq!(flags, [false, true]);
}

/// Alt text indexes the listed entries, so a skipped `/SMask` handle does not consume a slot.
#[test]
fn alt_text_follows_listed_entries_when_a_soft_mask_is_skipped() {
    let base = image_dict(2, 2, "DeviceRGB", "/SMask 6 0 R");
    let mask = image_dict(2, 2, "DeviceGray", "");
    let second = image_dict(2, 2, "DeviceGray", "");
    let pdf = tagged_painted_pdf(
        b"q 20 0 0 20 0 0 cm /Im0 Do 20 0 0 20 30 0 cm /Im1 Do Q",
        "/Im0 5 0 R /Im1 7 0 R",
        &[(&base, &RGB_2X2), (&mask, &[255, 128, 64, 0]), (&second, &[1, 2, 3, 4])],
        &["first", "second"],
    );
    let mut doc = NativeDocument::open_bytes(&pdf).expect("open synthetic PDF");
    let (images, _) = extract_images_with_data(&mut doc, false, None, None, &Default::default())
        .expect("uncapped extraction must not error");

    assert_eq!(images.len(), 2);
    let descriptions: Vec<Option<&str>> = images.iter().map(|image| image.description.as_deref()).collect();
    assert_eq!(descriptions, [Some("first"), Some("second")]);
}
