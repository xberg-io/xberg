#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

use lopdf::{Document, Object, Stream, dictionary};
use xberg::core::config::{ExtractInput, ExtractionConfig, ImageExtractionConfig};

const TILE_SIDE: i64 = 100;

/// A one-page PDF that draws one `TILE_SIDE` gray image per origin, in order. Each image has its
/// own pixels, so that none of them is taken for a repeat of another.
fn pdf_with_tiles(origins: &[(i64, i64)]) -> Vec<u8> {
    let mut pdf = Document::with_version("1.4");
    let pages = pdf.new_object_id();
    let mut xobjects = lopdf::Dictionary::new();
    let mut operators = String::new();
    for (index, (x, y)) in origins.iter().enumerate() {
        let samples: Vec<u8> = (0..TILE_SIDE * TILE_SIDE)
            .map(|pixel| (pixel + 40 * index as i64) as u8)
            .collect();
        let image = pdf.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => TILE_SIDE,
                "Height" => TILE_SIDE,
                "ColorSpace" => "DeviceGray",
                "BitsPerComponent" => 8,
            },
            samples,
        ));
        xobjects.set(format!("T{index}"), image);
        operators.push_str(&format!("q {TILE_SIDE} 0 0 {TILE_SIDE} {x} {y} cm /T{index} Do Q\n"));
    }
    let contents = pdf.add_object(Stream::new(dictionary! {}, operators.into_bytes()));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages,
        "MediaBox" => vec![0.into(), 0.into(), 600.into(), 600.into()],
        "Resources" => dictionary! { "XObject" => xobjects },
        "Contents" => contents,
    });
    pdf.objects.insert(
        pages,
        dictionary! { "Type" => "Pages", "Count" => 1, "Kids" => vec![Object::Reference(page)] }.into(),
    );
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("the PDF serializes");
    bytes
}

#[tokio::test]
async fn should_give_the_tiles_of_one_pdf_figure_one_cluster_id() {
    let figure_and_one_apart = [(100, 100), (200, 100), (100, 200), (200, 200), (450, 450)];
    let input = ExtractInput::from_bytes(pdf_with_tiles(&figure_and_one_apart), "application/pdf", None);
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        images: Some(ImageExtractionConfig {
            extract_images: true,
            run_ocr_on_images: false,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let result = xberg::extract(input, &config).await.expect("extract the tiled figure");

    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let document = result.results.first().expect("one extracted document");
    let images = document.images.as_ref().expect("requested embedded images");
    let cluster_ids: Vec<Option<u32>> = images.iter().map(|image| image.cluster_id).collect();
    assert_eq!(cluster_ids, [Some(1), Some(1), Some(1), Some(1), None]);
}
