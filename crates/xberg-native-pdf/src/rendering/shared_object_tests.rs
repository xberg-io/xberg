//! Reading a page does not deep-copy the cached dictionaries it shares with other pages (#3840,
//! #3844). Pages that point at one large `/Resources` dictionary would otherwise copy it once or
//! more per page.

use std::collections::HashSet;

use super::PageRenderer;
use crate::document::{PdfDocument, ReadingOrder};
use crate::object::ObjectRef;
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
             /Resources 4 0 R",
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
    build(&objects)
}

fn build(objects: &[String]) -> PdfDocument {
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

/// Object numbers of the cached objects `read` copies. Reading the catalog, a page or a page's
/// resources by value copies too but leaves no number, so any of those fails here. The structure
/// tree and the output intent read the catalog by value once per document, so they are read first.
fn copied_by(doc: &PdfDocument, operation: &str, read: impl FnOnce()) -> Vec<u32> {
    doc.struct_tree_trustworthy();
    doc.output_intent_cmyk_profile();
    doc.take_cached_object_clone_ids();
    let before = doc.cached_object_clone_count();
    read();
    let copied = doc.cached_object_clone_count() - before;
    let mut ids = doc.take_cached_object_clone_ids();
    assert_eq!(
        copied,
        ids.len(),
        "{operation}: a catalog, page or /Resources was read by value"
    );
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Loads the objects `1..=count`. A first load is not a copy, so a cold cache would hide the copy
/// made of an object nothing read before.
fn cache_objects(doc: &PdfDocument, count: u32) {
    for number in 1..=count {
        doc.load_object_shared(ObjectRef::new(number, 0)).expect("object");
    }
}

#[test]
fn reading_pages_that_share_resources_copies_no_shared_dictionary() {
    let doc = two_pages_sharing_resources();
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    let pages = 0..2;
    let mut copies = Vec::new();
    let mut count = |operation: &'static str, read: &mut dyn FnMut()| {
        copies.push((operation, copied_by(&doc, operation, read)));
    };

    count("render", &mut || {
        for page in pages.clone() {
            renderer.render_page(&doc, page).expect("render");
        }
    });
    count("budgeted png", &mut || {
        for page in pages.clone() {
            crate::rendering::render_png_page_with_budget(&doc, page, 72, 64 << 20).expect("png");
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
            assert_eq!(doc.get_page_inks(page).expect("inks"), ["Spot"]);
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
    // annotation (20) and its appearance stream (22). The list is a ratchet: a change that removes a
    // copy shortens it, and nothing should lengthen it.
    let single_entries = vec![
        ("render", vec![15, 17, 19, 20, 22]),
        ("budgeted png", vec![15, 17, 19, 20, 22]),
        ("image handles", vec![15]),
        ("annotations", vec![20]),
        ("separations", vec![15]),
        ("inks", vec![15]),
    ];
    assert_eq!(copies, single_entries);
}

/// The first text read of a document hashes each font it loads to share it between documents.
/// The test above renders first, which caches the font and never reaches that hash.
#[test]
fn hashing_a_font_on_the_first_text_read_copies_no_font() {
    let doc = two_pages_sharing_resources();

    let copied = copied_by(&doc, "spans", || {
        assert!(!doc.extract_spans(0).expect("spans").is_empty());
    });

    assert_eq!(copied, Vec::<u32>::new());
}

/// Leaving out an ink looks up the colour space each `cs` names. The colour space (15) and
/// the font (11) are still copied, the dictionaries that hold them (14 and 6) are not.
#[test]
fn leaving_out_an_ink_copies_no_color_space_dictionary() {
    let doc = two_pages_sharing_resources();
    cache_objects(&doc, 25);

    let copied = copied_by(&doc, "spans without an ink", || {
        let inks = HashSet::from(["Spot".to_string()]);
        let spans = doc
            .extract_spans_filtered_with_reading_order(0, ReadingOrder::TopToBottom, HashSet::new(), inks)
            .expect("spans");
        assert!(!spans.is_empty());
    });

    assert_eq!(copied, [11, 15]);
}

/// A page without fonts is searched for forms that could hold text.
#[test]
fn searching_a_page_for_forms_with_text_copies_no_xobject_dictionary() {
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources 4 0 R /Contents 5 0 R >>".to_string(),
        "<< /XObject 6 0 R >>".to_string(),
        stream("", "/Im Do"),
        "<< /Im 7 0 R >>".to_string(),
        stream(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
            "a",
        ),
    ]);
    cache_objects(&doc, 7);

    let copied = copied_by(&doc, "spans", || {
        assert!(doc.extract_spans(0).expect("spans").is_empty());
    });

    assert_eq!(copied, Vec::<u32>::new());
}

/// A shading pattern painted through glyphs (page 0) and through an image mask (page 1). The
/// pattern (8) is still copied, the `/Pattern` dictionary (7) that holds it is not.
#[test]
fn painting_a_shading_pattern_copies_no_pattern_dictionary() {
    let page = |contents: u32| {
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources 5 0 R /Contents {contents} 0 R >>")
    };
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string(),
        page(10),
        page(11),
        "<< /Font << /F1 6 0 R >> /Pattern 7 0 R /XObject << /Mask 9 0 R >> >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /P0 8 0 R >>".to_string(),
        "<< /Type /Pattern /PatternType 2 /Shading << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] \
         /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [1 0 0] /N 1 >> /Extend [true true] >> >>"
            .to_string(),
        stream(
            "/Type /XObject /Subtype /Image /ImageMask true /Width 8 /Height 1 /BitsPerComponent 1 /Decode [1 0]",
            "\x7f",
        ),
        stream("", "/Pattern cs /P0 scn BT /F1 60 Tf 10 30 Td (H) Tj ET"),
        stream("", "/Pattern cs /P0 scn q 80 0 0 80 10 10 cm /Mask Do Q"),
    ]);
    cache_objects(&doc, 11);

    for (page, operation) in [(0, "glyphs"), (1, "image mask")] {
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        let copied = copied_by(&doc, operation, || {
            let image = renderer.render_page(&doc, page).expect("render");
            assert!(
                image.data.as_chunks::<4>().0.contains(&[255, 0, 0, 255]),
                "{operation}: the red pattern must be painted"
            );
        });
        assert!(!copied.contains(&6), "{operation}: the font was copied: {copied:?}");
        assert!(!copied.contains(&7), "{operation}: {copied:?}");
        assert!(
            copied.contains(&8),
            "{operation}: the pattern must be looked up: {copied:?}"
        );
    }
}
