//! Integration test for image classification and clustering.

#[cfg(feature = "pdf")]
mod helpers;

use bytes::Bytes;
use xberg::extraction::image_kind::{ImageClassifyInput, classify, cluster_tiles};
use xberg::types::{ExtractedImage, ImageKind};

#[test]
fn test_classify_simple() {
    let (kind, conf) = classify(ImageClassifyInput {
        bytes: &[],
        format: "jpeg",
        width: Some(1000),
        height: Some(1000),
        colorspace: None,
        bits_per_component: None,
        is_mask: false,
    });
    assert_eq!(kind, ImageKind::Photograph);
    assert!(conf > 0.8, "confidence should be > 0.8 for large JPEG");
}

#[test]
fn test_cluster_tiles_basic() {
    let mut images = vec![
        ExtractedImage {
            data: Bytes::new(),
            format: "png".into(),
            image_index: 0,
            page_number: Some(1),
            width: Some(100),
            height: Some(100),
            colorspace: None,
            bits_per_component: None,
            is_mask: false,
            description: None,
            ocr_result: None,
            bounding_box: None,
            source_path: None,
            image_kind: Some(ImageKind::Drawing),
            kind_confidence: Some(0.7),
            cluster_id: None,
            caption: None,
            qr_codes: Vec::new(),
        },
        ExtractedImage {
            data: Bytes::new(),
            format: "png".into(),
            image_index: 1,
            page_number: Some(1),
            width: Some(100),
            height: Some(100),
            colorspace: None,
            bits_per_component: None,
            is_mask: false,
            description: None,
            ocr_result: None,
            bounding_box: None,
            source_path: None,
            image_kind: Some(ImageKind::Drawing),
            kind_confidence: Some(0.7),
            cluster_id: None,
            caption: None,
            qr_codes: Vec::new(),
        },
    ];

    cluster_tiles(&mut images);

    assert_eq!(images[0].cluster_id, Some(1));
    assert_eq!(images[1].cluster_id, Some(1));
}

#[test]
fn test_image_kind_serde() {
    let kind = ImageKind::Photograph;
    let json = serde_json::to_string(&kind).unwrap();
    assert_eq!(json, "\"photograph\"");

    let deserialized: ImageKind = serde_json::from_str(&json).unwrap();
    assert_eq!(deserialized, ImageKind::Photograph);
}

#[test]
fn test_extracted_image_with_classification() {
    let image = ExtractedImage {
        data: Bytes::new(),
        format: "png".into(),
        image_index: 0,
        page_number: Some(1),
        width: Some(100),
        height: Some(100),
        colorspace: None,
        bits_per_component: None,
        is_mask: false,
        description: None,
        ocr_result: None,
        bounding_box: None,
        source_path: None,
        image_kind: Some(ImageKind::Icon),
        kind_confidence: Some(0.85),
        cluster_id: Some(1),
        caption: None,
        qr_codes: Vec::new(),
    };

    let json = serde_json::to_string(&image).unwrap();
    assert!(json.contains("\"image_kind\":\"icon\""));
    assert!(json.contains("\"kind_confidence\":0.85"));
    assert!(json.contains("\"cluster_id\":1"));

    let deserialized: ExtractedImage = serde_json::from_str(&json).unwrap();
    assert_eq!(deserialized.image_kind, Some(ImageKind::Icon));
    assert_eq!(deserialized.kind_confidence, Some(0.85));
    assert_eq!(deserialized.cluster_id, Some(1));
}

#[test]
fn test_extracted_image_with_classification_none() {
    let image = ExtractedImage {
        data: Bytes::new(),
        format: "png".into(),
        image_index: 0,
        page_number: Some(1),
        width: Some(100),
        height: Some(100),
        colorspace: None,
        bits_per_component: None,
        is_mask: false,
        description: None,
        ocr_result: None,
        bounding_box: None,
        source_path: None,
        image_kind: None,
        kind_confidence: None,
        cluster_id: None,
        caption: None,
        qr_codes: Vec::new(),
    };

    let json = serde_json::to_string(&image).unwrap();
    assert!(!json.contains("image_kind"));
    assert!(!json.contains("kind_confidence"));
    assert!(!json.contains("cluster_id"));

    let deserialized: ExtractedImage = serde_json::from_str(&json).unwrap();
    assert_eq!(deserialized.image_kind, None);
    assert_eq!(deserialized.kind_confidence, None);
    assert_eq!(deserialized.cluster_id, None);
}

/// A one-page PDF whose figure is painted as two touching 100x100 image tiles.
#[cfg(feature = "pdf")]
fn two_tile_figure_pdf() -> Vec<u8> {
    use lopdf::content::{Content, Operation};
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let tile = |shade: u8| {
        Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 100,
                "Height" => 100,
                "ColorSpace" => "DeviceGray",
                "BitsPerComponent" => 8,
            },
            vec![shade; 100 * 100],
        )
    };
    let left_id = document.add_object(tile(0x40));
    let right_id = document.add_object(tile(0xA0));

    let mut operations = Vec::new();
    for (name, x) in [("Left", 100), ("Right", 200)] {
        operations.extend([
            Operation::new("q", vec![]),
            Operation::new(
                "cm",
                vec![100.into(), 0.into(), 0.into(), 100.into(), x.into(), 500.into()],
            ),
            Operation::new("Do", vec![Object::Name(name.into())]),
            Operation::new("Q", vec![]),
        ]);
    }
    let content_id = document.add_object(Stream::new(
        dictionary! {},
        Content { operations }.encode().expect("the page content encodes"),
    ));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => dictionary! {
            "XObject" => dictionary! { "Left" => left_id, "Right" => right_id },
        },
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Count" => 1,
            "Kids" => vec![page_id.into()],
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("the fixture serializes");
    bytes
}

#[cfg(feature = "pdf")]
#[test]
fn should_give_the_tiles_of_a_pdf_figure_one_cluster_id() {
    let config = xberg::ExtractionConfig {
        images: Some(xberg::core::config::ImageExtractionConfig::default()),
        use_cache: false,
        ..Default::default()
    };

    let result = helpers::extract_bytes_document_blocking(&two_tile_figure_pdf(), "application/pdf", &config)
        .expect("the PDF extracts");

    let images = result.images.expect("the images stay in the result");
    let cluster_ids: Vec<Option<u32>> = images.iter().map(|image| image.cluster_id).collect();
    assert_eq!(cluster_ids, [Some(1), Some(1)]);
}
