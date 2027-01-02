#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "ocr-tesseract-bundled-eng",
    feature = "tokio-runtime"
))]

use lopdf::{Document, Object, Stream, content::Content, dictionary};
use sha2::{Digest, Sha256};
use xberg::types::{ExtractedDocument, ExtractionMethod};
use xberg::{ExtractInput, ExtractionConfig, OcrConfig, OcrMode, OutputFormat, PageConfig};

const SCAN: &[u8] = include_bytes!("fixtures/ocr/drawn_letters_4790/issue_scan.pdf");
const HEADER: &str = "Regular session packet item seven";
const OCR_ONLY: &str = "The pump house needs a new valve before winter";
const FOOTER: &str = "Posted online before noon";

fn scan_with_mapped_native_spaces() -> Vec<u8> {
    let mut pdf = Document::load_mem(SCAN).expect("synthetic scan PDF");
    let page = pdf.get_pages()[&1];
    let font = pdf
        .get_dictionary(page)
        .unwrap()
        .get(b"Resources")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Font")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"F1")
        .unwrap()
        .as_reference()
        .unwrap();
    let cmap = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
        1 begincodespacerange <00> <FF> endcodespacerange\n\
        3 beginbfchar <01> <0009000A0020> <02> <0009000D0020> <03> <0009> endbfchar\n\
        endcmap CMapName currentdict /CMap defineresource pop end end";
    let cmap = pdf.add_object(Stream::new(dictionary! {}, cmap.to_vec()));
    let font = pdf.get_dictionary_mut(font).expect("typed label font");
    font.set("ToUnicode", cmap);
    font.set(
        "Encoding",
        dictionary! {
            "Type" => "Encoding", "BaseEncoding" => "WinAnsiEncoding",
            "Differences" => vec![1.into(), Object::Name(b"space".to_vec()), Object::Name(b"space".to_vec()), Object::Name(b"space".to_vec())],
        },
    );

    let mut contents = Content::decode(&pdf.get_page_content(page)).expect("decode existing page operators");
    assert_eq!(contents.operations.iter().filter(|op| op.operator == "Do").count(), 1);
    let mut labels = [HEADER, FOOTER].into_iter();
    for op in contents.operations.iter_mut().filter(|op| op.operator == "Tj") {
        let label = labels.next().expect("only the two margin lines are typed");
        let [Object::String(bytes, _)] = op.operands.as_mut_slice() else {
            panic!("expected a typed string operand");
        };
        assert_eq!(bytes.as_slice(), label.as_bytes());
        for (byte, code) in bytes.iter_mut().filter(|byte| **byte == b' ').zip([1, 2, 3]) {
            *byte = code;
        }
    }
    assert_eq!(labels.next(), None, "both margin lines must use the mapped font");
    pdf.change_page_content(page, contents.encode().expect("encode the same page operators"))
        .expect("update the typed strings");
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("write the synthetic scan");
    bytes
}

async fn extract(pdf: &[u8], config: &ExtractionConfig) -> ExtractedDocument {
    let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
    let batch = xberg::extract(input, config).await.expect("public PDF extraction");
    assert!(
        batch.errors.is_empty(),
        "the extraction must complete without a batch error"
    );
    let [result]: [ExtractedDocument; 1] = batch.results.try_into().expect("one document");
    result
}

fn assert_ordered_content(text: &str, surface: &str) {
    let mut rest = text;
    for expected in [HEADER, OCR_ONLY, FOOTER] {
        assert_eq!(
            text.matches(expected).count(),
            1,
            "{surface}: {expected:?} must appear once in {text:?}"
        );
        rest = rest
            .split_once(expected)
            .unwrap_or_else(|| panic!("{surface}: {expected:?} is out of order"))
            .1;
    }
    assert!(
        !text.contains(['\t', '\r']),
        "{surface}: mapped controls escaped into the output"
    );
}

#[tokio::test]
async fn automatic_ocr_keeps_mapped_native_lines_around_the_scan_in_public_outputs() {
    let pdf = scan_with_mapped_native_spaces();
    let native_text = xberg_native_pdf::PdfDocument::from_bytes(pdf.clone())
        .expect("open the mapped fixture")
        .extract_text(0)
        .expect("read the fixture's typed layer");
    assert!(native_text.contains("Regular\t\n session\t\r packet\titem seven"));
    assert!(native_text.contains("Posted\t\n online\t\r before\tnoon"));
    assert!(!native_text.contains(OCR_ONLY));

    let tessdata = tempfile::tempdir().expect("isolated tessdata directory");
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    assert_eq!(
        hex::encode(Sha256::digest(english)),
        "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"
    );
    std::fs::write(tessdata.path().join("eng.traineddata"), english).expect("stage bundled English");
    let mut config = ExtractionConfig {
        use_cache: false,
        include_document_structure: true,
        output_format: OutputFormat::Plain,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            enabled: true,
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(tessdata.path().to_path_buf()),
            backend_options: Some(serde_json::json!({"use_cache": false})),
            ..Default::default()
        }),
        ocr_mode: OcrMode::Disabled,
        ..Default::default()
    };
    let disabled = extract(&pdf, &config).await;
    assert_eq!(disabled.extraction_method, Some(ExtractionMethod::Native));
    assert!(!disabled.content.contains(OCR_ONLY));

    config.ocr_mode = OcrMode::Auto;
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        config.output_format = format.clone();
        let result = extract(&pdf, &config).await;
        assert_eq!(result.extraction_method, Some(ExtractionMethod::Mixed), "{format:?}");
        let [page] = result.pages.as_slice() else {
            panic!("{format:?}: expected one page")
        };
        assert_eq!(
            page.ocr_confidence.as_ref().map(|read| read.backend.as_str()),
            Some("tesseract"),
            "{format:?}"
        );
        assert!(
            result.ocr_page_failures.is_empty(),
            "{format:?}: the page read must finish"
        );
        assert_ordered_content(&result.content, &format!("{format:?} document"));
        assert_ordered_content(&page.content, &format!("{format:?} page"));

        let structure = result.document.as_ref().expect("requested structured output");
        let nodes: Vec<_> = structure.nodes.iter().filter_map(|node| node.content.text()).collect();
        assert_eq!(
            nodes.iter().filter(|node| node.trim() == HEADER).count(),
            1,
            "{format:?}: intact header node"
        );
        assert_eq!(
            nodes.iter().filter(|node| node.trim() == FOOTER).count(),
            1,
            "{format:?}: intact footer node"
        );
        assert_ordered_content(&nodes.join("\n"), &format!("{format:?} structure"));
    }
}
