//! A page that only the send rule of #4790 reads by OCR takes nothing from the other pages: a scan beside it
//! whose hidden layer holds a part of its text is still read.
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use lopdf::{Document, Object, Stream, dictionary};
use xberg::{ExtractInput, ExtractionConfig, OcrConfig, core::config::OutputFormat};

/// A scan of a heading, four sentences and a table. Its hidden layer holds the first six lines, correct.
const SCAN: &[u8] = include_bytes!("fixtures/ocr/partial_hidden_layer_4790/partial.pdf");
const NATIVE: &str = "Admission is free today";
const BODY: [&str; 3] = [
    "The museum opens at nine and closes at five on every day of the week.",
    "Members of the public are welcome to visit all the rooms on each floor.",
    "A guide meets each group at the main door and leads it through the halls.",
];
const WIDTH: i64 = 306;
const HEIGHT: i64 = 396;

/// Twenty rows of hollow glyph-sized boxes, twenty-six to a row, one byte a pixel.
fn boxes() -> Vec<u8> {
    (0..HEIGHT)
        .flat_map(|y| (0..WIDTH).map(move |x| (x - 20, y - 80)))
        .map(|(column, row)| {
            let inside = (0..260).contains(&column) && (0..260).contains(&row) && column % 10 < 6 && row % 13 < 9;
            let edge = column % 10 == 0 || column % 10 == 5 || row % 13 == 0 || row % 13 == 8;
            if inside && edge { 0x00 } else { 0xff }
        })
        .collect()
}

/// [`SCAN`] behind a first page of native text over a picture of glyph-sized marks.
fn picture_page_then_scan() -> Vec<u8> {
    let mut doc = Document::load_mem(SCAN).expect("load the synthetic scan");
    let pages = doc
        .catalog()
        .and_then(|catalog| catalog.get(b"Pages"))
        .and_then(Object::as_reference)
        .expect("the page tree");
    let picture = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => WIDTH, "Height" => HEIGHT,
            "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8,
        },
        boxes(),
    ));
    let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let lines: String = BODY.iter().map(|line| format!("0 -8 Td ({line}) Tj\n")).collect();
    let content = format!("q {WIDTH} 0 0 {HEIGHT} 0 0 cm /Im0 Do Q\nBT /F1 6 Tf 20 380 Td ({NATIVE}) Tj\n{lines}ET\n");
    let content = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => content,
        "MediaBox" => vec![0.into(), 0.into(), WIDTH.into(), HEIGHT.into()],
        "Resources" => dictionary! {
            "Font" => dictionary! { "F1" => font },
            "XObject" => dictionary! { "Im0" => picture },
        },
    });
    let tree = doc
        .get_object_mut(pages)
        .and_then(Object::as_dict_mut)
        .expect("the page tree");
    let kids = tree.get_mut(b"Kids").and_then(Object::as_array_mut).expect("the pages");
    kids.insert(0, page.into());
    let count = kids.len() as i64;
    tree.set("Count", count);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).expect("save the two pages");
    bytes
}

#[tokio::test]
async fn a_picture_page_takes_no_hidden_layer_read_from_the_scan_beside_it() {
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig::default()),
        pages: Some(xberg::core::config::PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(picture_page_then_scan(), "application/pdf", None);
    let output = xberg::extract(input, &config).await.expect("extract the two pages");
    let pages = output.results[0].pages.as_deref().expect("page output requested");
    let [first, second] = pages else {
        panic!("two pages: {}", pages.len());
    };
    assert!(first.content.contains(NATIVE), "{}", first.content);
    // The table of the second page is in the picture only.
    for word in ["Results", "Harbor", "Airport", "Depot", "229"] {
        assert!(second.content.contains(word), "{word:?} is missing: {}", second.content);
    }
}
