#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "bundle-tessdata-eng",
    feature = "tokio-runtime"
))]

#[path = "pdf_all_pages_native_preservation_2768/acceptance_controls.rs"]
mod acceptance_controls;
#[path = "pdf_all_pages_native_preservation_2768/document_contracts.rs"]
mod document_contracts;
#[path = "pdf_all_pages_native_preservation_2768/document_scope.rs"]
mod document_scope;
mod helpers;
#[path = "pdf_all_pages_native_preservation_2768/mixed_tables.rs"]
mod mixed_tables;
#[path = "pdf_all_pages_native_preservation_2768/plain_contract.rs"]
mod plain_contract;
#[path = "pdf_all_pages_native_preservation_2768/structured_output.rs"]
mod structured_output;

use lopdf::Object;
use sha2::{Digest, Sha256};
use xberg::{ExtractionConfig, OcrConfig, PageConfig};

const SOURCE: &str = "pdf/intel_64_and_ia_32_architectures_software_developer_s_manual_combined_volumes_1_4_june_2021_325462_sdm_vol_1_2abcd_3abcd.pdf";
const SOURCE_SHA256: &str = "ef129f8b18963a55deb190e2fbff40f7e3bacbee4afc248c9c9087093d08be48";
const MODEL_SHA256: &str = "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2";
const SOURCE_PAGE: u32 = 815;
const SOURCE_WORDS: usize = 550;

fn excerpt(wanted: &[u32]) -> Vec<u8> {
    let bytes = std::fs::read(helpers::get_test_file_path(SOURCE)).expect("required public SDM corpus fixture");
    assert_eq!(hex::encode(Sha256::digest(&bytes)), SOURCE_SHA256);
    let mut document = lopdf::Document::load_mem(&bytes).expect("open the pinned source");
    let pages = document.get_pages();
    let root = document
        .catalog()
        .unwrap()
        .get(b"Pages")
        .unwrap()
        .as_reference()
        .unwrap();
    let kept: Vec<Object> = wanted.iter().map(|number| Object::Reference(pages[number])).collect();
    for number in pages.keys().filter(|number| !wanted.contains(number)) {
        document.objects.remove(&pages[number]);
    }
    let tree = document.get_dictionary_mut(root).unwrap();
    tree.set("Kids", kept);
    tree.set("Count", i64::try_from(wanted.len()).unwrap());
    for number in wanted {
        document.get_dictionary_mut(pages[number]).unwrap().set("Parent", root);
    }
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("save the excerpt");
    bytes
}

/// The words of [`undecodable_glyph_page`]'s prose.
const PROSE_WORDS: usize = 29;

/// Five glyphs of a Type0 font whose `/ToUnicode` maps them to no character, set in invisible
/// render mode at the foot of the page.
const UNDECODABLE_GLYPHS: &str = "BT /LossProbe 10 Tf 3 Tr 40 20 Td <00440044004400440044> Tj ET\n";

/// A ruled two-column table of four rows below the prose.
fn native_table_contents() -> String {
    const ROWS: [[&str; 2]; 4] = [
        ["Office", "Revenue"],
        ["North", "1,200"],
        ["South", "1,350"],
        ["East", "1,420"],
    ];
    let (left, top, width, height) = (72.0, 600.0, 160.0, 28.0);
    let mut contents = String::from("0.5 w\n");
    for row in 0..=ROWS.len() {
        let y = top - row as f64 * height;
        contents.push_str(&format!("{left} {y} m {} {y} l S\n", left + 2.0 * width));
    }
    for column in 0..=2 {
        let x = left + f64::from(column) * width;
        contents.push_str(&format!("{x} {top} m {x} {} l S\n", top - ROWS.len() as f64 * height));
    }
    for (row, cells) in ROWS.iter().enumerate() {
        for (column, text) in cells.iter().enumerate() {
            let (x, y) = (left + column as f64 * width + 10.0, top - row as f64 * height - 19.0);
            contents.push_str(&format!("BT /F1 12 Tf {x} {y} Td ({text}) Tj ET\n"));
        }
    }
    contents
}

/// A one-page English report whose text layer also holds five glyphs without a Unicode value.
///
/// Since 0bfe9981c2 reads SDM p815's tables row by row, that page passes the native-text gate and
/// no longer reaches the whole-document route (#3532). Five undecodable glyphs fail the gate on
/// this page for a stated reason, the text layer has characters it cannot decode, so automatic
/// OCR reads the whole document; the glyphs paint no ink, so OCR reads back exactly the visible
/// prose and table. ~keep
fn undecodable_glyph_page(with_table: bool) -> Vec<u8> {
    use lopdf::{Stream, dictionary};
    let mut pdf = lopdf::Document::with_version("1.7");
    let pages = pdf.new_object_id();
    let helvetica = pdf.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
    });
    let cmap = b"begincmap /CMapName /LossProbe def /CMapType 2 def \
        1 begincodespacerange <0000> <FFFF> endcodespacerange \
        1 beginbfchar <0044> <0000> endbfchar endcmap";
    let unicode = pdf.add_object(Stream::new(dictionary! {}, cmap.to_vec()));
    let name = "ABCDEF+LossProbe";
    let descriptor = pdf.add_object(dictionary! {
        "Type" => "FontDescriptor", "FontName" => name, "Flags" => 4,
        "FontBBox" => vec![0.into(), (-200).into(), 1000.into(), 800.into()],
        "ItalicAngle" => 0, "Ascent" => 800, "Descent" => -200, "CapHeight" => 700, "StemV" => 80,
    });
    let descendant = pdf.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "CIDFontType2", "BaseFont" => name,
        "CIDSystemInfo" => dictionary! {"Registry" => Object::string_literal("Adobe"),
            "Ordering" => Object::string_literal("Identity"), "Supplement" => 0},
        "FontDescriptor" => descriptor, "DW" => 600, "CIDToGIDMap" => "Identity",
    });
    let lossy = pdf.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type0", "BaseFont" => name,
        "Encoding" => "Identity-H", "DescendantFonts" => vec![descendant.into()], "ToUnicode" => unicode,
    });
    let mut contents = String::from(
        "BT /F1 12 Tf 72 700 Td 16 TL (The quarterly report summarises revenue, staffing and capital) Tj \
         T* (spending for the regional offices over the past four quarters.) Tj \
         T* (Every office met its budget and two exceeded their revenue targets.) Tj ET\n",
    );
    if with_table {
        contents.push_str(&native_table_contents());
    }
    contents.push_str(UNDECODABLE_GLYPHS);
    let stream = pdf.add_object(Stream::new(dictionary! {}, contents.into_bytes()));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Contents" => stream,
        "Resources" => dictionary! {"Font" => dictionary! {"F1" => helvetica, "LossProbe" => lossy}},
    });
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! {"Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1}),
    );
    let root = pdf.add_object(dictionary! {"Type" => "Catalog", "Pages" => pages});
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("save the undecodable-glyph page");
    bytes
}

fn pinned_config(tessdata: &std::path::Path) -> ExtractionConfig {
    let model = xberg_tesseract::bundled_eng_traineddata().expect("bundled English model");
    assert_eq!(hex::encode(Sha256::digest(model)), MODEL_SHA256);
    std::fs::write(tessdata.join("eng.traineddata"), model).unwrap();
    ExtractionConfig {
        use_cache: false,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            enabled: true,
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(tessdata.to_path_buf()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// The route that keeps native pages beside an all-pages fallback exists for Plain output only: see
/// `automatic_page_acceptance_supported` and `non_plain_formats_keep_the_whole_document_ocr_route`.
/// Markdown has been the default format since ce2d287a80, so these contracts ask for Plain. ~keep
fn plain_config(tessdata: &std::path::Path) -> ExtractionConfig {
    ExtractionConfig {
        output_format: xberg::OutputFormat::Plain,
        ..pinned_config(tessdata)
    }
}

async fn read_document(bytes: &[u8], config: &ExtractionConfig, expected_pages: usize) -> xberg::ExtractedDocument {
    let document = helpers::extract_bytes_document(bytes, "application/pdf", config)
        .await
        .expect("extract the public excerpt");
    assert_eq!(
        document.pages.as_ref().expect("requested page text").len(),
        expected_pages
    );
    document
}

fn page_tables_json(page: &xberg::types::PageContent) -> serde_json::Value {
    serde_json::to_value(page.tables.iter().map(|table| table.as_ref()).collect::<Vec<_>>()).unwrap()
}

fn assert_kept_native_page(actual: &xberg::ExtractedDocument, native: &xberg::ExtractedDocument, index: usize) {
    let actual_page = &actual.pages.as_ref().unwrap()[index];
    let native_page = &native.pages.as_ref().unwrap()[index];
    assert_eq!(native_page.content.split_whitespace().count(), SOURCE_WORDS);
    assert_eq!(actual_page.content, native_page.content);
    assert!(
        !native_page.tables.is_empty(),
        "the source control detects a native table"
    );
    assert_eq!(page_tables_json(actual_page), page_tables_json(native_page));
    let tables = |document: &xberg::ExtractedDocument| {
        serde_json::to_value(
            document
                .tables
                .iter()
                .filter(|table| table.page_number == native_page.page_number)
                .collect::<Vec<_>>(),
        )
        .unwrap()
    };
    assert_eq!(tables(actual), tables(native));
}

#[tokio::test]
async fn automatic_all_pages_ocr_preserves_the_same_native_table_as_the_mixed_route() {
    let tessdata = tempfile::tempdir().unwrap();
    let automatic = plain_config(tessdata.path());
    let native = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        ..automatic.clone()
    };
    let mixed = excerpt(&[SOURCE_PAGE - 1, SOURCE_PAGE, SOURCE_PAGE + 1]);
    let mixed_native = read_document(&mixed, &native, 3).await;
    let mixed_automatic = read_document(&mixed, &automatic, 3).await;
    assert_kept_native_page(&mixed_automatic, &mixed_native, 1);

    let single = excerpt(&[SOURCE_PAGE]);
    let single_native = read_document(&single, &native, 1).await;
    let single_automatic = read_document(&single, &automatic, 1).await;
    assert_kept_native_page(&single_automatic, &single_native, 0);
}
