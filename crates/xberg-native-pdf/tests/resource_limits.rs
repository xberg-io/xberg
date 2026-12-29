//! The limits a document is opened with bound the streams it decodes.

mod common;

use std::collections::HashSet;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use xberg_native_pdf::content::parser::parse_content_stream_with_limit;
use xberg_native_pdf::extractors::images::{ImageData, extract_image_from_xobject};
use xberg_native_pdf::object::ObjectRef;
use xberg_native_pdf::rendering::{RenderOptions, render_page, render_separation};
use xberg_native_pdf::{Error, PdfDocument, ResourceLimits};

const CONTENT_LEN: usize = 4096;

/// One page whose content stream is `CONTENT_LEN` bytes of operators, held as FlateDecode.
fn one_page_flate_pdf(compression: Compression) -> (Vec<u8>, Vec<u8>) {
    let mut content = common::text_run_op("Hello limits", 72.0, 720.0, "F1", 12.0).into_bytes();
    content.resize(CONTENT_LEN, b'\n');
    let mut encoder = ZlibEncoder::new(Vec::new(), compression);
    encoder.write_all(&content).unwrap();
    let encoded = encoder.finish().unwrap();

    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = vec![0usize];
    let bodies: [&[u8]; 3] = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
          /Resources << /Font << /F1 5 0 R >> >> >>",
    ];
    for (index, body) in bodies.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    offsets.push(pdf.len());
    pdf.extend_from_slice(
        format!(
            "4 0 obj\n<< /Length {} /Filter /FlateDecode >>\nstream\n",
            encoded.len()
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(&encoded);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");
    offsets.push(pdf.len());
    pdf.extend_from_slice(
        b"5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>\nendobj\n",
    );
    (common::finalize_pdf(pdf, &offsets), content)
}

#[test]
fn default_limits_decode_the_content_stream() {
    let (pdf, content) = one_page_flate_pdf(Compression::none());
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    let stream = doc.load_object(ObjectRef::new(4, 0)).unwrap();

    assert_eq!(doc.decode_stream(&stream).unwrap(), content);
    assert_eq!(doc.extract_text(0).unwrap().trim(), "Hello limits");
}

#[test]
fn a_lowered_size_limit_is_applied_to_every_decode_of_the_document() {
    let (pdf, _) = one_page_flate_pdf(Compression::none());
    let limits = ResourceLimits::default().with_max_decompressed_size(64);
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();
    let stream = doc.load_object(ObjectRef::new(4, 0)).unwrap();

    let decoded = doc.decode_stream(&stream);
    assert!(
        matches!(
            decoded,
            Err(Error::LimitExceeded {
                limit: "decoded_bytes",
                max: 64,
                ..
            })
        ),
        "{decoded:?}"
    );
    assert_eq!(doc.extract_text(0).unwrap_or_default().trim(), "");
}

#[test]
fn a_lowered_ratio_limit_is_applied_to_a_decode_of_the_document() {
    let (pdf, _) = one_page_flate_pdf(Compression::default());
    let limits = ResourceLimits::default().with_max_decompression_ratio(2);
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();
    let stream = doc.load_object(ObjectRef::new(4, 0)).unwrap();

    let decoded = doc.decode_stream(&stream);
    assert!(
        matches!(
            decoded,
            Err(Error::LimitExceeded {
                limit: "decompression_ratio",
                max: 2,
                ..
            })
        ),
        "{decoded:?}"
    );
}

/// A one-page PDF drawing `content`, with `resources` as the page resource entries and
/// `extra` as objects 5 and up.
fn one_page_pdf(content: &str, resources: &str, extra: &[(u32, String)]) -> Vec<u8> {
    let mut objects = vec![
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << {resources} >> >>"
            ),
        ),
        (4, stream_object("", content)),
    ];
    objects.extend_from_slice(extra);
    common::build_pdf_from_objects(&objects)
}

fn stream_object(entries: &str, data: &str) -> String {
    format!("<< {entries} /Length {} >>\nstream\n{data}\nendstream", data.len())
}

#[test]
fn a_lowered_operator_limit_truncates_a_parsed_stream() {
    let content = b"q 1 0 0 1 0 0 cm Q";

    assert_eq!(parse_content_stream_with_limit(content, 2).unwrap().len(), 2);
    assert_eq!(parse_content_stream_with_limit(content, 0).unwrap().len(), 3);
}

#[test]
fn a_lowered_operator_limit_is_applied_to_a_page_of_the_document() {
    let pdf = one_page_pdf("0 0 10 10 re f 20 20 10 10 re f", "", &[]);
    let limits = ResourceLimits::default().with_max_operators(2);

    let full = PdfDocument::from_bytes(pdf.clone()).unwrap();
    let capped = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();

    assert_eq!(full.extract_paths(0).unwrap().len(), 2);
    assert_eq!(capped.extract_paths(0).unwrap().len(), 1);
}

#[test]
fn a_lowered_form_depth_leaves_out_the_text_of_an_inner_form() {
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 612 792]";
    let outer = format!("{}/X2 Do", common::text_run_op("outer", 72.0, 720.0, "F1", 12.0));
    let inner = common::text_run_op("inner", 72.0, 600.0, "F1", 12.0);
    let pdf = one_page_pdf(
        "/X1 Do",
        "/XObject << /X1 5 0 R >>",
        &[
            (
                5,
                stream_object(
                    &format!("{form} /Resources << /Font << /F1 7 0 R >> /XObject << /X2 6 0 R >> >>"),
                    &outer,
                ),
            ),
            (
                6,
                stream_object(&format!("{form} /Resources << /Font << /F1 7 0 R >> >>"), &inner),
            ),
            (7, font.to_string()),
        ],
    );
    let limits = ResourceLimits::default().with_max_form_depth(1);

    let full = PdfDocument::from_bytes(pdf.clone()).unwrap();
    let capped = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();

    let words = |text: String| text.split_whitespace().map(str::to_string).collect::<Vec<_>>();
    assert_eq!(words(full.extract_text(0).unwrap()), ["outer", "inner"]);
    assert_eq!(words(capped.extract_text(0).unwrap()), ["outer"]);
}

#[test]
fn a_lowered_image_limit_refuses_a_larger_raster() {
    let image = stream_object(
        "/Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceGray /BitsPerComponent 8",
        &"a".repeat(64),
    );
    let pdf = one_page_pdf("q 8 0 0 8 0 0 cm /Im0 Do Q", "/XObject << /Im0 5 0 R >>", &[(5, image)]);
    let limits = ResourceLimits::default().with_max_image_bytes(16);
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();
    let reference = ObjectRef::new(5, 0);
    let xobject = doc.load_object(reference).unwrap();

    let decoded = extract_image_from_xobject(Some(&doc), &xobject, Some(reference), None);

    assert!(
        matches!(
            decoded,
            Err(Error::LimitExceeded {
                limit: "image_bytes",
                value: 64,
                max: 16,
                filter: None,
            })
        ),
        "{:?}",
        decoded.err()
    );
}

#[test]
fn lowered_canvas_limits_refuse_a_page_render() {
    let pdf = one_page_pdf("", "", &[]);
    for (limits, name, value, max) in [
        (
            ResourceLimits::default().with_max_canvas_pixels(100),
            "canvas_pixels",
            612 * 792,
            100,
        ),
        (
            ResourceLimits::default().with_max_canvas_edge(100),
            "canvas_edge",
            792,
            100,
        ),
    ] {
        let doc = PdfDocument::from_bytes_with_limits(pdf.clone(), limits).unwrap();

        let error = render_page(&doc, 0, &RenderOptions::with_dpi(72).as_raw()).err();

        assert!(
            matches!(
                error,
                Some(Error::LimitExceeded { limit, value: seen, max: bound, filter: None })
                    if limit == name && seen == value && bound == max
            ),
            "{name}: {error:?}"
        );
    }
}

#[test]
fn a_lowered_canvas_limit_refuses_a_separation_plate() {
    let limits = ResourceLimits::default().with_max_canvas_pixels(100);
    let doc = PdfDocument::from_bytes_with_limits(one_page_pdf("", "", &[]), limits).unwrap();

    let error = render_separation(&doc, 0, "Black", 72).err();

    assert!(
        matches!(
            error,
            Some(Error::LimitExceeded {
                limit: "canvas_pixels",
                value: 484_704,
                max: 100,
                filter: None,
            })
        ),
        "{error:?}"
    );
}

/// An 8x8 image of one bit a sample in `color_space`, as object 5.
fn one_bit_image_pdf(color_space: &str) -> Vec<u8> {
    let image = stream_object(
        &format!("/Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace {color_space} /BitsPerComponent 1"),
        &"U".repeat(8),
    );
    one_page_pdf("q 8 0 0 8 0 0 cm /Im0 Do Q", "/XObject << /Im0 5 0 R >>", &[(5, image)])
}

#[test]
fn a_lowered_image_limit_keeps_a_one_bit_image_packed() {
    for (max_image_bytes, bits, len) in [(64, 8, 64), (16, 1, 8)] {
        let limits = ResourceLimits::default().with_max_image_bytes(max_image_bytes);
        let doc = PdfDocument::from_bytes_with_limits(one_bit_image_pdf("/DeviceGray"), limits).unwrap();
        let reference = ObjectRef::new(5, 0);
        let xobject = doc.load_object(reference).unwrap();

        let image = extract_image_from_xobject(Some(&doc), &xobject, Some(reference), None).unwrap();

        assert_eq!(image.bits_per_component(), bits, "{max_image_bytes}");
        assert!(
            matches!(image.data(), ImageData::Raw { pixels, .. } if pixels.len() == len),
            "{max_image_bytes}"
        );
    }
}

#[test]
fn a_lowered_image_limit_refuses_the_rgb_expansion_of_an_indexed_image() {
    let pdf = one_bit_image_pdf("[/Indexed /DeviceRGB 1 <000000FFFFFF>]");
    let limits = ResourceLimits::default().with_max_image_bytes(16);
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();
    let reference = ObjectRef::new(5, 0);
    let xobject = doc.load_object(reference).unwrap();

    let decoded = extract_image_from_xobject(Some(&doc), &xobject, Some(reference), None);

    assert!(
        matches!(
            decoded,
            Err(Error::LimitExceeded {
                limit: "image_bytes",
                value: 192,
                max: 16,
                filter: None,
            })
        ),
        "{:?}",
        decoded.err()
    );
}

/// A page painting a form that paints a second form holding an image and a `Deep` spot colour.
fn image_and_ink_in_a_nested_form_pdf() -> Vec<u8> {
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 612 792]";
    let ink = "/ColorSpace << /CS0 [/Separation /Deep /DeviceGray << /FunctionType 2 /Domain [0 1] /N 1 >>] >>";
    let image = stream_object(
        "/Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceGray /BitsPerComponent 8",
        &"a".repeat(64),
    );
    one_page_pdf(
        "/X1 Do",
        "/XObject << /X1 5 0 R >>",
        &[
            (
                5,
                stream_object(&format!("{form} /Resources << /XObject << /X2 6 0 R >> >>"), "/X2 Do"),
            ),
            (
                6,
                stream_object(
                    &format!("{form} /Resources << {ink} /XObject << /Im0 7 0 R >> >>"),
                    "q 8 0 0 8 0 0 cm /Im0 Do Q",
                ),
            ),
            (7, image),
        ],
    )
}

#[test]
fn a_lowered_form_depth_leaves_out_the_images_and_inks_of_an_inner_form() {
    let pdf = image_and_ink_in_a_nested_form_pdf();
    let limits = ResourceLimits::default().with_max_form_depth(1);

    let full = PdfDocument::from_bytes(pdf.clone()).unwrap();
    let capped = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();

    assert_eq!(full.extract_images(0).unwrap().len(), 1);
    assert_eq!(capped.extract_images(0).unwrap().len(), 0);
    assert_eq!(full.page_image_handles(0).unwrap().len(), 1);
    assert_eq!(capped.page_image_handles(0).unwrap().len(), 0);
    assert_eq!(full.get_page_inks_deep(0).unwrap(), ["Deep"]);
    assert_eq!(capped.get_page_inks_deep(0).unwrap(), Vec::<String>::new());
}

/// Each form of the chain paints the next one 16 times, so the walk runs out of operators long
/// before it runs out of forms.
#[test]
fn a_page_walk_past_its_operator_budget_gives_no_verdict() {
    const LEVELS: u32 = 6;
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 612 792]";
    let image = stream_object(
        "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
        "a",
    );
    for (repeats, expected) in [(1, true), (16, false)] {
        let mut objects = vec![(5, image.clone())];
        let mut names = "/Im0 5 0 R".to_string();
        for level in 0..=LEVELS {
            let body = if level == LEVELS {
                "BT (x) Tj ET".to_string()
            } else {
                format!("/F{} Do ", level + 1).repeat(repeats)
            };
            objects.push((6 + level, stream_object(form, &body)));
            names.push_str(&format!(" /F{level} {} 0 R", 6 + level));
        }
        let pdf = one_page_pdf(
            "q 612 0 0 792 0 0 cm /Im0 Do Q /F0 Do",
            &format!("/XObject << {names} >>"),
            &objects,
        );
        let doc = PdfDocument::from_bytes(pdf).unwrap();

        assert_eq!(doc.glyphs_over_covering_image(0, 0.9).is_some(), expected, "{repeats}");
    }
}

#[test]
fn an_interrupt_that_asks_to_stop_cancels_extraction_and_rendering() {
    let (pdf, _) = one_page_flate_pdf(Compression::none());
    let limits = ResourceLimits::default().with_interrupt(|| true);
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();

    let extracted = doc.extract_text(0);
    assert!(matches!(extracted, Err(Error::Cancelled)), "{extracted:?}");
    let rendered = render_page(&doc, 0, &RenderOptions::with_dpi(72));
    assert!(matches!(rendered, Err(Error::Cancelled)), "{:?}", rendered.map(|_| ()));
}

#[test]
fn an_interrupt_is_not_taken_for_an_empty_page_by_the_whole_document_calls() {
    let (pdf, _) = one_page_flate_pdf(Compression::none());
    let limits = ResourceLimits::default().with_interrupt(|| true);
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();

    let classified = doc.classify_document();
    assert!(matches!(classified, Err(Error::Cancelled)), "{classified:?}");
    let text = doc.extract_all_text();
    assert!(matches!(text, Err(Error::Cancelled)), "{text:?}");
}

#[test]
fn an_interrupt_raised_after_the_page_was_read_still_cancels_the_call() {
    let (pdf, _) = one_page_flate_pdf(Compression::none());
    let asked = AtomicUsize::new(0);
    let limits = ResourceLimits::default().with_interrupt(move || asked.fetch_add(1, Ordering::Relaxed) > 0);
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();

    let extracted = doc.extract_text(0);
    assert!(matches!(extracted, Err(Error::Cancelled)), "{extracted:?}");
}

#[test]
fn an_interrupt_that_never_asks_to_stop_changes_nothing() {
    let (pdf, _) = one_page_flate_pdf(Compression::none());
    let limits = ResourceLimits::default().with_interrupt(|| false);
    let doc = PdfDocument::from_bytes_with_limits(pdf.clone(), limits).unwrap();
    let unlimited = PdfDocument::from_bytes(pdf).unwrap();

    assert_eq!(doc.extract_text(0).unwrap(), unlimited.extract_text(0).unwrap());
    assert!(render_page(&doc, 0, &RenderOptions::with_dpi(72)).is_ok());
}

/// An interrupt that says `false` to the first `grants` questions and `true` from then on, with
/// the number of questions asked.
fn counting_interrupt(grants: usize) -> (ResourceLimits, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&asked);
    let limits = ResourceLimits::default().with_interrupt(move || seen.fetch_add(1, Ordering::Relaxed) >= grants);
    (limits, asked)
}

/// The interrupt is asked before the first operator and again at operator 4,096. Without the
/// question inside the loop the only other one is at the end of the call, which is still granted.
#[test]
fn an_interrupt_stops_a_path_read_inside_the_page() {
    let pdf = one_page_pdf(&"0 0 1 1 re f ".repeat(3000), "", &[]);
    let (limits, asked) = counting_interrupt(1);
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();

    let paths = doc.extract_paths(0);

    assert!(matches!(paths, Err(Error::Cancelled)), "{:?}", paths.map(|p| p.len()));
    assert_eq!(asked.load(Ordering::Relaxed), 2);
}

/// The questions are: before the canvas, two while parsing, then before operator 0 and operator
/// 4,096 of the paint loop.
#[test]
fn an_interrupt_stops_a_render_inside_the_paint_loop() {
    let pdf = one_page_pdf(&"q Q ".repeat(3000), "", &[]);
    let (limits, asked) = counting_interrupt(4);
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();

    let rendered = render_page(&doc, 0, &RenderOptions::with_dpi(72));

    assert!(matches!(rendered, Err(Error::Cancelled)), "{:?}", rendered.map(|_| ()));
    assert_eq!(asked.load(Ordering::Relaxed), 5);
}

#[test]
fn an_interrupt_stops_a_separation_plate_inside_the_paint_loop() {
    let pdf = one_page_pdf(&"q Q ".repeat(3000), "", &[]);
    let (limits, asked) = counting_interrupt(3);
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();

    let plate = render_separation(&doc, 0, "Black", 72);

    assert!(matches!(plate, Err(Error::Cancelled)), "{:?}", plate.map(|_| ()));
    assert_eq!(asked.load(Ordering::Relaxed), 4);
}

const HELVETICA: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";

#[test]
fn an_interrupt_stops_a_text_read_inside_the_page() {
    let content = format!("BT /F1 12 Tf {}ET", "0 Tc ".repeat(5000));
    let pdf = one_page_pdf(&content, "/Font << /F1 5 0 R >>", &[(5, HELVETICA.to_string())]);
    let (limits, asked) = counting_interrupt(1);
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();

    let chars = doc.extract_chars(0);

    assert!(matches!(chars, Err(Error::Cancelled)), "{:?}", chars.map(|c| c.len()));
    assert_eq!(asked.load(Ordering::Relaxed), 2);
}

/// A layer filter makes the extractor parse the whole stream before it runs any operator.
#[test]
fn an_interrupt_stops_the_parse_of_a_filtered_text_read() {
    let content = format!("BT /F1 12 Tf {}ET", "0 Tc ".repeat(5000));
    let pdf = one_page_pdf(&content, "/Font << /F1 5 0 R >>", &[(5, HELVETICA.to_string())]);
    let (limits, asked) = counting_interrupt(2);
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();

    let chars = doc.extract_chars_filtered(0, HashSet::from(["hidden".to_string()]), HashSet::new());

    assert!(matches!(chars, Err(Error::Cancelled)), "{:?}", chars.map(|c| c.len()));
    assert_eq!(asked.load(Ordering::Relaxed), 3);
}

#[test]
fn an_interrupt_stops_the_placed_pdf_pre_scan() {
    let content = format!("/PlacedPDF BMC BT /F1 12 Tf {}ET EMC", "0 Tc ".repeat(5000));
    let pdf = one_page_pdf(&content, "/Font << /F1 5 0 R >>", &[(5, HELVETICA.to_string())]);
    let (limits, asked) = counting_interrupt(1);
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();

    let chars = doc.extract_chars(0);

    assert!(matches!(chars, Err(Error::Cancelled)), "{:?}", chars.map(|c| c.len()));
    // One question from the tag scan, two from the pre-scan, then the one that opens the read itself. ~keep
    assert_eq!(asked.load(Ordering::Relaxed), 4);
}

#[test]
fn an_interrupt_cancels_an_image_or_table_read() {
    let pdf = image_and_ink_in_a_nested_form_pdf();
    let limits = ResourceLimits::default().with_interrupt(|| true);
    let doc = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();

    let images = doc.extract_images(0);
    assert!(matches!(images, Err(Error::Cancelled)), "{:?}", images.map(|i| i.len()));
    let handles = doc.page_image_handles(0);
    assert!(
        matches!(handles, Err(Error::Cancelled)),
        "{:?}",
        handles.map(|h| h.len())
    );
    let tables = doc.extract_tables(0);
    assert!(matches!(tables, Err(Error::Cancelled)), "{:?}", tables.map(|t| t.len()));
    let class = doc.classify_page(0);
    assert!(matches!(class, Err(Error::Cancelled)), "{:?}", class.map(|c| c.page));
}

/// The first question is granted, so the page stream is read and the cancellation reaches the
/// read through a form, whose failure the walk skips.
#[test]
fn an_interrupt_raised_inside_a_form_is_not_taken_for_a_page_without_images_or_inks() {
    let cancelled = || {
        let (limits, _) = counting_interrupt(1);
        PdfDocument::from_bytes_with_limits(image_and_ink_in_a_nested_form_pdf(), limits).unwrap()
    };

    let images = cancelled().extract_images(0);
    assert!(matches!(images, Err(Error::Cancelled)), "{:?}", images.map(|i| i.len()));
    let doc = cancelled();
    let handles = doc.page_image_handles(0);
    assert!(
        matches!(handles, Err(Error::Cancelled)),
        "{:?}",
        handles.map(|h| h.len())
    );
    let inks = cancelled().get_page_inks_deep(0);
    assert!(matches!(inks, Err(Error::Cancelled)), "{inks:?}");
}

#[test]
fn a_lowered_size_limit_is_applied_to_a_ccitt_image() {
    // Eight all-white rows of 64 pixels, 64 bytes packed.
    let image = stream_object(
        "/Type /XObject /Subtype /Image /Width 64 /Height 8 /ColorSpace /DeviceGray /BitsPerComponent 1 \
         /Filter [/ASCIIHexDecode /CCITTFaxDecode] /DecodeParms [null << /K -1 /Columns 64 /Rows 8 >>]",
        "FF001001>",
    );
    let pdf = one_page_pdf(
        "q 64 0 0 8 0 0 cm /Im0 Do Q",
        "/XObject << /Im0 5 0 R >>",
        &[(5, image)],
    );
    let reference = ObjectRef::new(5, 0);
    let decode = |max_bytes| {
        let limits = ResourceLimits::default().with_max_decompressed_size(max_bytes);
        let doc = PdfDocument::from_bytes_with_limits(pdf.clone(), limits).unwrap();
        let xobject = doc.load_object(reference).unwrap();
        extract_image_from_xobject(Some(&doc), &xobject, Some(reference), None)
    };

    assert!(matches!(
        decode(32),
        Err(Error::LimitExceeded {
            limit: "decoded_bytes",
            value: 64,
            max: 32,
            filter: Some("CCITTFaxDecode"),
        })
    ));
    let image = decode(64).unwrap();
    assert!(matches!(image.data(), ImageData::Raw { pixels, .. } if *pixels == vec![255u8; 512]));
}

/// The catalog and the page tree packed into an object stream of 4096 decoded bytes, found through
/// a cross-reference stream.
fn catalog_in_an_object_stream_pdf() -> Vec<u8> {
    let catalog = "<< /Type /Catalog /Pages 2 0 R >>\n";
    let pages = "<< /Type /Pages /Kids [3 0 R] /Count 1 >>\n";
    let header = format!("1 0 2 {} ", catalog.len());
    let mut decoded = format!("{header}{catalog}{pages}").into_bytes();
    decoded.resize(4096, b' ');
    let mut data: String = decoded.iter().map(|byte| format!("{byte:02x}")).collect();
    data.push('>');
    let object_stream = stream_object(
        &format!("/Type /ObjStm /N 2 /First {} /Filter /ASCIIHexDecode", header.len()),
        &data,
    );

    let mut pdf = b"%PDF-1.7\n".to_vec();
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>".to_string();
    let mut offsets = Vec::new();
    for (id, body) in [(3, page), (4, object_stream)] {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    let xref = pdf.len();
    let entries: [(u8, usize, u16); 6] = [
        (0, 0, u16::MAX),
        (2, 4, 0),
        (2, 4, 1),
        (1, offsets[0], 0),
        (1, offsets[1], 0),
        (1, xref, 0),
    ];
    let mut rows = Vec::new();
    for (kind, field, index) in entries {
        rows.push(kind);
        rows.extend_from_slice(&(field as u32).to_be_bytes());
        rows.extend_from_slice(&index.to_be_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "5 0 obj\n<< /Type /XRef /Size 6 /W [1 4 2] /Root 1 0 R /Length {} >>\nstream\n",
            rows.len()
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(&rows);
    pdf.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

#[test]
fn a_lowered_size_limit_is_applied_to_an_object_stream_of_the_document() {
    let pdf = catalog_in_an_object_stream_pdf();
    let limits = ResourceLimits::default().with_max_decompressed_size(1024);

    let full = PdfDocument::from_bytes(pdf.clone()).unwrap();
    let capped = PdfDocument::from_bytes_with_limits(pdf, limits).unwrap();

    assert_eq!(full.page_count().unwrap(), 1);
    // The decoder stops at the first byte past the limit and reports that count.
    assert!(matches!(
        capped.catalog(),
        Err(Error::LimitExceeded {
            limit: "decoded_bytes",
            value: 1025,
            max: 1024,
            filter: Some("ASCIIHexDecode"),
        })
    ));
}
