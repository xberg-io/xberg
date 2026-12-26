use super::*;
use crate::extraction::image_tiff::walk_tiff_ifds;
use crate::types::internal::InternalElement;
use crate::types::{ExtractedImage, Table};
use std::sync::Arc;

/// A little-endian grayscale TIFF with one 1×1 frame per value.
fn grayscale_tiff(frames: &[u8]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut encoder = tiff::encoder::TiffEncoder::new(&mut cursor).expect("tiff encoder");
        for value in frames {
            encoder
                .write_image::<tiff::encoder::colortype::Gray8>(1, 1, &[*value])
                .expect("write frame");
        }
    }
    cursor.into_inner()
}

fn walk(bytes: &[u8]) -> TiffIfdWalk {
    walk_tiff_ifds(bytes, 100).expect("TIFF header")
}

/// A frame as the per-image OCR path returns it: one paragraph, one table with its element, one image.
fn frame_with_table_and_image(text: &str) -> InternalDocument {
    let mut frame = InternalDocument::new("image");
    frame.push_element(InternalElement::text(ElementKind::Paragraph, text, 0));
    let table_index = frame.push_table(Table {
        cells: vec![vec![text.to_string()]],
        page_number: 1,
        ..Default::default()
    });
    frame.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0));
    let image_index = frame.push_image(ExtractedImage::default());
    frame.push_element(InternalElement::text(ElementKind::Image { image_index }, "", 0));
    let mut page = blank_page(1);
    page.content = text.to_string();
    page.tables = vec![Arc::new(frame.tables[0].clone())];
    page.image_indices = vec![image_index];
    frame.prebuilt_pages = Some(vec![page]);
    frame
}

fn merged(texts: &[&str]) -> (InternalDocument, Vec<crate::types::PageContent>) {
    let mut target = InternalDocument::new("image");
    let mut ocr_elements = Vec::new();
    let mut pages = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        let number = index as u32 + 1;
        let mut page = append_frame(&mut target, frame_with_table_and_image(text), number, &mut ocr_elements);
        page.page_number = number;
        pages.push(page);
    }
    (target, pages)
}

#[test]
fn the_document_keeps_the_adopted_ocr_mark_of_its_first_frame() {
    for adopted in [true, false] {
        let mut frame = frame_with_table_and_image("one");
        frame.adopted_ocr_document = adopted;
        let mut target = InternalDocument::new("image");

        adopt_first_frame(&mut target, &frame);

        assert_eq!(target.adopted_ocr_document, adopted);
    }
}

#[test]
fn tables_of_later_frames_carry_their_frame_page_and_index() {
    let (target, pages) = merged(&["one", "two", "three"]);
    let table_pages: Vec<u32> = target.tables.iter().map(|table| table.page_number).collect();
    assert_eq!(table_pages, vec![1, 2, 3]);
    let element_tables: Vec<(u32, Option<u32>)> = target
        .elements
        .iter()
        .filter_map(|element| match element.kind {
            ElementKind::Table { table_index } => Some((table_index, element.page)),
            _ => None,
        })
        .collect();
    assert_eq!(element_tables, vec![(0, Some(1)), (1, Some(2)), (2, Some(3))]);
    for (page, expected) in pages.iter().zip(["one", "two", "three"]) {
        assert_eq!(page.tables.len(), 1);
        assert_eq!(page.tables[0].page_number, page.page_number);
        assert_eq!(page.tables[0].cells, vec![vec![expected.to_string()]]);
    }
}

#[test]
fn images_of_later_frames_are_offset_into_the_merged_image_list() {
    let (target, pages) = merged(&["one", "two", "three"]);
    assert_eq!(target.images.len(), 3);
    let element_images: Vec<u32> = target
        .elements
        .iter()
        .filter_map(|element| match element.kind {
            ElementKind::Image { image_index } => Some(image_index),
            _ => None,
        })
        .collect();
    assert_eq!(element_images, vec![0, 1, 2]);
    let page_images: Vec<Vec<u32>> = pages.iter().map(|page| page.image_indices.clone()).collect();
    assert_eq!(page_images, vec![vec![0], vec![1], vec![2]]);
}

#[test]
fn identical_text_on_two_frames_gets_distinct_element_ids() {
    let (target, _) = merged(&["same", "same"]);
    let paragraph_ids: Vec<String> = target
        .elements
        .iter()
        .filter(|element| matches!(element.kind, ElementKind::Paragraph))
        .map(|element| element.id.to_string())
        .collect();
    assert_eq!(paragraph_ids.len(), 2);
    assert_ne!(paragraph_ids[0], paragraph_ids[1]);
    let all: std::collections::HashSet<String> = target.elements.iter().map(|element| element.id.to_string()).collect();
    assert_eq!(all.len(), target.elements.len(), "every merged element id is unique");
}

#[test]
fn a_walk_with_one_frame_reads_by_frame_only_when_the_chain_is_broken() {
    let one = |end| TiffIfdWalk { offsets: vec![8], end };
    assert!(!reads_by_frame(&one(TiffWalkEnd::Complete)));
    assert!(reads_by_frame(&one(TiffWalkEnd::Broken("cut"))));
    assert!(reads_by_frame(&TiffIfdWalk {
        offsets: vec![8, 40],
        end: TiffWalkEnd::Complete,
    }));
    let warning = walk_warning(&one(TiffWalkEnd::Broken("cut"))).expect("broken chain warns");
    assert!(warning.message.contains("frame 2"), "{}", warning.message);
    assert!(walk_warning(&one(TiffWalkEnd::Complete)).is_none());
}

#[test]
fn each_frame_becomes_its_own_compact_image() {
    let tiff = grayscale_tiff(&[0, 128, 255]);
    let spec = FrameImageSpec {
        format: "TIFF",
        dimensions: (1, 1),
        image_kind: None,
        kind_confidence: None,
        limits: &crate::extractors::security::SecurityLimits::default(),
    };
    let images = frame_images(&tiff, &walk(&tiff), &spec);

    assert_eq!(images.len(), 3);
    for (index, image) in images.iter().enumerate() {
        assert_eq!(image.page_number, Some(index as u32 + 1));
        assert_eq!(image.image_index, index as u32);
        assert_eq!(image.format, "png");
        assert_eq!((image.width, image.height), (Some(1), Some(1)));
        assert_eq!(
            &image.data[..8],
            b"\x89PNG\r\n\x1a\n",
            "frame {} must be its own encoded image",
            index + 1
        );
        assert!(
            image.data.as_ref() != tiff.as_slice(),
            "frame {} must not carry the whole multi-frame file",
            index + 1
        );
    }
    assert!(
        images.windows(2).all(|pair| pair[0].data != pair[1].data),
        "each frame must keep its own bytes"
    );
}

#[test]
fn a_failed_reencode_does_not_retain_a_full_copy_per_frame() {
    let tiff = grayscale_tiff(&[0, 128, 255]);
    let limits = crate::extractors::security::SecurityLimits {
        max_content_size: 1,
        ..Default::default()
    };
    let spec = FrameImageSpec {
        format: "TIFF",
        dimensions: (1, 1),
        image_kind: None,
        kind_confidence: None,
        limits: &limits,
    };
    let images = frame_images(&tiff, &walk(&tiff), &spec);

    assert_eq!(images.len(), 3);
    assert_eq!(
        images.iter().map(|image| image.page_number).collect::<Vec<_>>(),
        vec![Some(1), Some(2), Some(3)]
    );
    assert!(
        images.iter().all(|image| image.data.is_empty()),
        "a frame whose conversion failed must not retain the source file"
    );
    let retained: usize = images.iter().map(|image| image.data.len()).sum();
    assert!(
        retained <= tiff.len(),
        "fallback retained {retained} bytes for a {} byte source",
        tiff.len()
    );

    let mut doc = InternalDocument::new("image");
    attach_frame_images(&mut doc, images);
    assert_eq!(doc.images.len(), 3, "each frame keeps its image entry");
    assert_eq!(
        doc.elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Image { .. }))
            .count(),
        3,
        "each frame keeps its placeholder"
    );
    assert!(
        doc.processing_warnings
            .iter()
            .any(|warning| warning.source == WARNING_SOURCE && warning.message.contains("re-encoded")),
        "the dropped frame bytes are reported: {:?}",
        doc.processing_warnings
    );
}

#[test]
fn frame_images_get_one_placeholder_each_and_list_their_pages() {
    let tiff = grayscale_tiff(&[0, 128, 255]);
    let spec = FrameImageSpec {
        format: "TIFF",
        dimensions: (1, 1),
        image_kind: None,
        kind_confidence: None,
        limits: &crate::extractors::security::SecurityLimits::default(),
    };
    let images = frame_images(&tiff, &walk(&tiff), &spec);
    let mut doc = InternalDocument::new("image");
    doc.prebuilt_pages = Some(vec![blank_page(1), blank_page(2), blank_page(3)]);

    attach_frame_images(&mut doc, images);

    let placeholders: Vec<(Option<u32>, u32)> = doc
        .elements
        .iter()
        .filter_map(|element| match element.kind {
            ElementKind::Image { image_index } => Some((element.page, image_index)),
            _ => None,
        })
        .collect();
    assert_eq!(placeholders, vec![(Some(1), 0), (Some(2), 1), (Some(3), 2)]);
    assert_eq!(doc.page_numbers, vec![1, 2, 3]);
    assert_eq!(
        doc.images.iter().map(|image| image.image_index).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    let page_images: Vec<Vec<u32>> = doc
        .prebuilt_pages
        .unwrap()
        .iter()
        .map(|page| page.image_indices.clone())
        .collect();
    assert_eq!(page_images, vec![vec![0], vec![1], vec![2]]);
}

#[test]
fn inserting_a_placeholder_shifts_relationship_endpoints_after_it() {
    use crate::types::internal::{Relationship, RelationshipKind, RelationshipTarget};

    let mut doc = InternalDocument::new("image");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "second page", 0).with_page(2));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "third page", 0).with_page(3));
    doc.push_relationship(Relationship {
        source: 0,
        target: RelationshipTarget::Index(1),
        kind: RelationshipKind::Caption,
    });

    attach_frame_images(
        &mut doc,
        vec![ExtractedImage {
            page_number: Some(1),
            ..Default::default()
        }],
    );

    assert_eq!(doc.elements.len(), 3);
    assert_eq!(doc.elements[0].kind, ElementKind::Image { image_index: 0 });
    assert_eq!(doc.elements[1].text, "second page");
    assert_eq!(doc.elements[2].text, "third page");
    assert_eq!(doc.relationships.len(), 1);
    assert_eq!(doc.relationships[0].source, 1);
    assert_eq!(doc.relationships[0].target, RelationshipTarget::Index(2));
}

#[test]
fn dropping_an_unbacked_placeholder_remaps_surviving_relationships() {
    use crate::types::internal::{Relationship, RelationshipKind, RelationshipTarget};

    let mut doc = InternalDocument::new("image");
    doc.push_element(InternalElement::text(ElementKind::Image { image_index: 1 }, "", 0));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "first kept", 0));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "second kept", 0));
    doc.push_relationship(Relationship {
        source: 1,
        target: RelationshipTarget::Index(2),
        kind: RelationshipKind::Caption,
    });
    doc.push_relationship(Relationship {
        source: 0,
        target: RelationshipTarget::Index(1),
        kind: RelationshipKind::Caption,
    });

    drop_unbacked_image_elements(&mut doc);

    assert_eq!(doc.elements.len(), 2);
    assert_eq!(doc.elements[0].text, "first kept");
    assert_eq!(doc.elements[1].text, "second kept");
    assert_eq!(
        doc.relationships.len(),
        1,
        "the relationship sourced at the placeholder is dropped"
    );
    assert_eq!(doc.relationships[0].source, 0);
    assert_eq!(doc.relationships[0].target, RelationshipTarget::Index(1));
}

#[test]
fn a_frame_without_a_prebuilt_page_gets_its_text_from_its_elements() {
    let mut frame = InternalDocument::new("image");
    frame.push_element(InternalElement::text(ElementKind::Paragraph, "region text", 0));
    frame.formulas.push(crate::types::Formula {
        latex: "x".into(),
        bbox: None,
        page: Some(1),
    });
    let mut target = InternalDocument::new("image");
    let page = append_frame(&mut target, frame, 2, &mut Vec::new());
    assert_eq!(page.content, "region text");
    assert_eq!(page.is_blank, Some(false));
    assert_eq!(target.formulas[0].page, Some(2));
}

#[test]
fn table_ids_are_unique_across_frames_and_match_their_page_copies() {
    let with_id = |text: &str| {
        let mut frame = frame_with_table_and_image(text);
        frame.tables[0].table_id = Some("table-1".to_string());
        let mut page = frame.prebuilt_pages.take().unwrap();
        page[0].tables = vec![Arc::new(frame.tables[0].clone())];
        frame.prebuilt_pages = Some(page);
        frame
    };
    let mut target = InternalDocument::new("image");
    let mut ocr_elements = Vec::new();
    let first = append_frame(&mut target, with_id("one"), 1, &mut ocr_elements);
    let second = append_frame(&mut target, with_id("two"), 2, &mut ocr_elements);
    let ids: Vec<Option<String>> = target.tables.iter().map(|table| table.table_id.clone()).collect();
    assert_eq!(ids, vec![Some("table-1".to_string()), Some("table-2".to_string())]);
    assert_eq!(first.tables[0].table_id.as_deref(), Some("table-1"));
    assert_eq!(second.tables[0].table_id.as_deref(), Some("table-2"));
}

#[test]
fn a_later_frames_page_hint_is_not_caller_tuning() {
    let config = crate::core::config::ExtractionConfig::default();
    let frame_two = frame_config_for_page(&config, 2);
    let ocr = frame_two.ocr.as_ref().expect("frame two carries the OCR config");
    assert_eq!(ocr.call_context.page_number, Some(2));
    assert!(
        !ocr.has_tuning_backend_options(),
        "the recorded page number must not look like caller backend tuning"
    );
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    assert!(
        super::super::image_photo_title::eligible(&frame_two, ocr, "image/png"),
        "frame two must keep the stock photo-title profile"
    );
    #[cfg(all(paddle_ocr, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
    assert!(
        super::super::image_paddle_fallback::eligible(&frame_two, ocr, "image/jpeg"),
        "frame two must keep the stock Paddle fallback profile"
    );
}

#[cfg(all(feature = "pdf", feature = "ocr-pipeline", feature = "tokio-runtime"))]
#[derive(Default)]
struct FrameRecordingBackend {
    configs: std::sync::Mutex<Vec<crate::core::config::OcrConfig>>,
}

#[cfg(all(feature = "pdf", feature = "ocr-pipeline", feature = "tokio-runtime"))]
impl crate::plugins::Plugin for FrameRecordingBackend {
    fn name(&self) -> &str {
        "frame-recorder"
    }
    fn version(&self) -> String {
        "1.0.0".to_string()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[cfg(all(feature = "pdf", feature = "ocr-pipeline", feature = "tokio-runtime"))]
#[async_trait::async_trait]
impl crate::plugins::OcrBackend for FrameRecordingBackend {
    async fn process_image(
        &self,
        _: &[u8],
        config: &crate::core::config::OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        self.configs.lock().unwrap().push(config.clone());
        Ok(crate::types::ExtractedDocument {
            content: "recognized frame text".to_string(),
            ..Default::default()
        })
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    fn backend_type(&self) -> crate::plugins::OcrBackendType {
        crate::plugins::OcrBackendType::Custom
    }
}

#[cfg(all(feature = "pdf", feature = "ocr-pipeline", feature = "tokio-runtime"))]
#[tokio::test]
async fn a_pipeline_stage_reads_a_later_frame_with_its_page_number() {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut encoder = tiff::encoder::TiffEncoder::new(&mut cursor).expect("tiff encoder");
        for value in [0_u8, 255] {
            encoder
                .write_image::<tiff::encoder::colortype::Gray8>(16, 16, &[value; 256])
                .expect("write frame");
        }
    }
    let bytes = cursor.into_inner();
    let ocr = serde_json::from_value(serde_json::json!({
        "pipeline": {
            "stages": [{ "backend": "frame-recorder", "backend_options": { "custom": 7 } }],
            "quality_thresholds": { "pipeline_min_quality": 0.0 }
        }
    }))
    .expect("OCR config");
    let config = crate::core::config::ExtractionConfig {
        ocr: Some(ocr),
        ..Default::default()
    };
    let backend = Arc::new(FrameRecordingBackend::default());
    let config = config.with_plugin_set(crate::plugins::set::PluginSet::with_only_ocr_backend(backend.clone()));

    ImageExtractor::new()
        .ocr_tiff_frames(&bytes, "image/tiff", &config, &walk(&bytes), Vec::new())
        .await
        .expect("both frames are read");

    let configs = backend.configs.lock().unwrap();
    let hints: Vec<(Option<u32>, Option<serde_json::Value>)> = configs
        .iter()
        .map(|config| (config.call_context.page_number, config.backend_options.clone()))
        .collect();
    assert_eq!(
        hints,
        vec![
            (None, Some(serde_json::json!({ "custom": 7, "use_cache": false }))),
            (
                Some(2),
                Some(serde_json::json!({ "custom": 7, "page_number": 2, "use_cache": false }))
            ),
        ]
    );
}
