use super::{
    DEFAULT_IMAGE_BYTE_BUDGET, ImageByteBudget, PageImageRequest, TextLayerImageAction, TextLayerImageActions,
    extract_images_with_data_and_text_layer_actions, extract_page_images, image_byte_budget,
};
use crate::extractors::security::SecurityLimits;
use crate::pdf::native::NativeDocument;

/// A PDF with one 8 x 8 gray image per entry of `shades`; page `n` paints the images `pages[n]`
/// names, in that order.
pub(crate) fn image_pages_pdf(shades: &[u8], pages: &[&[usize]]) -> Vec<u8> {
    let first_image = 3;
    let first_page = first_image + shades.len();
    let kids: Vec<String> = (0..pages.len())
        .map(|page| format!("{} 0 R", first_page + page * 2))
        .collect();
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()).into_bytes(),
    ];
    for shade in shades {
        let mut object = b"<< /Type /XObject /Subtype /Image /Width 8 /Height 8 /BitsPerComponent 8 \
                           /ColorSpace /DeviceGray /Length 64 >>\nstream\n"
            .to_vec();
        object.extend_from_slice(&[*shade; 64]);
        object.extend_from_slice(b"\nendstream");
        objects.push(object);
    }
    for (page, images) in pages.iter().enumerate() {
        let resources: String = images
            .iter()
            .map(|image| format!("/Im{image} {} 0 R ", first_image + image))
            .collect();
        let content: String = images
            .iter()
            .map(|image| format!("q 8 0 0 8 {} 0 cm /Im{image} Do Q ", image * 10))
            .collect();
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents {} 0 R \
                 /Resources << /XObject << {resources}>> >> >>",
                first_page + page * 2 + 1
            )
            .into_bytes(),
        );
        objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes());
    }

    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        bytes.extend_from_slice(object);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let xref = bytes.len();
    let size = objects.len() + 1;
    bytes.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    bytes
}

fn extract(pdf: &[u8], budget: usize) -> (Vec<crate::types::ExtractedImage>, Vec<String>) {
    let mut doc = NativeDocument::open_bytes(pdf).expect("open fixture");
    let (images, warnings) = extract_images_with_data_and_text_layer_actions(
        &mut doc,
        false,
        None,
        None,
        &Default::default(),
        &Default::default(),
        budget,
    )
    .expect("extract images");
    let warnings = warnings
        .into_iter()
        .map(|warning| warning.message.into_owned())
        .collect();
    (images, warnings)
}

#[test]
fn images_past_the_budget_are_left_out_with_one_warning() {
    let pdf = image_pages_pdf(&[10, 20, 30], &[&[0, 1, 2]]);
    let (all, warnings) = extract(&pdf, DEFAULT_IMAGE_BYTE_BUDGET);
    assert_eq!(all.len(), 3, "control: all three images extract");
    assert!(warnings.is_empty());
    let budget = all[0].data.len() * 3 / 2;

    let (kept, warnings) = extract(&pdf, budget);

    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].data, all[0].data);
    assert_eq!(
        warnings,
        vec![format!(
            "some images were not extracted: the document's images exceed the {budget}-byte budget"
        )]
    );
}

#[test]
fn an_image_painted_on_several_pages_is_charged_once() {
    let pdf = image_pages_pdf(&[10], &[&[0], &[0], &[0]]);
    let (control, _) = extract(&pdf, DEFAULT_IMAGE_BYTE_BUDGET);
    let budget = control[0].data.len();

    let (images, warnings) = extract(&pdf, budget);

    let pages: Vec<Option<u32>> = images.iter().map(|image| image.page_number).collect();
    assert_eq!(pages, vec![Some(1), Some(2), Some(3)]);
    assert!(
        images
            .iter()
            .all(|image| image.data.as_ptr() == images[0].data.as_ptr())
    );
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn only_a_changed_content_size_limit_sets_the_image_budget() {
    let unchanged = SecurityLimits::default();
    let lowered = SecurityLimits {
        max_content_size: 1024,
        ..SecurityLimits::default()
    };

    assert_eq!(image_byte_budget(None), 1 << 30);
    assert_eq!(image_byte_budget(Some(&unchanged)), 1 << 30);
    assert_eq!(image_byte_budget(Some(&lowered)), 1024);
}

#[test]
fn a_downscaled_copy_does_not_stop_the_full_size_copies_being_shared() {
    let pdf = image_pages_pdf(&[10], &[&[0], &[0], &[0]]);
    let (full, _) = extract(&pdf, DEFAULT_IMAGE_BYTE_BUDGET);
    let actions = TextLayerImageActions::from([(1, TextLayerImageAction::Downscale(4))]);
    // One thread reads the pages in order, so the downscaled copy is decoded first. ~keep
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .expect("thread pool");
    let extract_downscaled = |budget| {
        pool.install(|| {
            let mut doc = NativeDocument::open_bytes(&pdf).expect("open fixture");
            extract_images_with_data_and_text_layer_actions(
                &mut doc,
                false,
                None,
                None,
                &Default::default(),
                &actions,
                budget,
            )
            .expect("extract images")
        })
    };
    let (control, _) = extract_downscaled(DEFAULT_IMAGE_BYTE_BUDGET);
    assert_ne!(control[0].data, full[0].data, "control: page 1 is downscaled");

    let (images, warnings) = extract_downscaled(control[0].data.len() + full[0].data.len());

    let pages: Vec<Option<u32>> = images.iter().map(|image| image.page_number).collect();
    assert_eq!(pages, vec![Some(1), Some(2), Some(3)]);
    assert_eq!(images[1].data.as_ptr(), images[2].data.as_ptr());
    assert!(warnings.is_empty(), "{warnings:?}");
}

/// Ten distinct images on one page against a budget of one: decoding stops once more than
/// four budgets' worth is decoded, and the merge keeps the first image.
fn assert_decoding_stops_far_past_the_budget(max_images_per_page: Option<u32>) {
    let shades: Vec<u8> = (1..=10).map(|shade| shade * 20).collect();
    let pdf = image_pages_pdf(&shades, &[&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]]);
    let (all, _) = extract(&pdf, DEFAULT_IMAGE_BYTE_BUDGET);
    assert_eq!(all.len(), 10, "control: all ten images extract");
    let len = all[0].data.len();
    assert!(all.iter().all(|image| image.data.len() == len), "control: equal sizes");

    let doc = NativeDocument::open_bytes(&pdf).expect("open fixture");
    let budget = ImageByteBudget::new(len);
    let decoded = extract_page_images(
        &doc,
        0,
        &PageImageRequest {
            max_images_per_page,
            alt_text_by_page: &Default::default(),
            cancel_token: None,
            ocr_skip_candidate_pages: &Default::default(),
            text_layer_actions: &Default::default(),
            budget: &budget,
        },
    );
    assert_eq!(decoded.len(), 5);

    let mut doc = NativeDocument::open_bytes(&pdf).expect("open fixture");
    let (kept, warnings) = extract_images_with_data_and_text_layer_actions(
        &mut doc,
        false,
        max_images_per_page,
        None,
        &Default::default(),
        &Default::default(),
        len,
    )
    .expect("extract images");
    let warnings: Vec<String> = warnings
        .into_iter()
        .map(|warning| warning.message.into_owned())
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        warnings,
        vec![format!(
            "some images were not extracted: the document's images exceed the {len}-byte budget"
        )]
    );
}

#[test]
fn an_uncapped_page_stops_decoding_far_past_the_budget() {
    assert_decoding_stops_far_past_the_budget(None);
}

#[test]
fn a_capped_page_stops_decoding_far_past_the_budget() {
    assert_decoding_stops_far_past_the_budget(Some(10));
}
