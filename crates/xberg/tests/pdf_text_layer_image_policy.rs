//! Per-page PDF embedded-image policy for pages with a usable native text layer (GH#4751).

#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, ImageExtractionConfig, OutputFormat, TextLayerImagePolicy};
use xberg::types::ExtractedDocument;

const IMAGE_WIDTH: u32 = 80;
const IMAGE_HEIGHT: u32 = 40;

/// A mixed two-page PDF:
/// - page 1 carries real native text and a small embedded RGB image;
/// - page 2 is image-only (a full-page raster with no text layer).
fn build_mixed_text_and_image_only_pdf() -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let mut push_object = |pdf: &mut Vec<u8>, body: &[u8]| {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", offsets.len()).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    };

    push_object(&mut pdf, b"<< /Type /Catalog /Pages 2 0 R >>");
    push_object(&mut pdf, b"<< /Type /Pages /Kids [3 0 R 7 0 R] /Count 2 >>");

    let page_one_content =
        b"q 50 0 0 25 100 100 cm /Im0 Do Q\nBT /F1 12 Tf 10 180 Td (Native text page content) Tj ET\n";
    let page_one = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
         /Resources << /Font << /F1 6 0 R >> /XObject << /Im0 5 0 R >> >> /Contents 4 0 R >>"
    );
    push_object(&mut pdf, page_one.as_bytes());
    let page_one_stream = format!("<< /Length {} >>\nstream\n", page_one_content.len());
    let mut stream = page_one_stream.into_bytes();
    stream.extend_from_slice(page_one_content);
    stream.extend_from_slice(b"\nendstream");
    push_object(&mut pdf, &stream);
    push_image_object(&mut pdf, &mut push_object, 0);
    push_object(
        &mut pdf,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    );

    let page_two_content = b"q 200 0 0 200 0 0 cm /Im0 Do Q\n";
    let page_two = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
                     /Resources << /XObject << /Im0 9 0 R >> >> /Contents 8 0 R >>";
    push_object(&mut pdf, page_two.as_bytes());
    let page_two_stream = format!("<< /Length {} >>\nstream\n", page_two_content.len());
    let mut stream = page_two_stream.into_bytes();
    stream.extend_from_slice(page_two_content);
    stream.extend_from_slice(b"\nendstream");
    push_object(&mut pdf, &stream);
    push_image_object(&mut pdf, &mut push_object, 1);

    let xref_offset = pdf.len();
    let total_objects = offsets.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {total_objects}\n").as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for offset in &offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size {total_objects} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes(),
    );
    pdf
}

fn push_image_object<F>(pdf: &mut Vec<u8>, push_object: &mut F, seed: u8)
where
    F: FnMut(&mut Vec<u8>, &[u8]),
{
    let pixels = (0..IMAGE_WIDTH * IMAGE_HEIGHT * 3)
        .map(|index| ((index as u8).wrapping_mul(13).wrapping_add(seed * 71)) % 251)
        .collect::<Vec<u8>>();
    let header = format!(
        "<< /Type /XObject /Subtype /Image /Width {IMAGE_WIDTH} /Height {IMAGE_HEIGHT} \
         /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
        pixels.len()
    );
    let mut body = header.into_bytes();
    body.extend_from_slice(&pixels);
    body.extend_from_slice(b"\nendstream");
    push_object(pdf, &body);
}

fn extract(pdf: &[u8], images: ImageExtractionConfig) -> ExtractedDocument {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        images: Some(images),
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config).expect("mixed PDF extraction must succeed")
}

fn image_on_page(document: &ExtractedDocument, page: u32) -> Vec<&xberg::types::ExtractedImage> {
    document
        .images
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|image| image.page_number == Some(page))
        .collect()
}

#[test]
fn default_policy_extracts_both_text_page_and_image_only_page_at_full_size() {
    let pdf = build_mixed_text_and_image_only_pdf();
    let document = extract(
        &pdf,
        ImageExtractionConfig {
            extract_images: true,
            ..Default::default()
        },
    );

    let page_one = image_on_page(&document, 1);
    let page_two = image_on_page(&document, 2);
    assert_eq!(page_one.len(), 1, "text page must keep its embedded image by default");
    assert_eq!(page_two.len(), 1, "image-only page must keep its image");
    assert_eq!(
        (page_one[0].width, page_one[0].height),
        (Some(IMAGE_WIDTH), Some(IMAGE_HEIGHT))
    );
    assert_eq!(
        (page_two[0].width, page_two[0].height),
        (Some(IMAGE_WIDTH), Some(IMAGE_HEIGHT))
    );
    assert!(!page_one[0].data.is_empty());
    assert!(!page_two[0].data.is_empty());
}

#[test]
fn skip_policy_skips_text_page_images_but_preserves_image_only_page_images() {
    let pdf = build_mixed_text_and_image_only_pdf();
    let document = extract(
        &pdf,
        ImageExtractionConfig {
            extract_images: true,
            text_layer_image_policy: TextLayerImagePolicy::Skip,
            ..Default::default()
        },
    );

    assert!(
        image_on_page(&document, 1).is_empty(),
        "text-layer page images must be skipped, including placeholders"
    );
    let page_two = image_on_page(&document, 2);
    assert_eq!(page_two.len(), 1, "image-only page must keep its embedded image");
    assert_eq!(
        (page_two[0].width, page_two[0].height),
        (Some(IMAGE_WIDTH), Some(IMAGE_HEIGHT))
    );
    assert!(!page_two[0].data.is_empty());
    assert!(document.content.contains("Native text page content"));
    assert!(
        document.content.contains("image_0") && !document.content.contains("image_1"),
        "only the preserved image-only page image should be referenced: {}",
        document.content
    );
    assert!(
        document
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "pdf_images" && warning.message.contains("skip")),
        "the applied policy must be visible in processing warnings: {:?}",
        document.processing_warnings
    );
}

#[test]
fn downscale_policy_downscales_text_page_images_and_preserves_image_only_page_images() {
    let pdf = build_mixed_text_and_image_only_pdf();
    let document = extract(
        &pdf,
        ImageExtractionConfig {
            extract_images: true,
            text_layer_image_policy: TextLayerImagePolicy::Downscale,
            text_layer_max_image_dimension: Some(32),
            ..Default::default()
        },
    );

    let page_one = image_on_page(&document, 1);
    assert_eq!(
        page_one.len(),
        1,
        "text-layer page image must stay available downscaled"
    );
    assert_eq!((page_one[0].width, page_one[0].height), (Some(32), Some(16)));
    let decoded = image::load_from_memory(&page_one[0].data).expect("downscaled image must decode");
    assert_eq!((decoded.width(), decoded.height()), (32, 16));

    let page_two = image_on_page(&document, 2);
    assert_eq!(page_two.len(), 1, "image-only page must keep its full-resolution image");
    assert_eq!(
        (page_two[0].width, page_two[0].height),
        (Some(IMAGE_WIDTH), Some(IMAGE_HEIGHT))
    );
    assert!(document.content.contains("Native text page content"));
    assert!(
        document
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "pdf_images" && warning.message.contains("downscale")),
        "the applied policy must be visible in processing warnings: {:?}",
        document.processing_warnings
    );
}

#[test]
fn invalid_text_layer_max_image_dimension_is_rejected() {
    let config = ExtractionConfig {
        images: Some(ImageExtractionConfig {
            text_layer_image_policy: TextLayerImagePolicy::Downscale,
            text_layer_max_image_dimension: Some(0),
            ..Default::default()
        }),
        ..Default::default()
    };
    let error = config.validate().expect_err("zero bound must fail validation");
    assert!(
        error.to_string().contains("text_layer_max_image_dimension"),
        "validation error must name the invalid field: {error}"
    );
}
