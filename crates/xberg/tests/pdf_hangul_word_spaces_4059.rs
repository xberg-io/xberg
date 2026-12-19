#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

mod helpers;

use lopdf::{Document, Object, Stream, dictionary};
use xberg::types::document_structure::NodeContent;
use xberg::{ExtractedDocument, ExtractionConfig, OutputFormat};

const SENTENCE: &str = "오늘 아침에 우리는 공원에서 산책을 했다.";
const BODY: [&str; 5] = [
    "오늘 아침에 우리는 공원에서 산책을 했다.",
    "날씨가 맑아서 많은 사람들이 나와 있었다.",
    "아이들은 잔디 위에서 공을 차며 놀았고",
    "노인들은 벤치에 앉아 신문을 읽고 있었다.",
    "우리는 호수 주변을 한 바퀴 돈 뒤에 집으로 돌아왔다.",
];

/// A one-page PDF whose runs are drawn in a Type0 font with no font program and a ToUnicode map
/// that reads each code as its code point.
fn pdf(runs: &[(u32, f32, &str)]) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let pages = doc.new_object_id();
    let mut ranges = vec!["<0020> <007E> <0020>".to_string()];
    for lead in 0xACu32..0xD8 {
        let last = if lead == 0xD7 { 0xA3 } else { 0xFF };
        ranges.push(format!("<{lead:02X}00> <{lead:02X}{last:02X}> <{lead:02X}00>"));
    }
    let cmap = format!(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
         /CMapName /Adobe-Identity-UCS def /CMapType 2 def\n\
         1 begincodespacerange <0000> <FFFF> endcodespacerange\n\
         {} beginbfrange\n{}\nendbfrange\nendcmap end end",
        ranges.len(),
        ranges.join("\n")
    );
    let unicode = doc.add_object(Stream::new(dictionary! {}, cmap.into_bytes()));
    let descriptor = doc.add_object(dictionary! {
        "Type" => "FontDescriptor", "FontName" => "Gothic", "Flags" => 4,
        "FontBBox" => vec![0.into(), (-200).into(), 1000.into(), 800.into()],
        "ItalicAngle" => 0, "Ascent" => 800, "Descent" => -200, "CapHeight" => 700, "StemV" => 80,
    });
    let cid = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "CIDFontType2", "BaseFont" => "Gothic",
        "CIDSystemInfo" => dictionary! {"Registry" => Object::string_literal("Adobe"),
            "Ordering" => Object::string_literal("Identity"), "Supplement" => 0},
        "FontDescriptor" => descriptor, "DW" => 1000, "CIDToGIDMap" => "Identity",
    });
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type0", "BaseFont" => "Gothic",
        "Encoding" => "Identity-H", "DescendantFonts" => vec![cid.into()], "ToUnicode" => unicode,
    });
    let mut content = String::new();
    let mut y = 740.0;
    for (size, gap, text) in runs {
        let hex: String = text.chars().map(|c| format!("{:04X}", c as u32)).collect();
        content.push_str(&format!("BT /F1 {size} Tf 72 {y} Td <{hex}> Tj ET\n"));
        y -= gap;
    }
    let stream = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Contents" => stream, "Resources" => dictionary! {"Font" => dictionary! {"F1" => font}},
    });
    doc.objects.insert(
        pages,
        Object::Dictionary(dictionary! {"Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1}),
    );
    let root = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => pages});
    doc.trailer.set("Root", root);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

async fn extract(bytes: &[u8], structure: bool) -> ExtractedDocument {
    let config = ExtractionConfig {
        output_format: OutputFormat::Plain,
        use_cache: false,
        ocr_mode: xberg::OcrMode::Disabled,
        include_document_structure: structure,
        ..Default::default()
    };
    helpers::extract_bytes_document(bytes, "application/pdf", &config)
        .await
        .unwrap()
}

#[tokio::test]
async fn structure_keeps_the_spaces_between_hangul_words() {
    let bytes = pdf(&[(10, 14.0, SENTENCE)]);
    assert_eq!(extract(&bytes, false).await.content.trim(), SENTENCE);
    let structured = extract(&bytes, true).await;
    assert_eq!(structured.content.trim(), SENTENCE);
    let document = structured.document.expect("document structure");
    let texts: Vec<&str> = document
        .nodes
        .iter()
        .filter_map(|node| match &node.content {
            NodeContent::Paragraph { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, [SENTENCE]);
}

#[tokio::test]
async fn long_hangul_page_keeps_its_heading_and_bounding_boxes() {
    let mut runs = vec![(16, 30.0, "공원 산책")];
    runs.extend(BODY.iter().map(|line| (10, 14.0, *line)));
    let bytes = pdf(&runs);
    let words = extract(&bytes, false).await.content.split_whitespace().count();
    assert!(
        words >= 20,
        "the page must exceed the coverage-check threshold: {words}"
    );
    let document = extract(&bytes, true).await.document.expect("document structure");
    assert!(!document.nodes.is_empty());
    assert!(
        document.nodes.iter().all(|node| node.bbox.is_some()),
        "a flat fallback drops every bounding box: {:?}",
        document.nodes
    );
    assert!(
        document
            .nodes
            .iter()
            .any(|node| matches!(&node.content, NodeContent::Heading { text, .. } if text == "공원 산책")),
        "the title must stay a heading: {:?}",
        document.nodes
    );
}
