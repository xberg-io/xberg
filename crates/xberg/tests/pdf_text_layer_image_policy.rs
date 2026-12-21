//! Per-page PDF embedded-image policy for pages with a usable native text layer (GH#4751).

#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, ImageExtractionConfig, OutputFormat, TextLayerImagePolicy};
use xberg::types::ExtractedDocument;

const IMAGE_WIDTH: u32 = 80;
const IMAGE_HEIGHT: u32 = 40;
const NATIVE_TEXT: &str = "When in the course of human events it becomes necessary for one people to \
    dissolve the political bands which have connected them with another and to assume among the \
    powers of the earth the separate and equal station to which the laws of nature and of natures \
    god entitle them a decent respect to the opinions of mankind requires that they should declare \
    the causes which impel them to the separation. We hold these truths to be self evident that all \
    men are created equal that they are endowed by their creator with certain unalienable rights \
    that among these are life liberty and the pursuit of happiness. That to secure these rights \
    governments are instituted among men deriving their just powers from the consent of the governed.";

struct PageSpec {
    text: Option<(String, bool)>,
    image_paint: Option<&'static str>,
}

fn visible_text_page(text: &str) -> PageSpec {
    PageSpec {
        text: Some((text.to_string(), false)),
        image_paint: Some("50 0 0 25 100 100"),
    }
}

fn image_only_page() -> PageSpec {
    PageSpec {
        text: None,
        image_paint: Some("200 0 0 200 0 0"),
    }
}

fn build_pdf(pages: &[PageSpec]) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = vec![Vec::new(), Vec::new()];

    let font_id = objects.len() + 1;
    objects.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec());

    let image_id = objects.len() + 1;
    let pixels = (0..IMAGE_WIDTH * IMAGE_HEIGHT * 3)
        .map(|index| ((index as u8).wrapping_mul(13).wrapping_add(71)) % 251)
        .collect::<Vec<u8>>();
    let mut image_object = format!(
        "<< /Type /XObject /Subtype /Image /Width {IMAGE_WIDTH} /Height {IMAGE_HEIGHT} \
         /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
        pixels.len()
    )
    .into_bytes();
    image_object.extend_from_slice(&pixels);
    image_object.extend_from_slice(b"\nendstream");
    objects.push(image_object);

    let mut page_ids = Vec::new();
    for page in pages {
        let mut content = String::new();
        if let Some(paint) = page.image_paint {
            content.push_str(&format!("q {paint} cm /Im0 Do Q\n"));
        }
        if let Some((text, invisible)) = &page.text {
            let render_mode = if *invisible { " 3 Tr" } else { "" };
            content.push_str(&format!("BT /F1 12 Tf{render_mode} 10 180 Td ({text}) Tj ET\n"));
        }
        let content_id = objects.len() + 1;
        objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes());
        let page_id = objects.len() + 1;
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
                 /Resources << /Font << /F1 {font_id} 0 R >> /XObject << /Im0 {image_id} 0 R >> >> \
                 /Contents {content_id} 0 R >>"
            )
            .into_bytes(),
        );
        page_ids.push(page_id);
    }

    objects[0] = b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
    let kids = page_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    objects[1] = format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", page_ids.len()).into_bytes();

    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        pdf.extend_from_slice(object);
        pdf.extend_from_slice(b"\nendobj\n");
    }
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

fn build_mixed_text_and_image_only_pdf() -> Vec<u8> {
    build_pdf(&[visible_text_page(NATIVE_TEXT), image_only_page()])
}

fn extract_with_config(pdf: &[u8], config: &ExtractionConfig) -> ExtractedDocument {
    extract_bytes_document_blocking(pdf, "application/pdf", config).expect("mixed PDF extraction must succeed")
}

fn extract(pdf: &[u8], images: ImageExtractionConfig) -> ExtractedDocument {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        images: Some(images),
        ..Default::default()
    };
    extract_with_config(pdf, &config)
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
    assert!(document.content.contains("When in the course of human events"));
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
    assert!(document.content.contains("When in the course of human events"));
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

#[test]
fn default_policy_emits_no_text_layer_policy_warning() {
    let pdf = build_mixed_text_and_image_only_pdf();
    let document = extract(
        &pdf,
        ImageExtractionConfig {
            extract_images: true,
            ..Default::default()
        },
    );
    assert!(
        document
            .processing_warnings
            .iter()
            .all(|warning| warning.source != "pdf_images"),
        "default Extract policy must not emit an applied-policy warning: {:?}",
        document.processing_warnings
    );
}

#[test]
fn downscale_policy_falls_back_to_max_image_dimension() {
    let pdf = build_mixed_text_and_image_only_pdf();
    let document = extract(
        &pdf,
        ImageExtractionConfig {
            extract_images: true,
            max_image_dimension: Some(32),
            text_layer_image_policy: TextLayerImagePolicy::Downscale,
            text_layer_max_image_dimension: None,
            ..Default::default()
        },
    );

    let page_one = image_on_page(&document, 1);
    assert_eq!(page_one.len(), 1);
    assert_eq!((page_one[0].width, page_one[0].height), (Some(32), Some(16)));
    let page_two = image_on_page(&document, 2);
    assert_eq!(page_two.len(), 1);
    assert_eq!(
        (page_two[0].width, page_two[0].height),
        (Some(IMAGE_WIDTH), Some(IMAGE_HEIGHT))
    );
}

#[test]
fn scanned_page_with_invisible_ocr_sidecar_is_preserved() {
    let pdf = build_pdf(&[PageSpec {
        text: Some((NATIVE_TEXT.to_string(), true)),
        image_paint: Some("200 0 0 200 0 0"),
    }]);
    let document = extract(
        &pdf,
        ImageExtractionConfig {
            extract_images: true,
            text_layer_image_policy: TextLayerImagePolicy::Skip,
            ..Default::default()
        },
    );

    let page = image_on_page(&document, 1);
    assert_eq!(
        page.len(),
        1,
        "a scanned page with a hidden OCR sidecar must keep its image"
    );
    assert!(
        document.content.contains("When in the course of human events"),
        "fixture must expose the hidden OCR text sidecar to native extraction: {}",
        document.content
    );
    assert!(
        document
            .processing_warnings
            .iter()
            .all(|warning| warning.source != "pdf_images"),
        "the policy must not have been applied to the scanned page: {:?}",
        document.processing_warnings
    );
}

fn latin1_garbled_string() -> String {
    let mut words = Vec::new();
    for word in 0..160u32 {
        let mut token = String::new();
        for offset in 0..5u32 {
            let byte = 0xC0 + ((word * 5 + offset) % 32);
            token.push_str(&format!("\\{byte:03o}"));
        }
        words.push(token);
    }
    words.join(" ")
}

#[test]
fn implausible_latin1_page_is_preserved() {
    let text = latin1_garbled_string();
    let pdf = build_pdf(&[visible_text_page(&text)]);
    let document = extract(
        &pdf,
        ImageExtractionConfig {
            extract_images: true,
            text_layer_image_policy: TextLayerImagePolicy::Skip,
            ..Default::default()
        },
    );

    let page = image_on_page(&document, 1);
    assert_eq!(
        page.len(),
        1,
        "a page whose text is implausible mojibake must keep its image"
    );
    assert!(
        document
            .processing_warnings
            .iter()
            .all(|warning| warning.source != "pdf_images"),
        "the policy must not have been applied to the implausible page: {:?}",
        document.processing_warnings
    );
}

#[test]
fn garbled_character_shape_page_is_preserved() {
    let garbled = "x y z a b c d e f g h i j k l m n o p q r s t u v w x y z ".repeat(20);
    let pdf = build_pdf(&[visible_text_page(&garbled)]);
    let document = extract(
        &pdf,
        ImageExtractionConfig {
            extract_images: true,
            text_layer_image_policy: TextLayerImagePolicy::Skip,
            ..Default::default()
        },
    );

    let page = image_on_page(&document, 1);
    assert_eq!(
        page.len(),
        1,
        "a page with garbled character shapes must keep its image"
    );
    assert!(
        document
            .processing_warnings
            .iter()
            .all(|warning| warning.source != "pdf_images"),
        "the policy must not have been applied to the garbled page: {:?}",
        document.processing_warnings
    );
}
