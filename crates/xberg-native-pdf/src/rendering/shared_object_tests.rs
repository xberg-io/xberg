//! Reading a page does not deep-copy the cached dictionaries it shares with other pages (#3840,
//! #3844). Pages that point at one large `/Resources` dictionary would otherwise copy it once or
//! more per page.

use super::PageRenderer;
use crate::document::PdfDocument;
use crate::rendering::RenderOptions;

fn stream(dict: &str, data: &str) -> String {
    format!("<< {dict} /Length {} >>\nstream\n{data}\nendstream", data.len())
}

/// Two pages that share the indirect `/Resources` object 4, whose every sub-dictionary is indirect
/// too, and one `/Annots` array. Each page shows text, paints a form and an image, and uses the
/// graphics state, colour space, shading, pattern and marked-content property resources.
fn two_pages_sharing_resources() -> PdfDocument {
    let page =
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources 4 0 R /Contents 5 0 R /Annots 21 0 R >>";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 10 0 R] /Count 2 >>".to_string(),
        page.to_string(),
        "<< /Font 6 0 R /XObject 7 0 R /ExtGState 12 0 R /ColorSpace 14 0 R /Shading 16 0 R /Pattern 18 0 R \
         /Properties 24 0 R >>"
            .to_string(),
        stream(
            "",
            "/GS gs BT /F1 12 Tf 10 50 Td (Hello) Tj ET /Fm Do /Im Do /CS0 cs 0.5 scn 20 20 5 5 re f \
             /Sh sh /Pattern cs /P0 scn 30 30 5 5 re f /Span /MC0 BDC EMC",
        ),
        "<< /F1 11 0 R >>".to_string(),
        "<< /Fm 8 0 R /Im 9 0 R >>".to_string(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources 4 0 R",
            "0 0 5 5 re f",
        ),
        stream(
            "/Type /XObject /Subtype /Image /Width 16 /Height 16 /ColorSpace /DeviceGray /BitsPerComponent 8",
            &"a".repeat(256),
        ),
        page.to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /GS 13 0 R >>".to_string(),
        "<< /Type /ExtGState /CA 1 /ca 1 >>".to_string(),
        "<< /CS0 15 0 R >>".to_string(),
        "[/Separation /Spot /DeviceGray << /FunctionType 2 /Domain [0 1] /N 1 >>]".to_string(),
        "<< /Sh 17 0 R >>".to_string(),
        "<< /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 10 10] \
         /Function << /FunctionType 2 /Domain [0 1] /N 1 >> >>"
            .to_string(),
        "<< /P0 19 0 R >>".to_string(),
        stream(
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 4 4] /XStep 4 /YStep 4 \
             /Resources << >>",
            "0 0 2 2 re f",
        ),
        "<< /Type /Annot /Subtype /Square /Rect [1 1 9 9] /AP << /N 22 0 R >> >>".to_string(),
        "[20 0 R]".to_string(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 8 8] /Resources 4 0 R",
            "0 0 8 8 re f",
        ),
        "<< /Unused true >>".to_string(),
        "<< /MC0 25 0 R >>".to_string(),
        "<< /MCID 0 >>".to_string(),
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for offset in &offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    let size = offsets.len() + 1;
    bytes.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    PdfDocument::from_bytes(bytes).expect("valid synthetic PDF")
}

/// The catalog, page tree, pages, `/Resources` and its sub-dictionaries, and the `/Annots` array.
const CONTAINERS: [u32; 13] = [1, 2, 3, 4, 6, 7, 10, 12, 14, 16, 18, 21, 24];

#[test]
fn reading_pages_that_share_resources_copies_no_shared_dictionary() {
    let doc = two_pages_sharing_resources();
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    let pages = 0..2;
    let mut copies = Vec::new();
    let mut count = |operation: &'static str, read: &mut dyn FnMut()| {
        doc.take_cached_object_clone_ids();
        read();
        let mut ids = doc.take_cached_object_clone_ids();
        ids.sort_unstable();
        ids.dedup();
        copies.push((operation, ids));
    };

    count("render", &mut || {
        for page in pages.clone() {
            renderer.render_page(&doc, page).expect("render");
        }
    });
    count("spans", &mut || {
        for page in pages.clone() {
            assert!(!doc.extract_spans(page).expect("spans").is_empty());
        }
    });
    count("text", &mut || {
        for page in pages.clone() {
            assert!(doc.extract_text(page).expect("text").contains("Hello"));
        }
    });
    count("chars", &mut || {
        for page in pages.clone() {
            assert_eq!(doc.extract_chars(page).expect("chars").len(), 5);
        }
    });
    count("images", &mut || {
        for page in pages.clone() {
            assert_eq!(doc.extract_images(page).expect("images").len(), 1);
        }
    });
    count("image handles", &mut || {
        for page in pages.clone() {
            assert_eq!(doc.page_image_handles(page).expect("handles").len(), 1);
        }
    });
    count("paths", &mut || {
        for page in pages.clone() {
            assert_eq!(doc.extract_paths(page).expect("paths").len(), 3);
        }
    });
    count("annotations", &mut || {
        for page in pages.clone() {
            assert_eq!(doc.get_annotations(page).expect("annotations").len(), 1);
        }
    });
    count("separations", &mut || {
        for page in pages.clone() {
            crate::rendering::render_separations(&doc, page, 72).expect("separations");
        }
    });
    count("inks", &mut || {
        for page in pages.clone() {
            doc.get_page_inks_deep(page).expect("inks");
        }
    });
    count("font faces", &mut || {
        let faces = doc.page_font_face_lookups().expect("faces");
        assert_eq!(faces[1].get("F1").map(String::as_str), Some("Helvetica"));
    });
    count("embedded fonts", &mut || {
        assert!(doc.extract_embedded_fonts().expect("fonts").is_empty());
        assert!(
            doc.extract_embedded_fonts_with_unicode_maps_and_widths()
                .expect("fonts with maps")
                .is_empty()
        );
    });

    let containers: Vec<_> = copies
        .iter()
        .flat_map(|(operation, ids)| {
            ids.iter()
                .filter(|id| CONTAINERS.contains(id))
                .map(move |id| (*operation, *id))
        })
        .collect();
    assert!(
        containers.is_empty(),
        "shared dictionaries were deep-copied: {containers:?}"
    );
    copies.retain(|(_, ids)| !ids.is_empty());
    // Single entries that are still copied: the colour space (15), shading (17), tiling pattern (19),
    // annotation (20) and its appearance stream (22).
    let single_entries = vec![
        ("render", vec![15, 17, 19, 20, 22]),
        ("image handles", vec![15]),
        ("annotations", vec![20]),
        ("separations", vec![15]),
        ("inks", vec![15]),
    ];
    assert_eq!(copies, single_entries);
}
